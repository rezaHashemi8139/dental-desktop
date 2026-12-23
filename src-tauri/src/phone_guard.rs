//! The phone bridge's invisible limits (mobile spec FR-4, FR-9, FR-12; SEC-012 RC-1, RC-3, RC-4):
//! the phone password counter, kept in memory and apart from the desktop's own wrong-password
//! counter (login_lockout.rs), and the rules of the QR code shown for a phone. Pure logic on a
//! monotonic clock (`Instant`), so a change of the computer's clock moves no lock.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::secure;

/// Wrong phone passwords in a row for one account before phone logins lock for it.
pub const PHONE_LOGIN_ATTEMPTS: u32 = 5;
/// The first lock; each further one doubles, up to `PHONE_LOGIN_MAX_LOCK_HOURS`.
pub const PHONE_LOGIN_LOCK_MINUTES: u64 = 5;
pub const PHONE_LOGIN_MAX_LOCK_HOURS: u64 = 24;
/// More wrong phone passwords than this on this computer within `GLOBAL_WINDOW`, all accounts
/// together, refuse phone password logins for `GLOBAL_LOCK` (QR unaffected).
pub const PHONE_LOGIN_GLOBAL_FAILS: usize = 20;
const GLOBAL_WINDOW: Duration = Duration::from_secs(10 * 60);
const GLOBAL_LOCK: Duration = Duration::from_secs(10 * 60);
/// Every wrong answer waits this long before the reply.
pub const WRONG_ANSWER_DELAY: Duration = Duration::from_secs(1);

/// A QR code is good for this long (`QR_CODE_SECONDS`), once.
pub const QR_CODE_SECONDS: u64 = 120;
/// At most this many QR requests per computer within `QR_REQUEST_WINDOW`.
pub const QR_REQUESTS_PER_WINDOW: usize = 3;
const QR_REQUEST_WINDOW: Duration = Duration::from_secs(5 * 60);
/// After «انصراف» on the computer, no new request for this long.
const QR_CANCEL_PAUSE: Duration = Duration::from_secs(60);
/// The random part of a QR code: 128 bits from the OS generator.
pub const QR_SECRET_BYTES: usize = 16;
/// What the scanned text starts with: the phone reads the version, the secret and the fingerprint.
const QR_PREFIX: &str = "DQR1";

/// Whether the account typed on the phone is the one this certificate was signed for (RC-1):
/// case-insensitive, as the server's `lower(username)` login index. A certificate without a
/// signed username (old server or desktop) never matches.
pub fn same_username(typed: &str, signed: &str) -> bool {
    !signed.is_empty() && typed.trim().to_lowercase() == signed.to_lowercase()
}

/// Constant-time equality of two secrets of the same length.
pub fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |difference, (x, y)| difference | (x ^ y)) == 0
}

/// The fingerprint of a certificate key the QR code carries, so the phone refuses a code shown by
/// another computer: the first 16 bytes of its SHA-256, in hex.
pub fn key_fingerprint(public_key: &[u8]) -> String {
    hex::encode(&secure::sha256(public_key)[..16])
}

/// The phone password counter of this computer (FR-9).
#[derive(Default)]
pub struct LoginGuard {
    accounts: HashMap<String, Account>,
    wrong_recently: VecDeque<Instant>,
    refused_until: Option<Instant>,
}

#[derive(Default)]
struct Account {
    wrong_in_a_row: u32,
    locks: u32,
    locked_until: Option<Instant>,
}

/// Why a phone password login is refused before the password is checked: the time left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Locked(pub Duration);

impl Locked {
    /// The minutes the phone shows, rounded up.
    pub fn minutes(&self) -> u64 {
        self.0.as_secs().div_ceil(60).max(1)
    }
}

impl LoginGuard {
    /// Whether a password of `user_id` may be checked now.
    pub fn check(&mut self, user_id: &str, now: Instant) -> Result<(), Locked> {
        let left = |until: Option<Instant>| until.and_then(|until| until.checked_duration_since(now)).filter(|d| !d.is_zero());
        if let Some(left) = left(self.refused_until) {
            return Err(Locked(left));
        }
        match self.accounts.get(user_id).and_then(|account| left(account.locked_until)) {
            Some(left) => Err(Locked(left)),
            None => Ok(()),
        }
    }

    /// Counts a wrong password of `user_id`; returns the lock it started, if any (for the log).
    pub fn wrong(&mut self, user_id: &str, now: Instant) -> Option<Duration> {
        self.wrong_recently.retain(|at| now.duration_since(*at) < GLOBAL_WINDOW);
        self.wrong_recently.push_back(now);
        if self.wrong_recently.len() > PHONE_LOGIN_GLOBAL_FAILS {
            self.refused_until = Some(now + GLOBAL_LOCK);
            self.wrong_recently.clear();
        }
        let account = self.accounts.entry(user_id.to_owned()).or_default();
        account.wrong_in_a_row += 1;
        if account.wrong_in_a_row < PHONE_LOGIN_ATTEMPTS {
            return None;
        }
        let lock = lock_length(account.locks);
        account.locks += 1;
        account.wrong_in_a_row = 0;
        account.locked_until = Some(now + lock);
        Some(lock)
    }

    /// A successful phone connect of `user_id`, by either method: the only reset.
    pub fn succeeded(&mut self, user_id: &str) {
        self.accounts.remove(user_id);
    }
}

/// The length of the lock after `earlier` locks: 5 minutes, doubling, at most 24 hours.
fn lock_length(earlier: u32) -> Duration {
    let first = Duration::from_secs(PHONE_LOGIN_LOCK_MINUTES * 60);
    let longest = Duration::from_secs(PHONE_LOGIN_MAX_LOCK_HOURS * 60 * 60);
    first.checked_mul(1u32.checked_shl(earlier).unwrap_or(u32::MAX)).unwrap_or(longest).min(longest)
}

/// A QR code issued for the phone on one link.
struct Issued {
    secret: [u8; QR_SECRET_BYTES],
    link: u64,
    expires_at: Instant,
}

/// Why a QR request is refused: the phone shows "showing a code, or asked too often".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QrRefused;

/// Why a submitted QR code does not connect. The code is burnt either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrFailure {
    /// Expired, already used or burnt, or never issued.
    Invalid,
    /// The code was issued for another phone (another link).
    OtherPhone,
}

/// The QR code of this computer (FR-12): one at a time, single use, 2 minutes, only for the
/// link that asked, rate limited.
#[derive(Default)]
pub struct QrGuard {
    current: Option<Issued>,
    requests: VecDeque<Instant>,
    paused_until: Option<Instant>,
}

impl QrGuard {
    /// Issues a code for the phone on `link`, holding `fingerprint` (`key_fingerprint`), and
    /// returns the text the computer shows as a QR code.
    pub fn issue(&mut self, link: u64, fingerprint: &str, now: Instant) -> Result<String, QrRefused> {
        self.expire(now);
        self.requests.retain(|at| now.duration_since(*at) < QR_REQUEST_WINDOW);
        let paused = self.paused_until.is_some_and(|until| now < until);
        if self.current.is_some() || paused || self.requests.len() >= QR_REQUESTS_PER_WINDOW {
            return Err(QrRefused);
        }
        self.requests.push_back(now);
        let secret = *secure::random_bytes::<QR_SECRET_BYTES>();
        self.current = Some(Issued { secret, link, expires_at: now + Duration::from_secs(QR_CODE_SECONDS) });
        Ok(format!("{QR_PREFIX}.{}.{fingerprint}", hex::encode(secret)))
    }

    /// A code submitted by the phone on `link` (hex). Burns the current code whatever the result.
    pub fn submit(&mut self, link: u64, code: &str, now: Instant) -> Result<(), QrFailure> {
        self.expire(now);
        let issued = self.current.take().ok_or(QrFailure::Invalid)?;
        let submitted = hex::decode(code.trim()).unwrap_or_default();
        if !same_secret(&submitted, &issued.secret) {
            return Err(QrFailure::Invalid);
        }
        if issued.link != link {
            return Err(QrFailure::OtherPhone);
        }
        Ok(())
    }

    /// «انصراف» on the computer: burns the code and pauses new requests. Whether there was one.
    pub fn cancel(&mut self, now: Instant) -> bool {
        self.paused_until = Some(now + QR_CANCEL_PAUSE);
        self.current.take().is_some()
    }

    /// The phone on `link` left the scanner (its link closed): burns its code. Whether there was one.
    pub fn link_closed(&mut self, link: u64) -> bool {
        if self.current.as_ref().is_some_and(|issued| issued.link == link) {
            self.current = None;
            return true;
        }
        false
    }

    /// Burns the code when the desktop locks, logs out or switches user. Whether there was one.
    pub fn burn(&mut self) -> bool {
        self.current.take().is_some()
    }

    /// Burns an expired code. Whether one expired now.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.current.as_ref().is_some_and(|issued| now >= issued.expires_at) {
            self.current = None;
            return true;
        }
        false
    }

    /// The link the code on screen was issued for.
    pub fn link(&self) -> Option<u64> {
        self.current.as_ref().map(|issued| issued.link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0a0a";
    const B: &str = "0b0b";

    fn minutes(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }

    #[test]
    fn usernames_match_case_insensitively_and_never_an_unsigned_one() {
        assert!(same_username("N.Tavakoli", "n.tavakoli"));
        assert!(same_username(" n.tavakoli ", "N.Tavakoli"));
        assert!(!same_username("n.tavakoli", "n.tavakoli2"));
        assert!(!same_username("", ""), "a certificate without a username never matches");
        assert!(!same_username("anyone", ""));
    }

    #[test]
    fn secrets_compare_by_content_and_length() {
        assert!(same_secret(&[1, 2, 3], &[1, 2, 3]));
        assert!(!same_secret(&[1, 2, 3], &[1, 2, 4]));
        assert!(!same_secret(&[1, 2, 3], &[1, 2]));
    }

    /// AC-5: 5 wrong lock for 5 minutes, even the right password; then 10, 20, ... up to 24 h.
    #[test]
    fn five_wrong_passwords_lock_and_each_lock_doubles() {
        let mut guard = LoginGuard::default();
        let start = Instant::now();
        for _ in 0..4 {
            assert_eq!(guard.wrong(A, start), None);
            guard.check(A, start).unwrap();
        }
        assert_eq!(guard.wrong(A, start), Some(minutes(5)));
        assert_eq!(guard.check(A, start), Err(Locked(minutes(5))));
        assert_eq!(guard.check(A, start + minutes(4)).unwrap_err().minutes(), 1);
        guard.check(B, start).unwrap();
        guard.check(A, start + minutes(5)).unwrap();

        let mut now = start + minutes(5);
        let mut expected = minutes(10);
        for _ in 0..10 {
            for _ in 0..4 {
                guard.wrong(A, now);
            }
            assert_eq!(guard.wrong(A, now), Some(expected));
            now += expected;
            expected = (expected * 2).min(Duration::from_secs(24 * 60 * 60));
        }
        assert_eq!(lock_length(40), Duration::from_secs(24 * 60 * 60), "no overflow");
    }

    /// Reset only by a successful phone connect (RC-3).
    #[test]
    fn a_successful_connect_resets_the_count() {
        let mut guard = LoginGuard::default();
        let now = Instant::now();
        for _ in 0..4 {
            guard.wrong(A, now);
        }
        guard.succeeded(A);
        for _ in 0..4 {
            assert_eq!(guard.wrong(A, now), None);
        }
        guard.check(A, now).unwrap();
    }

    /// AC-5: the 21st wrong password in 10 minutes, any accounts, refuses all for 10 minutes.
    #[test]
    fn too_many_wrong_passwords_on_one_computer_refuse_everyone() {
        let mut guard = LoginGuard::default();
        let now = Instant::now();
        for index in 0..20 {
            guard.wrong(&format!("user{}", index % 10), now + Duration::from_secs(index));
        }
        guard.check("someone", now + minutes(1)).unwrap();
        guard.wrong("user0", now + minutes(1));
        assert!(guard.check("someone", now + minutes(1)).is_err());
        guard.check("someone", now + minutes(11)).unwrap();

        // Spread over more than 10 minutes, they never add up.
        let mut slow = LoginGuard::default();
        for index in 0..30u64 {
            slow.wrong(&format!("user{index}"), now + minutes(index));
        }
        slow.check("someone", now + minutes(30)).unwrap();
    }

    #[test]
    fn a_qr_code_works_once_for_the_phone_that_asked() {
        let mut guard = QrGuard::default();
        let now = Instant::now();
        let text = guard.issue(1, "ff00", now).unwrap();
        let parts: Vec<&str> = text.split('.').collect();
        assert_eq!((parts[0], parts[1].len(), parts[2]), ("DQR1", QR_SECRET_BYTES * 2, "ff00"));
        guard.submit(1, parts[1], now + Duration::from_secs(5)).unwrap();
        assert_eq!(guard.submit(1, parts[1], now + Duration::from_secs(6)), Err(QrFailure::Invalid), "single use");
    }

    /// AC-13, AC-14: another phone, a wrong code or expiry burn the code.
    #[test]
    fn a_wrong_code_another_phone_or_expiry_burns_it() {
        let now = Instant::now();
        let mut guard = QrGuard::default();
        let secret = guard.issue(1, "ff", now).unwrap().split('.').nth(1).unwrap().to_owned();
        assert_eq!(guard.submit(2, &secret, now), Err(QrFailure::OtherPhone));
        assert_eq!(guard.submit(1, &secret, now), Err(QrFailure::Invalid));

        let mut guard = QrGuard::default();
        let secret = guard.issue(1, "ff", now).unwrap().split('.').nth(1).unwrap().to_owned();
        assert_eq!(guard.submit(1, "00112233445566778899aabbccddeeff", now), Err(QrFailure::Invalid));
        assert_eq!(guard.submit(1, &secret, now), Err(QrFailure::Invalid));

        let mut guard = QrGuard::default();
        let secret = guard.issue(1, "ff", now).unwrap().split('.').nth(1).unwrap().to_owned();
        assert!(guard.expire(now + Duration::from_secs(QR_CODE_SECONDS)));
        assert_eq!(guard.submit(1, &secret, now + Duration::from_secs(QR_CODE_SECONDS)), Err(QrFailure::Invalid));

        let mut guard = QrGuard::default();
        guard.issue(1, "ff", now).unwrap();
        assert!(!guard.link_closed(2));
        assert!(guard.link_closed(1), "leaving the scanner burns it");
        assert!(!guard.burn());
    }

    /// AC-15: one code at a time, 3 requests per 5 minutes, 60 s after «انصراف».
    #[test]
    fn qr_requests_are_limited() {
        let now = Instant::now();
        let mut guard = QrGuard::default();
        guard.issue(1, "ff", now).unwrap();
        assert_eq!(guard.issue(2, "ff", now), Err(QrRefused), "busy");
        assert_eq!(guard.link(), Some(1), "the first phone's code still works");

        assert!(guard.burn());
        guard.issue(3, "ff", now + Duration::from_secs(1)).unwrap();
        guard.burn();
        guard.issue(4, "ff", now + Duration::from_secs(2)).unwrap();
        guard.burn();
        assert_eq!(guard.issue(5, "ff", now + Duration::from_secs(3)), Err(QrRefused), "a 4th within 5 minutes");
        guard.issue(5, "ff", now + minutes(5)).unwrap();

        assert!(guard.cancel(now + minutes(5)));
        assert_eq!(guard.issue(6, "ff", now + minutes(5) + Duration::from_secs(59)), Err(QrRefused), "paused");
        guard.issue(6, "ff", now + minutes(11)).unwrap();
    }

    #[test]
    fn the_fingerprint_is_stable_and_differs_per_key() {
        assert_eq!(key_fingerprint(&[1; 32]), key_fingerprint(&[1; 32]));
        assert_ne!(key_fingerprint(&[1; 32]), key_fingerprint(&[2; 32]));
        assert_eq!(key_fingerprint(&[1; 32]).len(), 32);
    }
}

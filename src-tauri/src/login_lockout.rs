//! Locks logging in and unlocking the lock screen on this computer after too many
//! wrong passwords in a row, at either screen:
//! after `WRONG_PASSWORDS_BEFORE_LOCK` of them, logging in is refused for
//! `FIRST_LOCK_SECS`, and each further lock lasts twice as long as the one before
//! (at most `MAX_LOCK_SECS`). One successful login starts everything over. Kept in
//! the vault, so closing and opening the app does not end a lock. The server keeps
//! the same lock for this installation (`SERVER_LOCKED`), measured with its own clock.
//!
//! A lock is timed without the system clock wherever possible: with the computer's
//! uptime while it has not restarted, else with the server's time
//! (`Watcher::server_now`); only a restarted computer without the server falls back
//! to the system clock.

use serde::{Deserialize, Serialize};

use crate::auth::Context;
use crate::clock;
use crate::message::Message;
use crate::proto;
use crate::vault::{Installation, Vault};

/// Sent when a lock starts or is found; the payload is the seconds left. The frontend
/// then shows only the time left (src/lib/login-lockout.ts).
pub const EVENT: &str = "login-lockout";
pub const WRONG_PASSWORDS_BEFORE_LOCK: u32 = 10;
const FIRST_LOCK_SECS: i64 = 5 * 60;
const MAX_LOCK_SECS: i64 = 24 * 60 * 60;
/// The server's reason for refusing logins on this installation while it is locked.
pub const SERVER_LOCKED: &str = "installation_locked";
/// The errors for a wrong password, which count here: at the login screen, and at the
/// lock screen (`auth::verify_password`).
const WRONG_PASSWORD_ERRORS: &[&str] = &["auth.errors.invalidCredentials", crate::auth::WRONG_PASSWORD];
/// The login error while locked, with the minutes left as `{{minutes}}`.
const LOCKED_ERROR: &str = "auth.errors.tooManyAttempts";
/// From this many tries left, a wrong password warns of the lock to come.
const WARN_WHEN_LEFT: u32 = 3;
/// That warning: the tries left as `{{left}}`, the next lock's length as `{{minutes}}`.
const LOCK_WARNING: &str = "auth.errors.lockWarning";

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginLockout {
    /// Wrong passwords in a row since the last lock or successful login.
    wrong_passwords: u32,
    /// Locks since the last successful login: the next one lasts `lock_length(locks)`.
    locks: u32,
    /// The current or last lock: its end (unix seconds, the server's time when known),
    /// its length (0 for none), and the uptime when it started.
    locked_until: i64,
    lock_secs: i64,
    locked_at_uptime_ms: u64,
}

/// The times a lock is measured with.
pub struct Now {
    /// The server's time, when known.
    server: Option<i64>,
    uptime_ms: u64,
    system: i64,
}

impl Now {
    pub fn current(server: Option<i64>) -> Self {
        Self { server, uptime_ms: clock::uptime_ms(), system: clock::now_unix() }
    }

    fn unix(&self) -> i64 {
        self.server.unwrap_or(self.system)
    }
}

impl LoginLockout {
    /// Seconds until logging in is allowed again; 0 when it is.
    pub fn remaining(&self, now: &Now) -> i64 {
        if self.lock_secs == 0 {
            return 0;
        }
        let left = if now.uptime_ms >= self.locked_at_uptime_ms {
            // Not restarted since the lock began: exact, whatever the clocks say.
            self.lock_secs - ((now.uptime_ms - self.locked_at_uptime_ms) / 1000) as i64
        } else {
            self.locked_until - now.unix()
        };
        left.clamp(0, self.lock_secs)
    }

    /// Counts a wrong password; the last one before the limit starts a lock.
    fn wrong_password(&mut self, now: &Now) {
        self.wrong_passwords += 1;
        if self.wrong_passwords < WRONG_PASSWORDS_BEFORE_LOCK {
            return;
        }
        self.lock(lock_length(self.locks), now);
        self.locks += 1;
        self.wrong_passwords = 0;
    }

    /// The server refuses logins for `secs` more: locked here as long, so the lock
    /// holds offline and after a restart too.
    fn locked_by_server(&mut self, secs: i64, now: &Now) {
        if secs > self.remaining(now) {
            // The server's tenth wrong password in a row: counted here as the same lock.
            self.lock(secs.min(MAX_LOCK_SECS), now);
            self.locks += 1;
            self.wrong_passwords = 0;
        }
    }

    fn lock(&mut self, secs: i64, now: &Now) {
        self.lock_secs = secs;
        self.locked_until = now.unix() + secs;
        self.locked_at_uptime_ms = now.uptime_ms;
    }
}

/// How long the lock after `locks` earlier ones lasts: doubled each time, up to `MAX_LOCK_SECS`.
fn lock_length(locks: u32) -> i64 {
    FIRST_LOCK_SECS.saturating_mul(1 << locks.min(20)).min(MAX_LOCK_SECS)
}

fn locked_error(secs: i64) -> Message {
    Message::new(LOCKED_ERROR).with("minutes", (secs + 59) / 60)
}

fn load(ctx: &Context) -> Option<Vault> {
    let installation = Installation::load(&ctx.data_dir).ok()??;
    Vault::load(&ctx.data_dir, &installation.id).inspect_err(|e| eprintln!("Login lockout unreadable: {e}")).ok()
}

/// Seconds until logging in and unlocking work again on this computer; 0 when they do.
pub fn remaining(ctx: &Context, server_now: Option<i64>) -> i64 {
    if ctx.in_demo() {
        return 0;
    }
    load(ctx).map_or(0, |vault| vault.login_lockout.remaining(&Now::current(server_now)))
}

/// Refuses to log in while this computer is locked. Call before trying the password.
pub fn check(ctx: &Context, server_now: Option<i64>) -> Result<(), Message> {
    match remaining(ctx, server_now) {
        0 => Ok(()),
        secs => Err(locked_error(secs)),
    }
}

/// Counts the result of a password given to log in or unlock: a success starts
/// everything over, a wrong password counts toward a lock. Returns the result to show:
/// a wrong password with the tries left before the lock as `{{left}}` (in its last
/// `WARN_WHEN_LEFT` tries, a warning that also says how long the lock would last), or
/// the lock it started.
pub fn record<T>(ctx: &Context, server_now: Option<i64>, result: Result<T, Message>) -> Result<T, Message> {
    // The demo's passwords never lock the real clinic's login.
    if ctx.in_demo() {
        return result;
    }
    let wrong_password = match &result {
        Ok(_) => false,
        Err(e) if WRONG_PASSWORD_ERRORS.contains(&e.key.as_str()) => true,
        Err(_) => return result,
    };
    let Some(mut vault) = load(ctx) else {
        return result;
    };
    let now = Now::current(server_now);
    if wrong_password {
        vault.login_lockout.wrong_password(&now);
    } else {
        vault.login_lockout = LoginLockout::default();
    }
    if let Err(e) = vault.save() {
        eprintln!("Login lockout not saved: {e}");
    }
    let lockout = &vault.login_lockout;
    let secs = lockout.remaining(&now);
    if secs > 0 {
        return Err(locked_error(secs));
    }
    let left = WRONG_PASSWORDS_BEFORE_LOCK - lockout.wrong_passwords;
    if wrong_password && left <= WARN_WHEN_LEFT {
        // Close to a lock: says how long the next one would last.
        return Err(Message::new(LOCK_WARNING).with("left", left).with("minutes", lock_length(lockout.locks) / 60));
    }
    result.map_err(|e| e.with("left", left))
}

/// The server refuses logins on this installation (`SERVER_LOCKED`): asks it until
/// when, and locks here until then too. Returns the error to show.
pub async fn locked_by_server(ctx: &Context, installation: &Installation) -> Message {
    let request = proto::GetLoginLockoutRequest {
        installation_id: installation.id.to_vec(),
        installation_secret: installation.secret.to_vec(),
    };
    let Ok(mut vault) = Vault::load(&ctx.data_dir, &installation.id) else {
        return locked_error(FIRST_LOCK_SECS);
    };
    let (secs, now) = match ctx.api.get_login_lockout(&request).await {
        Ok(response) => {
            let seconds = |t: Option<prost_types::Timestamp>| t.map_or(0, |t| t.seconds);
            let server_now = seconds(response.server_time);
            (seconds(response.locked_until) - server_now, Now::current(Some(server_now)))
        }
        Err(e) => {
            // As long as this computer's own rule would lock it.
            eprintln!("Login lockout not read from the server: {e}");
            (lock_length(vault.login_lockout.locks), Now::current(None))
        }
    };
    vault.login_lockout.locked_by_server(secs, &now);
    if let Err(e) = vault.save() {
        eprintln!("Login lockout not saved: {e}");
    }
    locked_error(vault.login_lockout.remaining(&now).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(uptime_ms: u64, system: i64) -> Now {
        Now { server: None, uptime_ms, system }
    }

    fn wrong_passwords(lockout: &mut LoginLockout, count: u32, at: &Now) {
        for _ in 0..count {
            lockout.wrong_password(at);
        }
    }

    #[test]
    fn locks_after_ten_wrong_passwords_and_doubles() {
        let mut lockout = LoginLockout::default();
        let start = now(1_000_000, 50_000);
        wrong_passwords(&mut lockout, 9, &start);
        assert_eq!(lockout.remaining(&start), 0, "nine wrong passwords do not lock");
        lockout.wrong_password(&start);
        assert_eq!(lockout.remaining(&start), 5 * 60);

        // Over after five minutes by the uptime, even with the clock turned forward or back.
        assert_eq!(lockout.remaining(&now(1_000_000 + 299_000, 50_000 + 99_999)), 1);
        assert_eq!(lockout.remaining(&now(1_000_000 + 300_000, 0)), 0);

        // Ten more wrong ones: twice as long, and so on.
        let later = now(2_000_000, 51_000);
        wrong_passwords(&mut lockout, 10, &later);
        assert_eq!(lockout.remaining(&later), 10 * 60);
        let later = now(3_000_000, 52_000);
        wrong_passwords(&mut lockout, 10, &later);
        assert_eq!(lockout.remaining(&later), 20 * 60);
    }

    #[test]
    fn lock_length_doubles_up_to_a_day() {
        assert_eq!(lock_length(0), 5 * 60);
        assert_eq!(lock_length(1), 10 * 60);
        assert_eq!(lock_length(3), 40 * 60);
        assert_eq!(lock_length(9), MAX_LOCK_SECS);
        assert_eq!(lock_length(u32::MAX), MAX_LOCK_SECS);
    }

    #[test]
    fn after_a_restart_the_server_time_counts() {
        let mut lockout = LoginLockout::default();
        let server = Now { server: Some(100_000), uptime_ms: 5_000_000, system: 100_000 };
        wrong_passwords(&mut lockout, 10, &server);
        // Restarted (uptime is lower): the server's time decides, not the system clock.
        let restarted = Now { server: Some(100_000 + 60), uptime_ms: 1_000, system: 999_999 };
        assert_eq!(lockout.remaining(&restarted), 4 * 60);
        // Without the server, the system clock is all there is, but never beyond the lock's length.
        assert_eq!(lockout.remaining(&now(1_000, 100_000 + 120)), 3 * 60);
        assert_eq!(lockout.remaining(&now(1_000, 0)), 5 * 60);
    }

    #[test]
    fn server_lock_is_kept_here() {
        let mut lockout = LoginLockout::default();
        let at = now(1_000, 10_000);
        lockout.locked_by_server(20 * 60, &at);
        assert_eq!(lockout.remaining(&at), 20 * 60);
        lockout.locked_by_server(60, &at);
        assert_eq!(lockout.remaining(&at), 20 * 60, "a shorter one does not shorten it");
    }

    #[cfg(windows)]
    #[test]
    fn a_successful_login_starts_over() {
        let ctx = Context::new(
            std::env::temp_dir().join(format!("dental-lockout-test-{}", std::process::id())),
            crate::api::Api::new("http://127.0.0.1:9"),
        );
        let _ = std::fs::remove_dir_all(&ctx.data_dir);
        Installation { id: [3; 16], secret: zeroize::Zeroizing::new(vec![4; 32]) }.save(&ctx.data_dir).unwrap();
        let wrong = || Err::<(), _>(Message::new(WRONG_PASSWORD_ERRORS[0]));

        for left in (4..10).rev() {
            let error = record(&ctx, None, wrong()).unwrap_err();
            assert_eq!((error.key.as_str(), &error.params["left"]), (WRONG_PASSWORD_ERRORS[0], &serde_json::json!(left)));
        }
        // The last three tries warn how long the lock would last.
        for left in (1..4).rev() {
            let error = record(&ctx, None, wrong()).unwrap_err();
            assert_eq!(error.key, LOCK_WARNING);
            assert_eq!((&error.params["left"], &error.params["minutes"]), (&serde_json::json!(left), &serde_json::json!(5)));
        }
        assert_eq!(record(&ctx, None, wrong()).unwrap_err().key, LOCKED_ERROR, "the tenth locks");
        let error = check(&ctx, None).unwrap_err();
        assert_eq!((error.key.as_str(), &error.params["minutes"]), (LOCKED_ERROR, &serde_json::json!(5)));

        // Other errors (no server, offline login not possible, ...) do not count.
        let mut vault = load(&ctx).unwrap();
        vault.login_lockout = LoginLockout { wrong_passwords: 9, locks: 3, ..LoginLockout::default() };
        vault.save().unwrap();
        assert!(record(&ctx, None, Err::<(), _>(Message::new("auth.errors.offlineNotAvailable"))).is_err());
        assert_eq!(load(&ctx).unwrap().login_lockout.wrong_passwords, 9);

        // A wrong password at the lock screen counts too.
        assert!(record(&ctx, None, Err::<(), _>(Message::new(crate::auth::WRONG_PASSWORD))).is_err());
        assert!(load(&ctx).unwrap().login_lockout.remaining(&Now::current(None)) > lock_length(3) - 60);

        record(&ctx, None, Ok(())).unwrap();
        assert_eq!(load(&ctx).unwrap().login_lockout, LoginLockout::default());
        assert!(check(&ctx, None).is_ok());
    }
}

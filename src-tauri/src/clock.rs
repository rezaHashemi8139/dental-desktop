//! Protection against turning the system clock back to keep an offline login alive.
//!
//! The app remembers the latest time it has seen (in the vault and in the registry)
//! and compares the clock with the newest modification time of Windows event logs,
//! which keep moving forward on their own. If the clock is earlier than any of
//! these, it has been turned back and offline login is refused.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Small clock corrections (NTP, time zone glitches) are not tampering.
pub const TOLERANCE: Duration = Duration::from_secs(10 * 60);

/// The time for an open session's deadline, which turning the system clock back
/// cannot make earlier: a checked time (the server's, or the latest known one) taken
/// at a known moment, plus the monotonic time since then.
#[derive(Clone, Copy)]
pub struct TrustedClock {
    anchor: i64,
    at: Instant,
}

impl TrustedClock {
    /// Starts from `anchor` (unix seconds), taken just now.
    pub fn new(anchor: i64) -> Self {
        Self { anchor, at: Instant::now() }
    }

    /// The latest of the anchor plus the time elapsed since, the system clock, and
    /// the system's own activity (which also covers time asleep).
    pub fn now_unix(&self) -> i64 {
        let elapsed = self.at.elapsed().as_secs() as i64;
        (self.anchor + elapsed).max(now_unix()).max(system_activity_time())
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix time in milliseconds: for synced records, whose latest change wins.
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// True if `now` is not earlier than any of `known_times` (minus [`TOLERANCE`]).
pub fn is_plausible(now: i64, known_times: &[i64]) -> bool {
    let latest = known_times.iter().copied().max().unwrap_or(0);
    now + TOLERANCE.as_secs() as i64 >= latest
}

/// Milliseconds since Windows started (time asleep included). Changing the system
/// clock does not affect it. 0 elsewhere.
pub fn uptime_ms() -> u64 {
    #[cfg(windows)]
    {
        // SAFETY: takes no arguments and cannot fail.
        unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Newest modification time of files Windows writes to all the time.
pub fn system_activity_time() -> i64 {
    #[cfg(windows)]
    const FILES: &[&str] = &[
        r"C:\Windows\System32\winevt\Logs\System.evtx",
        r"C:\Windows\System32\winevt\Logs\Application.evtx",
        r"C:\Windows\System32\winevt\Logs\Microsoft-Windows-Time-Service%4Operational.evtx",
    ];
    #[cfg(not(windows))]
    const FILES: &[&str] = &["/var/log/syslog", "/var/log/messages"];

    FILES
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok()?.modified().ok())
        .filter_map(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .max()
        .unwrap_or(0)
}

/// The build of the local AI trial has a place of its own, set at build time (SEC-F-042).
const REGISTRY_PATH: &str = match option_env!("DENTAL_REGISTRY_PATH") { Some(path) => path, None => r"Software\DentalSmartManagementBase" };
const REGISTRY_VALUE: &str = "LastSeen";

/// Latest time saved in the registry (0 if none).
pub fn registry_last_seen() -> i64 {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        winreg::RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(REGISTRY_PATH)
            .and_then(|key| key.get_value::<u64, _>(REGISTRY_VALUE))
            .map(|v| v as i64)
            .unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Raises the registry's latest time to `time` (never lowers it).
pub fn save_registry_last_seen(time: i64) {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        if time <= registry_last_seen() {
            return;
        }
        if let Ok((key, _)) = winreg::RegKey::predef(HKEY_CURRENT_USER).create_subkey(REGISTRY_PATH) {
            let _ = key.set_value(REGISTRY_VALUE, &(time as u64));
        }
    }
    #[cfg(not(windows))]
    let _ = time;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plausibility() {
        let now = 1_000_000;
        assert!(is_plausible(now, &[]));
        assert!(is_plausible(now, &[now - 100, now]));
        assert!(is_plausible(now, &[now + 60]), "small corrections are allowed");
        assert!(!is_plausible(now, &[now + 2 * 3600]), "clock turned back two hours");
    }

    #[test]
    fn trusted_clock_is_never_behind_its_anchor() {
        let ahead = now_unix() + 3600;
        assert!(TrustedClock::new(ahead).now_unix() >= ahead, "the system clock is behind the server's");
        assert!(TrustedClock::new(0).now_unix() >= now_unix(), "never behind the system clock");
    }

    #[test]
    fn system_activity_is_recent() {
        let activity = system_activity_time();
        assert!(activity > 0, "no system activity time found");
        assert!(is_plausible(now_unix(), &[activity]));
    }
}

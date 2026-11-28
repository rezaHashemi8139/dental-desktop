//! Where the app finds the server.
//!
//! All server traffic goes through Rust (api.rs); the frontend never talks to the
//! server itself, it only calls Tauri commands.
//!
//! The address is `SERVER_URL` below. It can be changed in three ways:
//! - edit `SERVER_URL` here;
//! - set `DENTAL_SERVER_URL` when building (e.g. for production builds);
//! - without rebuilding: put `{ "serverUrl": "https://..." }` in `settings.json`
//!   in the app data folder (%APPDATA%\<app identifier>\settings.json). It wins
//!   over the other two and is read when the app starts.
//!
//! Release builds talk to the server over https only: plain http:// is accepted only
//! for this computer (localhost, 127.0.0.1, [::1]). Debug builds also accept http://
//! anywhere, for development.

use std::net::IpAddr;
use std::path::Path;

use serde::Deserialize;

/// Server address used when settings.json does not name one.
pub const SERVER_URL: &str = match option_env!("DENTAL_SERVER_URL") {
    Some(url) => url,
    None => "http://localhost:8080",
};

// A release build must not be built to talk to a remote server over plain http.
// (`DENTAL_SERVER_URL` is set by whoever builds; settings.json is checked fully below.)
const _: () = assert!(
    cfg!(debug_assertions)
        || starts_with(SERVER_URL, "https://")
        || starts_with(SERVER_URL, "http://localhost:")
        || starts_with(SERVER_URL, "http://127.0.0.1:"),
    "DENTAL_SERVER_URL must start with https:// in release builds"
);

const fn starts_with(text: &str, prefix: &str) -> bool {
    let (text, prefix) = (text.as_bytes(), prefix.as_bytes());
    if text.len() < prefix.len() {
        return false;
    }
    let mut i = 0;
    while i < prefix.len() {
        if text[i] != prefix[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether the app may use `url` as its server: https:// always; http:// only to this
/// computer, or anywhere when `any_http` (debug builds).
fn allowed(url: &str, any_http: bool) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else { return false };
    let Some(host) = parsed.host_str() else { return false };
    match parsed.scheme() {
        "https" => true,
        "http" => any_http || is_loopback(host),
        _ => false,
    }
}

/// `host` as the URL parser gives it: lowercase names, IPv6 in brackets.
fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub const SETTINGS_FILE: &str = "settings.json";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Settings {
    server_url: Option<String>,
}

/// The server address: from settings.json in `data_dir` if set there (and allowed),
/// otherwise `SERVER_URL`.
pub fn server_url(data_dir: &Path) -> String {
    server_url_with(data_dir, cfg!(debug_assertions))
}

fn server_url_with(data_dir: &Path, any_http: bool) -> String {
    let path = data_dir.join(SETTINGS_FILE);
    let settings = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Settings>(&bytes).unwrap_or_else(|e| {
            eprintln!("Ignoring {}: {e}", path.display());
            Settings::default()
        }),
        Err(_) => Settings::default(),
    };

    match settings.server_url.as_deref().map(str::trim) {
        Some(url) if allowed(url, any_http) => url.to_owned(),
        Some(url) if !url.is_empty() => {
            let rule = if any_http { "http:// or https://" } else { "https:// (http:// only for localhost)" };
            eprintln!("Ignoring serverUrl {url:?} in {}: must be a {rule} address", path.display());
            SERVER_URL.to_owned()
        }
        _ => SERVER_URL.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file_overrides_default() {
        let dir = std::env::temp_dir().join(format!("dental-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(SETTINGS_FILE);

        assert_eq!(server_url(&dir), SERVER_URL, "no file");

        std::fs::write(&file, r#"{ "serverUrl": " https://dental.example.com " }"#).unwrap();
        assert_eq!(server_url(&dir), "https://dental.example.com");

        std::fs::write(&file, r#"{ "serverUrl": "ftp://nope" }"#).unwrap();
        assert_eq!(server_url(&dir), SERVER_URL, "bad scheme");

        std::fs::write(&file, "not json").unwrap();
        assert_eq!(server_url(&dir), SERVER_URL, "broken file");

        // Plain http to another computer: only debug builds take it.
        std::fs::write(&file, r#"{ "serverUrl": "http://dental.example.com" }"#).unwrap();
        assert_eq!(server_url_with(&dir, true), "http://dental.example.com", "debug build");
        assert_eq!(server_url_with(&dir, false), SERVER_URL, "release build");
        std::fs::write(&file, r#"{ "serverUrl": "http://localhost:8080" }"#).unwrap();
        assert_eq!(server_url_with(&dir, false), "http://localhost:8080", "release build, this computer");
    }

    #[test]
    fn release_builds_need_https_except_for_this_computer() {
        for url in ["https://dental.example.com", "https://10.0.0.5:8443/", "http://localhost:8080", "http://127.0.0.1", "http://[::1]:8080", "http://LOCALHOST"] {
            assert!(allowed(url, false), "{url} should be allowed");
        }
        for url in [
            "http://dental.example.com",
            "http://10.0.0.5:8080",
            "http://localhost.example.com",
            // The real host here is example.com; "localhost" is only a user name.
            "http://localhost@example.com",
            "http://127.0.0.1:8080@example.com",
            "ftp://localhost",
            "https://",
            "not a url",
        ] {
            assert!(!allowed(url, false), "{url} should be refused");
        }
        assert!(allowed("http://dental.example.com", true), "debug builds take any http");
        assert!(!allowed("ftp://dental.example.com", true));
    }
}

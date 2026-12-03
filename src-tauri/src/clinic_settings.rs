//! Settings of the clinic on this computer: which optional parts of the app are
//! in use. Everyone reads them; only roles allowed to (roles.rs) change them.
//!
//! Kept in the local database only (localdb::LOCAL_ONLY_TABLES): never sent to
//! the server. A setting that was never saved has its default.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::roles::{self, SETTINGS_CLINIC};

/// Whether working hours (work_hours.rs) are recorded here. Off by default.
const WORK_HOURS_ENABLED: &str = "workHoursEnabled";

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// The clinic settings, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClinicSettings {
    pub work_hours_enabled: bool,
}

fn read(db: &Connection, key: &str) -> Result<Option<String>, Message> {
    db.query_row("SELECT value FROM clinic_settings WHERE key = ?1", [key], |row| row.get(0))
        .optional()
        .map_err(internal)
}

fn write(db: &Connection, key: &str, value: &str, now: i64) -> Result<(), Message> {
    db.execute(
        "INSERT INTO clinic_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, value, now],
    )
    .map_err(internal)?;
    Ok(())
}

pub fn get(db: &Connection) -> Result<ClinicSettings, Message> {
    Ok(ClinicSettings { work_hours_enabled: read(db, WORK_HOURS_ENABLED)?.as_deref() == Some("1") })
}

/// Turns working hours on or off, if the role allows it. Returns the settings.
pub fn set_work_hours_enabled(
    db: &Connection,
    session: &SessionInfo,
    enabled: bool,
    now: i64,
) -> Result<ClinicSettings, Message> {
    roles::require(session, SETTINGS_CLINIC)?;
    write(db, WORK_HOURS_ENABLED, if enabled { "1" } else { "0" }, now)?;
    get(db)
}

/// Refuses while working hours are off: every working hours command checks it first.
pub fn check_work_hours(db: &Connection) -> Result<(), Message> {
    if get(db)?.work_hours_enabled {
        Ok(())
    } else {
        Err(Message::new("workHours.errors.disabled"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};

    fn database() -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-clinic-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[12u8; 32]).unwrap()
    }

    fn session(role: &str) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: String::new(),
            full_name: String::new(),
            role: role.into(),
            permissions: crate::roles::test_permissions(role),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    #[test]
    fn work_hours_are_off_until_a_manager_turns_them_on() {
        let db = database();
        assert!(!get(&db).unwrap().work_hours_enabled, "off by default");
        assert_eq!(check_work_hours(&db).unwrap_err().key, "workHours.errors.disabled");

        let refused = set_work_hours_enabled(&db, &session(ROLE_STAFF), true, 1).unwrap_err();
        assert_eq!(refused.key, "roles.errors.denied");
        assert!(!get(&db).unwrap().work_hours_enabled, "staff cannot turn them on");

        assert!(set_work_hours_enabled(&db, &session(ROLE_MANAGER), true, 2).unwrap().work_hours_enabled);
        check_work_hours(&db).unwrap();

        assert!(!set_work_hours_enabled(&db, &session(ROLE_MANAGER), false, 3).unwrap().work_hours_enabled);
        assert!(check_work_hours(&db).is_err());
    }
}

//! Whether a user takes part in messaging on the local network (lan.rs) while logged
//! in here: on unless turned off. While off, nothing listens on the network for them.
//! Only roles allowed to change the clinic's settings (roles.rs) can turn it off.
//!
//! Kept on the user's row in the local database (localdb::LOCAL_ONLY_TABLES): never
//! sent to the server.

use rusqlite::{params, Connection, OptionalExtension};

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::roles::{self, SETTINGS_CLINIC};

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn user_id(session: &SessionInfo) -> Result<Vec<u8>, Message> {
    hex::decode(&session.user_id).map_err(|_| internal("session user id is not hex"))
}

/// Whether the logged-in user takes part; on for a user not stored here.
pub fn enabled(db: &Connection, session: &SessionInfo) -> Result<bool, Message> {
    let stored = db
        .query_row("SELECT lan_enabled FROM users WHERE id = ?1", [user_id(session)?], |row| row.get(0))
        .optional()
        .map_err(internal)?;
    Ok(stored.unwrap_or(true))
}

/// Turns it on or off for the logged-in user, if their role allows it.
pub fn set_enabled(db: &Connection, session: &SessionInfo, enabled: bool) -> Result<(), Message> {
    roles::require(session, SETTINGS_CLINIC)?;
    db.execute("UPDATE users SET lan_enabled = ?2 WHERE id = ?1", params![user_id(session)?, enabled])
        .map_err(internal)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};

    fn database() -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-lan-setting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[12u8; 32]).unwrap();
        localdb::record_login(&db, &[1; 16], "manager", "", ROLE_MANAGER, 1).unwrap();
        localdb::record_login(&db, &[2; 16], "staff", "", ROLE_STAFF, 1).unwrap();
        db
    }

    fn session(user: u8, role: &str) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([user; 16]),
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
    fn on_until_an_allowed_role_turns_it_off_for_themselves() {
        let db = database();
        let (manager, staff) = (session(1, ROLE_MANAGER), session(2, ROLE_STAFF));
        assert!(enabled(&db, &manager).unwrap() && enabled(&db, &staff).unwrap(), "on by default");

        let refused = set_enabled(&db, &staff, false).unwrap_err();
        assert_eq!(refused.key, "roles.errors.denied");
        assert!(enabled(&db, &staff).unwrap(), "staff cannot turn it off");

        set_enabled(&db, &manager, false).unwrap();
        assert!(!enabled(&db, &manager).unwrap());
        assert!(enabled(&db, &staff).unwrap(), "only the manager's own is off");

        set_enabled(&db, &manager, true).unwrap();
        assert!(enabled(&db, &manager).unwrap());
    }
}

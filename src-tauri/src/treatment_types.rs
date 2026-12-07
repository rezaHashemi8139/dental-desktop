//! The kinds of treatment (e.g. root canal therapy) every treatment names: a list
//! the server's administrators keep, the same for every clinic. sync.rs pulls it
//! into the local database and never pushes it, so it is here offline too.

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::message::Message;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// A treatment type, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreatmentType {
    /// 32 hex digits.
    pub id: String,
    pub name: String,
    /// Offered for treatments recorded or changed now; an inactive type stays on the treatments that have it.
    pub active: bool,
}

/// Every type here, active ones first, then by name.
pub fn list(db: &Connection) -> Result<Vec<TreatmentType>, Message> {
    let mut statement = db
        .prepare("SELECT id, name, active FROM treatment_types ORDER BY active DESC, name, id")
        .map_err(internal)?;
    let rows = statement
        .query_map([], |row| {
            Ok(TreatmentType { id: hex::encode(row.get::<_, Vec<u8>>(0)?), name: row.get(1)?, active: row.get(2)? })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// The type (hex) a treatment is saved with: required, known here, and active,
/// unless it is the inactive type the treatment already has (`kept`).
pub fn check(db: &Connection, id: Option<&str>, kept: Option<&[u8]>) -> Result<[u8; 16], Message> {
    let id = match id.map(str::trim) {
        None | Some("") => return Err(Message::new("treatments.errors.typeRequired")),
        Some(hex_id) => hex::decode(hex_id)
            .ok()
            .and_then(|bytes| <[u8; 16]>::try_from(bytes).ok())
            .ok_or_else(|| Message::new("treatments.errors.unknownType"))?,
    };
    let active: Option<bool> = db
        .query_row("SELECT active FROM treatment_types WHERE id = ?1", [id], |row| row.get(0))
        .optional()
        .map_err(internal)?;
    match active {
        None => Err(Message::new("treatments.errors.unknownType")),
        Some(false) if kept != Some(id.as_slice()) => Err(Message::new("treatments.errors.inactiveType")),
        Some(_) => Ok(id),
    }
}

/// Adds a type, as a pull does (sync.rs).
#[cfg(test)]
pub fn insert_for_test(db: &Connection, id: [u8; 16], name: &str, active: bool) {
    db.execute("INSERT OR IGNORE INTO treatment_types (id, name, active) VALUES (?1, ?2, ?3)", rusqlite::params![id, name, active])
        .unwrap();
}

/// An active type for tests that record treatments: its id (hex).
#[cfg(test)]
pub fn test_type(db: &Connection) -> String {
    const ID: [u8; 16] = [5; 16];
    insert_for_test(db, ID, "Filling", true);
    hex::encode(ID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-treatment-types-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[3u8; 32]).unwrap()
    }

    #[test]
    fn lists_active_first_and_checks_a_choice() {
        let db = database("check");
        insert_for_test(&db, [1; 16], "Scaling", true);
        insert_for_test(&db, [2; 16], "Amalgam filling", false);
        insert_for_test(&db, [3; 16], "Extraction", true);
        let names: Vec<_> = list(&db).unwrap().into_iter().map(|t| (t.name, t.active)).collect();
        assert_eq!(names, [("Extraction".into(), true), ("Scaling".into(), true), ("Amalgam filling".into(), false)]);

        let key = |id: Option<&str>, kept: Option<&[u8]>| check(&db, id, kept).unwrap_err().key;
        assert_eq!(check(&db, Some(&hex::encode([1; 16])), None).unwrap(), [1; 16]);
        assert_eq!(key(None, None), "treatments.errors.typeRequired");
        assert_eq!(key(Some(" "), None), "treatments.errors.typeRequired");
        assert_eq!(key(Some("abc"), None), "treatments.errors.unknownType");
        assert_eq!(key(Some(&hex::encode([9; 16])), None), "treatments.errors.unknownType");
        // An inactive type only stays on a treatment that already has it.
        let inactive = hex::encode([2; 16]);
        assert_eq!(key(Some(&inactive), None), "treatments.errors.inactiveType");
        assert_eq!(key(Some(&inactive), Some(&[1; 16])), "treatments.errors.inactiveType");
        assert_eq!(check(&db, Some(&inactive), Some(&[2; 16])).unwrap(), [2; 16]);
    }
}

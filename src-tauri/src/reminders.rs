//! Reminders: short notes a user leaves on a day of the home calendar, any number
//! a day. A private reminder is seen only by who added it; any other is seen by
//! everyone who logs in on this computer. Only who added a reminder can delete it.
//!
//! Kept in the local database only (localdb::LOCAL_ONLY_TABLES): never sent to
//! the server.

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::secure;
use crate::work_hours::check_day;

const MAX_TEXT_CHARS: usize = 500;

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn user_id(session: &SessionInfo) -> Result<[u8; 16], Message> {
    hex::decode(&session.user_id)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| internal("session user id is not 16 bytes"))
}

fn day(day: &str) -> Result<String, Message> {
    check_day(day).map_err(|_| err("reminders.errors.invalidDay"))
}

/// One reminder, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reminder {
    pub id: String,
    /// Local day, Gregorian "YYYY-MM-DD".
    pub day: String,
    pub text: String,
    /// Unix milliseconds.
    pub created_at: i64,
    /// Seen only by who added it.
    pub private: bool,
    /// Added by the logged-in user, who alone can delete it.
    pub mine: bool,
}

/// The reminders the logged-in user can see (their own and everyone's shared ones)
/// of the days in [from_day, to_day) ("YYYY-MM-DD"), by day, then in the order they were added.
pub fn list(db: &Connection, session: &SessionInfo, from_day: &str, to_day: &str) -> Result<Vec<Reminder>, Message> {
    let user = user_id(session)?;
    let (from_day, to_day) = (day(from_day)?, day(to_day)?);
    let mut statement = db
        .prepare(
            "SELECT id, day, text, created_at, private, user_id = ?1 FROM reminders
             WHERE (user_id = ?1 OR private = 0) AND day >= ?2 AND day < ?3 ORDER BY day, created_at, id",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![user, from_day, to_day], |row| {
            Ok(Reminder {
                id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                day: row.get(1)?,
                text: row.get(2)?,
                created_at: row.get(3)?,
                private: row.get(4)?,
                mine: row.get(5)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Adds a reminder by the logged-in user on `day` ("YYYY-MM-DD"); a `private` one only they see.
pub fn add(
    db: &Connection,
    session: &SessionInfo,
    day_iso: &str,
    text: &str,
    private: bool,
    now: i64,
) -> Result<Reminder, Message> {
    let user = user_id(session)?;
    let day = day(day_iso)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(err("reminders.errors.empty"));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(err("reminders.errors.tooLong").with("max", MAX_TEXT_CHARS));
    }
    let id = *secure::random_bytes::<16>();
    db.execute(
        "INSERT INTO reminders (id, user_id, day, text, private, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![id, user, day, text, private, now],
    )
    .map_err(internal)?;
    Ok(Reminder { id: hex::encode(id), day, text: text.to_owned(), created_at: now, private, mine: true })
}

/// Deletes one of the logged-in user's reminders.
pub fn delete(db: &Connection, session: &SessionInfo, id: &str) -> Result<(), Message> {
    let user = user_id(session)?;
    let id: [u8; 16] = hex::decode(id.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| err("reminders.errors.notFound"))?;
    let deleted = db
        .execute("DELETE FROM reminders WHERE id = ?1 AND user_id = ?2", params![id, user])
        .map_err(internal)?;
    if deleted == 0 {
        return Err(err("reminders.errors.notFound"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_STAFF};

    const NOW: i64 = 1_000_000;

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-reminders-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[12u8; 32]).unwrap()
    }

    fn session(user: u8) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([user; 16]),
            username: String::new(),
            full_name: String::new(),
            role: ROLE_STAFF.into(),
            permissions: crate::roles::test_permissions(ROLE_STAFF),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    #[test]
    fn several_a_day_and_private() {
        let db = database("several");
        let nurse = session(2);
        let doctor = session(1);
        let first = add(&db, &nurse, "2026-01-05", " call the lab ", true, NOW).unwrap();
        add(&db, &nurse, "2026-01-05", "order gloves", true, NOW + 1).unwrap();
        add(&db, &nurse, "2026-02-01", "next month", true, NOW).unwrap();
        add(&db, &doctor, "2026-01-05", "not the nurse's", true, NOW).unwrap();

        let month = list(&db, &nurse, "2026-01-01", "2026-02-01").unwrap();
        let texts: Vec<_> = month.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["call the lab", "order gloves"]);

        // Only the owner can delete it.
        assert_eq!(delete(&db, &doctor, &first.id).unwrap_err().key, "reminders.errors.notFound");
        delete(&db, &nurse, &first.id).unwrap();
        assert_eq!(list(&db, &nurse, "2026-01-01", "2026-02-01").unwrap().len(), 1);
        assert_eq!(delete(&db, &nurse, &first.id).unwrap_err().key, "reminders.errors.notFound");
    }

    #[test]
    fn shared_seen_by_everyone_deleted_by_owner() {
        let db = database("shared");
        let nurse = session(2);
        let doctor = session(1);
        let shared = add(&db, &doctor, "2026-01-05", "staff meeting", false, NOW).unwrap();
        add(&db, &doctor, "2026-01-05", "only the doctor's", true, NOW + 1).unwrap();

        let seen = list(&db, &nurse, "2026-01-05", "2026-01-06").unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].text.as_str(), seen[0].private, seen[0].mine), ("staff meeting", false, false));
        assert!(list(&db, &doctor, "2026-01-05", "2026-01-06").unwrap().iter().all(|r| r.mine));

        assert_eq!(delete(&db, &nurse, &shared.id).unwrap_err().key, "reminders.errors.notFound");
        delete(&db, &doctor, &shared.id).unwrap();
        assert!(list(&db, &nurse, "2026-01-05", "2026-01-06").unwrap().is_empty());
    }

    #[test]
    fn checks_input() {
        let db = database("checks");
        let nurse = session(2);
        let key = |day: &str, text: &str| add(&db, &nurse, day, text, false, NOW).unwrap_err().key;
        assert_eq!(key("2026-01-05", "   "), "reminders.errors.empty");
        assert_eq!(key("2026-01-05", &"x".repeat(MAX_TEXT_CHARS + 1)), "reminders.errors.tooLong");
        assert_eq!(key("2026-13-05", "x"), "reminders.errors.invalidDay");
        assert_eq!(delete(&db, &nurse, "nonsense").unwrap_err().key, "reminders.errors.notFound");
    }
}

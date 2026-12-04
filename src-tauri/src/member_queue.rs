//! Users added while there was no server (members.rs), kept here until sync.rs
//! sends them with an online session: the server creates the account, or finds the
//! person's existing one by identification code, and gives it access to the clinic.
//! They cannot sign up for it before that.
//!
//! Local only (localdb::LOCAL_ONLY_TABLES). Once the user is sent, the row is deleted.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::members::{self, CreatedMember, MemberInput};
use crate::message::Message;
use crate::{person, secure};

/// A user waiting to be sent, as listed to the frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingMember {
    pub id: String,
    pub full_name: String,
    /// Why the server refused them (they are not sent again); None while waiting.
    pub error: Option<Message>,
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn row_id(id: &str) -> Result<[u8; 16], Message> {
    hex::decode(id.trim())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| Message::new("members.pending.errors.notFound"))
}

/// Keeps `input` until the next sync. Checks the identification code; one person waits once.
pub fn queue(db: &Connection, input: &MemberInput, now: i64) -> Result<PendingMember, Message> {
    let request = members::create_request(input)?;
    let identity = person::normalize(&input.identity)?;
    let id = *secure::random_bytes::<16>();
    let inserted = db
        .execute(
            "INSERT INTO pending_members
                 (id, identity, full_name, phone, email, birth_date, is_doctor, medical_code, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT (identity) DO NOTHING",
            params![
                id,
                identity,
                request.full_name,
                request.phone,
                request.email,
                request.birth_date,
                request.is_doctor,
                request.medical_code,
                now
            ],
        )
        .map_err(internal)?;
    if inserted == 0 {
        return Err(Message::new("members.pending.errors.alreadyPending"));
    }
    Ok(PendingMember { id: hex::encode(id), full_name: request.full_name, error: None })
}

/// Everyone waiting or refused, in the order they were added.
pub fn list(db: &Connection) -> Result<Vec<PendingMember>, Message> {
    let mut statement = db
        .prepare("SELECT id, full_name, error, error_params FROM pending_members ORDER BY created_at, id")
        .map_err(internal)?;
    let rows = statement
        .query_map([], |row| {
            let error: String = row.get(2)?;
            let error_params: String = row.get(3)?;
            Ok(PendingMember {
                id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                full_name: row.get(1)?,
                error: (!error.is_empty())
                    .then(|| Message { key: error, params: serde_json::from_str(&error_params).unwrap_or_default() }),
            })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Drops a user who was not sent yet, e.g. one the server refused.
pub fn delete(db: &Connection, id: &str) -> Result<(), Message> {
    let deleted = db.execute("DELETE FROM pending_members WHERE id = ?1", [row_id(id)?]).map_err(internal)?;
    if deleted == 0 {
        return Err(Message::new("members.pending.errors.notFound"));
    }
    Ok(())
}

/// The longest-waiting user to send (refused ones are not sent again), with its row id.
pub fn next(db: &Connection) -> rusqlite::Result<Option<(Vec<u8>, MemberInput)>> {
    db.query_row(
        "SELECT id, identity, full_name, phone, email, birth_date, is_doctor, medical_code
         FROM pending_members WHERE error = '' ORDER BY created_at, id LIMIT 1",
        [],
        |row| {
            Ok((
                row.get(0)?,
                MemberInput {
                    identity: row.get(1)?,
                    full_name: row.get(2)?,
                    phone: row.get(3)?,
                    email: row.get(4)?,
                    birth_date: row.get(5)?,
                    is_doctor: row.get(6)?,
                    medical_code: row.get(7)?,
                },
            ))
        },
    )
    .optional()
}

/// The server has the user now: they become one of this computer's users, and their row goes.
pub fn sent(db: &Connection, id: &[u8], created: &CreatedMember, now: i64) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    members::save(&tx, created, now)?;
    tx.execute("DELETE FROM pending_members WHERE id = ?1", [id])?;
    tx.commit()
}

/// The server refused the user: kept, with why, until an admin deletes them.
pub fn refused(db: &Connection, id: &[u8], error: &Message) -> rusqlite::Result<()> {
    let params_json = serde_json::Value::Object(error.params.clone()).to_string();
    db.execute(
        "UPDATE pending_members SET error = ?2, error_params = ?3 WHERE id = ?1",
        params![id, error.key, params_json],
    )?;
    Ok(())
}

/// Users waiting to be sent, and refused by the server.
pub fn counts(db: &Connection) -> rusqlite::Result<(u32, u32)> {
    db.query_row(
        "SELECT count(*) FILTER (WHERE error = ''), count(*) FILTER (WHERE error != '') FROM pending_members",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    const NOW: i64 = 1_000_000;
    /// A valid Iranian national ID.
    const IDENTITY: &str = "0499370899";

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-member-queue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[13u8; 32]).unwrap()
    }

    fn input(identity: &str) -> MemberInput {
        MemberInput {
            full_name: " Sara Ahmadi ".into(),
            identity: identity.into(),
            phone: "09121234567".into(),
            email: String::new(),
            birth_date: "1990-05-17".into(),
            is_doctor: true,
            medical_code: "MC-7000".into(),
        }
    }

    #[test]
    fn queued_once_sent_then_gone() {
        let db = database("sent");
        let queued = queue(&db, &input(IDENTITY), NOW).unwrap();
        assert_eq!(queued.full_name, "Sara Ahmadi");
        assert_eq!(queue(&db, &input(IDENTITY), NOW).unwrap_err().key, "members.pending.errors.alreadyPending");
        assert_eq!(counts(&db).unwrap(), (1, 0));

        let (id, member) = next(&db).unwrap().unwrap();
        assert_eq!(
            (member.identity.as_str(), member.phone.as_str(), member.birth_date.as_str()),
            (IDENTITY, "09121234567", "1990-05-17")
        );
        assert_eq!(member.medical_code, "MC-7000");
        assert!(member.is_doctor);

        // A new account has no username: the person is not registered until they sign up.
        let created = CreatedMember {
            id: hex::encode([7u8; 16]),
            username: String::new(),
            full_name: "Sara Ahmadi".into(),
            created: true,
            is_doctor: true,
        };
        sent(&db, &id, &created, NOW).unwrap();
        assert!(list(&db).unwrap().is_empty());
        assert!(next(&db).unwrap().is_none());
        let users = localdb::list_users(&db).unwrap();
        assert!(users.iter().any(|u| u.id == created.id && u.is_doctor && u.username.is_empty()));
    }

    /// Phone and birth date are optional; a birth date that is not a real day is refused.
    #[test]
    fn optional_phone_and_birth_date() {
        let db = database("optional");
        let mut member = MemberInput { phone: String::new(), birth_date: String::new(), ..input(IDENTITY) };
        queue(&db, &member, NOW).unwrap();
        let (_, queued) = next(&db).unwrap().unwrap();
        assert_eq!((queued.phone.as_str(), queued.birth_date.as_str()), ("", ""));

        member.birth_date = "1990-02-30".into();
        assert!(members::create_request(&member).is_err());
    }

    #[test]
    fn refused_kept_until_deleted() {
        let db = database("refused");
        let queued = queue(&db, &input(IDENTITY), NOW).unwrap();
        let (id, _) = next(&db).unwrap().unwrap();
        refused(&db, &id, &Message::new("auth.errors.invalidInput")).unwrap();

        assert!(next(&db).unwrap().is_none());
        assert_eq!(counts(&db).unwrap(), (0, 1));
        assert_eq!(list(&db).unwrap()[0].error.as_ref().unwrap().key, "auth.errors.invalidInput");

        delete(&db, &queued.id).unwrap();
        assert_eq!(delete(&db, &queued.id).unwrap_err().key, "members.pending.errors.notFound");
        assert_eq!(counts(&db).unwrap(), (0, 0));
    }

    #[test]
    fn checks_the_identity() {
        let db = database("identity");
        assert!(queue(&db, &input("123"), NOW).is_err());
        assert_eq!(counts(&db).unwrap(), (0, 0));
    }
}

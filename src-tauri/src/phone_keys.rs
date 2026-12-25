//! The phones that logged in here with a colleague's password (`phone_keys`): each holds a secret key, and a QR
//! code is shown only to a phone that sends a known one. Only the key's SHA-256 is kept, bound to the colleague who
//! logged in. The colleague sees their phones and may remove one, which then needs the password again.
//! Local only: never synced or sent.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::assistant_history::{internal, user_bytes};
use crate::message::Message;
use crate::phone_channel::{AboutPhone, PhoneKey};
use crate::secure;

const KEY_BYTES: usize = 32;
const TEXT_CHARS: usize = 64;
/// The length of a phone's own id, in hex digits.
const PHONE_ID_CHARS: usize = 64;

/// Names a remembered phone: the SHA-256 of its key.
pub type StoredId = [u8; 32];

/// A phone as its login describes it.
pub struct Device {
    /// Its model, for display only: any text the phone chose.
    pub model: String,
    /// The key it holds already for this computer and colleague.
    pub key: Option<PhoneKey>,
    /// None from a phone app older than this.
    pub about: Option<AboutPhone>,
}

/// The key a phone got, in hex, and the phone it stands for here.
pub struct NewKey {
    pub key: String,
    pub stored: StoredId,
}

/// A remembered phone as its colleague sees it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPhone {
    /// `StoredId` in hex.
    pub id: String,
    /// What its owner calls it; "" if unknown.
    pub name: String,
    pub model: String,
    /// Unix milliseconds.
    pub first_connected_at: i64,
    pub last_connected_at: i64,
}

/// Gives the phone of `user_id` (hex) a new key. The same phone, known by the key it holds or by its own id, keeps its place
/// and the time of its first connection.
pub fn remember(db: &Connection, user_id: &str, device: &Device, now: i64) -> Result<NewKey, Message> {
    const SAME_PHONE: &str =
        "user_id = ?1 AND (phone_id = ?3 OR (key_hash = ?2 AND (phone_id IS NULL OR ?3 IS NULL)))";
    let user = user_bytes(user_id)?;
    let key = secure::random_bytes::<KEY_BYTES>();
    let stored = secure::sha256(key.as_slice());
    let old = device.key.as_ref().and_then(stored_id);
    let phone_id = phone_id(device.about.as_ref());
    let name = device.about.as_ref().map_or_else(String::new, |about| clean(&about.name));
    let tx = db.unchecked_transaction().map_err(internal)?;
    let first: Option<i64> = tx
        .query_row(&format!("SELECT min(created_at) FROM phone_keys WHERE {SAME_PHONE}"), params![user, old, phone_id], |row| row.get(0))
        .map_err(internal)?;
    tx.execute(&format!("DELETE FROM phone_keys WHERE {SAME_PHONE}"), params![user, old, phone_id]).map_err(internal)?;
    tx.execute(
        "INSERT INTO phone_keys (key_hash, user_id, phone_id, owner_name, device_name, created_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![stored, user, phone_id, name, model(device.about.as_ref(), &device.model), first.unwrap_or(now), now],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(NewKey { key: hex::encode(key.as_slice()), stored })
}

/// Whether `key` belongs to a phone of `user_id` (hex), and `about` is that phone: a key copied to another phone is not
/// known there.
pub fn is_known(db: &Connection, user_id: &str, key: &PhoneKey, about: Option<&AboutPhone>) -> Result<bool, Message> {
    let Some(stored) = stored_id(key) else { return Ok(false) };
    let known: Option<Option<String>> = db
        .query_row("SELECT phone_id FROM phone_keys WHERE key_hash = ?1 AND user_id = ?2", params![stored, user_bytes(user_id)?], |row| row.get(0))
        .optional()
        .map_err(internal)?;
    Ok(known.is_some_and(|known| known.is_none() || known.as_deref() == phone_id(about)))
}

/// Notes that a phone of `user_id` (hex) connects again, and what it says of itself now; false if it is not remembered.
pub fn came(db: &Connection, user_id: &str, stored: &StoredId, about: Option<&AboutPhone>, now: i64) -> Result<bool, Message> {
    let user = user_bytes(user_id)?;
    let updated = match about {
        None => db.execute("UPDATE phone_keys SET last_used_at = ?3 WHERE key_hash = ?1 AND user_id = ?2", params![stored, user, now]),
        Some(about) => db.execute(
            "UPDATE phone_keys SET last_used_at = ?3, phone_id = coalesce(?4, phone_id), owner_name = ?5,
                device_name = CASE ?6 WHEN '' THEN device_name ELSE ?6 END
             WHERE key_hash = ?1 AND user_id = ?2",
            params![stored, user, now, phone_id(Some(about)), clean(&about.name), clean(&about.model)],
        ),
    };
    Ok(updated.map_err(internal)? > 0)
}

/// The phones of `user_id` (hex), the last connected first.
pub fn list(db: &Connection, user_id: &str) -> Result<Vec<StoredPhone>, Message> {
    let mut statement = db
        .prepare("SELECT key_hash, owner_name, device_name, created_at, last_used_at FROM phone_keys WHERE user_id = ?1 ORDER BY last_used_at DESC, key_hash")
        .map_err(internal)?;
    let phones = statement
        .query_map([user_bytes(user_id)?], |row| {
            Ok(StoredPhone {
                id: hex::encode(row.get::<_, StoredId>(0)?),
                name: row.get(1)?,
                model: row.get(2)?,
                first_connected_at: row.get(3)?,
                last_connected_at: row.get(4)?,
            })
        })
        .map_err(internal)?;
    phones.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Forgets the phone `id` (`StoredPhone::id`) of `user_id` (hex), and its key with it. One that is gone already is fine.
pub fn forget(db: &Connection, user_id: &str, id: &str) -> Result<StoredId, Message> {
    let mut stored = StoredId::default();
    hex::decode_to_slice(id, &mut stored).map_err(internal)?;
    db.execute("DELETE FROM phone_keys WHERE key_hash = ?1 AND user_id = ?2", params![stored, user_bytes(user_id)?]).map_err(internal)?;
    Ok(stored)
}

/// The phone that `key` stands for; `None` if it is not a key at all.
pub fn stored_id(key: &PhoneKey) -> Option<StoredId> {
    let mut bytes = zeroize::Zeroizing::new([0u8; KEY_BYTES]);
    hex::decode_to_slice(key.expose(), bytes.as_mut_slice()).ok()?;
    Some(secure::sha256(bytes.as_slice()))
}

fn phone_id(about: Option<&AboutPhone>) -> Option<&str> {
    let is_id = |id: &&str| id.len() == PHONE_ID_CHARS && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    about?.id.as_deref().filter(is_id)
}

fn model(about: Option<&AboutPhone>, device: &str) -> String {
    about.map(|about| clean(&about.model)).filter(|model| !model.is_empty()).unwrap_or_else(|| clean(device))
}

/// A text the phone chose, as shown.
fn clean(text: &str) -> String {
    text.trim().chars().filter(|c| !c.is_control()).take(TEXT_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    const USER: &str = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    const OTHER: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-phone-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[17u8; 32]).unwrap()
    }

    fn device(model: &str, key: Option<&str>) -> Device {
        Device { model: model.into(), key: key.map(PhoneKey::from), about: None }
    }

    /// A phone that says which one it is: `digit` repeated.
    fn about(digit: &str, name: &str) -> AboutPhone {
        AboutPhone { id: Some(digit.repeat(PHONE_ID_CHARS)), name: name.into(), model: "samsung SM-A546E".into() }
    }

    fn known(db: &Connection, user: &str, key: &str, about: Option<&AboutPhone>) -> bool {
        is_known(db, user, &key.into(), about).unwrap()
    }

    #[test]
    fn a_key_is_known_only_for_the_colleague_who_logged_in() {
        let db = database("known");
        let key = remember(&db, USER, &device("Pixel", None), 1).unwrap().key;
        assert_eq!(key.len(), KEY_BYTES * 2);
        assert!(known(&db, USER, &key, None));
        assert!(!known(&db, OTHER, &key, None));
        for wrong in ["", "zz", "00", &"00".repeat(KEY_BYTES), &format!("{key}00")] {
            assert!(!known(&db, USER, wrong, None), "{wrong}");
        }
    }

    #[test]
    fn a_new_login_replaces_the_key_of_that_phone_only() {
        let db = database("replaced");
        let first = remember(&db, USER, &device("Pixel", None), 1).unwrap().key;
        let second_phone = remember(&db, USER, &device("Galaxy", None), 2).unwrap().key;
        // Another colleague's login with that key takes nothing from its owner.
        let others = remember(&db, OTHER, &device("Pixel", Some(&first)), 3).unwrap().key;
        assert!(known(&db, USER, &first, None));

        let next = remember(&db, USER, &device("Pixel", Some(&first)), 5).unwrap().key;
        assert!(!known(&db, USER, &first, None));
        assert!(known(&db, USER, &next, None) && known(&db, USER, &second_phone, None) && known(&db, OTHER, &others, None));
        let times: Vec<_> = list(&db, USER).unwrap().into_iter().map(|p| (p.model, p.first_connected_at, p.last_connected_at)).collect();
        assert_eq!(times, [("Pixel".into(), 1, 5), ("Galaxy".into(), 2, 2)]);
    }

    /// The app was installed again: the key is lost, the phone's own id is not.
    #[test]
    fn a_phone_is_recognized_by_its_id() {
        let db = database("id");
        let login = |digit: &str, now| remember(&db, USER, &Device { about: Some(about(digit, "Sara")), ..device("SM-A546E", None) }, now).unwrap();
        let first = login("a", 1).key;
        let again = login("a", 7);
        assert!(!known(&db, USER, &first, Some(&about("a", ""))));
        let phones = list(&db, USER).unwrap();
        assert_eq!(phones.len(), 1);
        assert_eq!((phones[0].name.as_str(), phones[0].model.as_str()), ("Sara", "samsung SM-A546E"));
        assert_eq!((phones[0].first_connected_at, phones[0].last_connected_at), (1, 7));

        // Its key does not work on another phone, and that phone's login leaves this one alone.
        assert!(known(&db, USER, &again.key, Some(&about("a", ""))));
        assert!(!known(&db, USER, &again.key, Some(&about("b", ""))) && !known(&db, USER, &again.key, None));
        let copied = Device { key: Some(again.key.as_str().into()), about: Some(about("b", "")), ..device("", None) };
        remember(&db, USER, &copied, 8).unwrap();
        assert_eq!(list(&db, USER).unwrap().len(), 2);
    }

    #[test]
    fn coming_back_is_noted_and_a_removed_phone_is_unknown() {
        let db = database("came");
        let new = remember(&db, USER, &device("Pixel", None), 1).unwrap();
        // The first time it says which phone it is, after the app was updated.
        assert!(came(&db, USER, &new.stored, Some(&about("a", "Sara")), 5).unwrap());
        assert!(came(&db, USER, &new.stored, None, 6).unwrap());
        assert!(!came(&db, OTHER, &new.stored, None, 7).unwrap());
        let phones = list(&db, USER).unwrap();
        assert_eq!((phones[0].name.as_str(), phones[0].first_connected_at, phones[0].last_connected_at), ("Sara", 1, 6));
        assert!(!known(&db, USER, &new.key, Some(&about("b", ""))));

        forget(&db, OTHER, &phones[0].id).unwrap();
        assert_eq!(list(&db, USER).unwrap().len(), 1, "only their own");
        assert_eq!(forget(&db, USER, &phones[0].id).unwrap(), new.stored);
        assert!(!known(&db, USER, &new.key, Some(&about("a", ""))) && !came(&db, USER, &new.stored, None, 8).unwrap());
        assert!(list(&db, USER).unwrap().is_empty());
        assert!(forget(&db, USER, "not an id").is_err());
    }

    #[test]
    fn the_key_is_stored_as_its_hash_and_the_texts_are_cleaned() {
        let db = database("stored");
        let key = remember(&db, USER, &device(&format!(" Pi\u{0}xel\n{}", "x".repeat(100)), None), 1).unwrap().key;
        let (hash, model): (Vec<u8>, String) =
            db.query_row("SELECT key_hash, device_name FROM phone_keys", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(hash, secure::sha256(&hex::decode(&key).unwrap()));
        assert_eq!(model, format!("Pixel{}", "x".repeat(TEXT_CHARS - 5)));
        // What is not an id is not kept as one.
        for id in ["", "abc", &"A".repeat(PHONE_ID_CHARS)] {
            assert_eq!(phone_id(Some(&AboutPhone { id: Some(id.into()), ..AboutPhone::default() })), None, "{id}");
        }
    }
}

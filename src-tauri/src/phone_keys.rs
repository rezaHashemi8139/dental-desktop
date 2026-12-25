//! The phones that logged in here with a colleague's password (`phone_keys`): each holds a secret key, and a QR
//! code is shown only to a phone that sends a known one. Only the key's SHA-256 is kept, bound to the colleague who
//! logged in. Local only: never synced or sent.

use rusqlite::{params, Connection};

use crate::assistant_history::{internal, user_bytes};
use crate::message::Message;
use crate::phone_channel::PhoneKey;
use crate::secure;

const KEY_BYTES: usize = 32;
const NAME_CHARS: usize = 64;

/// A phone as its login describes it.
pub struct Device {
    /// Its model, for display only: any text the phone chose.
    pub name: String,
    /// The key it holds already for this computer and colleague.
    pub key: Option<PhoneKey>,
}

/// Gives the phone of `user_id` (hex) a new key, in hex, in place of the one it holds already.
pub fn remember(db: &Connection, user_id: &str, device: &Device, now: i64) -> Result<String, Message> {
    let user = user_bytes(user_id)?;
    let key = secure::random_bytes::<KEY_BYTES>();
    let name: String = device.name.trim().chars().filter(|c| !c.is_control()).take(NAME_CHARS).collect();
    let tx = db.unchecked_transaction().map_err(internal)?;
    if let Some(old) = device.key.as_ref().and_then(hash) {
        tx.execute("DELETE FROM phone_keys WHERE key_hash = ?1 AND user_id = ?2", params![old, user]).map_err(internal)?;
    }
    tx.execute(
        "INSERT INTO phone_keys (key_hash, user_id, device_name, created_at, last_used_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![secure::sha256(key.as_slice()), user, name, now],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(hex::encode(key.as_slice()))
}

/// Whether `key` belongs to a phone of `user_id` (hex); notes its use.
pub fn is_known(db: &Connection, user_id: &str, key: &PhoneKey, now: i64) -> Result<bool, Message> {
    let Some(hash) = hash(key) else { return Ok(false) };
    let used = db
        .execute("UPDATE phone_keys SET last_used_at = ?3 WHERE key_hash = ?1 AND user_id = ?2", params![hash, user_bytes(user_id)?, now])
        .map_err(internal)?;
    Ok(used > 0)
}

/// What is stored of `key`; `None` if it is not a key at all.
fn hash(key: &PhoneKey) -> Option<[u8; 32]> {
    let mut bytes = zeroize::Zeroizing::new([0u8; KEY_BYTES]);
    hex::decode_to_slice(key.expose(), bytes.as_mut_slice()).ok()?;
    Some(secure::sha256(bytes.as_slice()))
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

    fn device(name: &str, key: Option<&str>) -> Device {
        Device { name: name.into(), key: key.map(PhoneKey::from) }
    }

    #[test]
    fn a_key_is_known_only_for_the_colleague_who_logged_in() {
        let db = database("known");
        let key = remember(&db, USER, &device("Pixel", None), 1).unwrap();
        assert_eq!(key.len(), KEY_BYTES * 2);
        assert!(is_known(&db, USER, &key.as_str().into(), 5).unwrap());
        assert!(!is_known(&db, OTHER, &key.as_str().into(), 6).unwrap());
        for wrong in ["", "zz", "00", &"00".repeat(KEY_BYTES), &format!("{key}00")] {
            assert!(!is_known(&db, USER, &wrong.into(), 7).unwrap(), "{wrong}");
        }
        let times: (i64, i64) = db.query_row("SELECT created_at, last_used_at FROM phone_keys", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(times, (1, 5));
    }

    #[test]
    fn a_new_login_replaces_the_key_of_that_phone_only() {
        let db = database("replaced");
        let first = remember(&db, USER, &device("Pixel", None), 1).unwrap();
        let second_phone = remember(&db, USER, &device("Galaxy", None), 2).unwrap();
        // Another colleague's login with that key takes nothing from its owner.
        let others = remember(&db, OTHER, &device("Pixel", Some(&first)), 3).unwrap();
        assert!(is_known(&db, USER, &first.as_str().into(), 4).unwrap());

        let next = remember(&db, USER, &device("Pixel", Some(&first)), 5).unwrap();
        assert!(!is_known(&db, USER, &first.as_str().into(), 6).unwrap());
        assert!(is_known(&db, USER, &next.as_str().into(), 6).unwrap());
        assert!(is_known(&db, USER, &second_phone.as_str().into(), 6).unwrap());
        assert!(is_known(&db, OTHER, &others.as_str().into(), 6).unwrap());
    }

    #[test]
    fn the_key_is_stored_as_its_hash_and_the_name_is_cleaned() {
        let db = database("stored");
        let key = remember(&db, USER, &device(&format!(" Pi\u{0}xel\n{}", "x".repeat(100)), None), 1).unwrap();
        let (hash, name): (Vec<u8>, String) =
            db.query_row("SELECT key_hash, device_name FROM phone_keys", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(hash, secure::sha256(&hex::decode(&key).unwrap()));
        assert_eq!(name, format!("Pixel{}", "x".repeat(NAME_CHARS - 5)));
    }
}

//! The profile of a patient's mouth: the current state of each permanent tooth (PatientTooth
//! in dental-server/proto/dental/v1/patient.proto). Shared with every clinic that treats the
//! patient, like the patient's own details; the latest change of a tooth wins.
//!
//! A tooth without a row is healthy and in its place. Resetting one stores those values
//! rather than deleting the row, so that the reset reaches the other computers too.
//!
//! Synced by sync.rs (localdb::SYNCED_TABLES).

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::message::Message;
use crate::patients::{next_update, CHANGED_STATE};
use crate::secure;

/// The server's limits (PatientTooth in patient.proto).
const MAX_NOTES_CHARS: usize = 1000;
const MAX_MESIAL_TILT: i32 = 90;
const MAX_BUCCAL_TILT: i32 = 45;
const MAX_DEPTH: i32 = 140;

pub const STATUS_PRESENT: &str = "present";
pub const STATUS_IMPLANT: &str = "implant";
/// Extracted or lost.
pub const STATUS_MISSING: &str = "missing";
/// Never erupted.
pub const STATUS_ABSENT: &str = "absent";
pub const STATUSES: &[&str] = &[STATUS_PRESENT, STATUS_IMPLANT, STATUS_MISSING, STATUS_ABSENT];

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_patient(hex_id: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err("patients.errors.notFound"))
}

/// The state of a tooth, as edited on the patient's page and sent to it (src/lib/patient-teeth.ts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToothState {
    /// FDI: the quadrant (1 to 4), then the place from the midline (1 to 8).
    pub number: u8,
    /// One of STATUSES.
    pub status: String,
    pub caries: bool,
    pub filled: bool,
    pub root_canal: bool,
    pub crown: bool,
    /// Degrees, positive towards the midline.
    pub mesial_tilt: i32,
    /// Degrees, positive towards the cheek or lip.
    pub buccal_tilt: i32,
    /// How deep it is in the bone, in tenths of a millimetre.
    pub depth: i32,
    pub notes: String,
}

/// A tooth as stored, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToothRecord {
    #[serde(flatten)]
    pub state: ToothState,
    pub sync_state: String,
}

/// The id every computer gives this tooth of this patient, offline too, as the server checks it: the first
/// 16 bytes of SHA-256("dental/tooth/v1" 0x00 <patient id> <number>), as a UUID of version 8.
pub fn tooth_id(patient: &[u8], number: u8) -> [u8; 16] {
    let input = [b"dental/tooth/v1\0", patient, &[number]].concat();
    let mut id = [0u8; 16];
    id.copy_from_slice(&secure::sha256(&input)[..16]);
    id[6] = (id[6] & 0x0f) | 0x80; // version 8
    id[8] = (id[8] & 0x3f) | 0x80; // RFC 4122 variant
    id
}

fn is_tooth(number: u8) -> bool {
    (1..=4).contains(&(number / 10)) && (1..=8).contains(&(number % 10))
}

/// Refuses what the app's own form never sends, and returns the notes as they are stored.
fn check(tooth: &ToothState) -> Result<String, Message> {
    if !is_tooth(tooth.number)
        || !STATUSES.contains(&tooth.status.as_str())
        || tooth.mesial_tilt.abs() > MAX_MESIAL_TILT
        || tooth.buccal_tilt.abs() > MAX_BUCCAL_TILT
        || !(0..=MAX_DEPTH).contains(&tooth.depth)
    {
        return Err(internal(format!("invalid state of tooth {}", tooth.number)));
    }
    let notes = tooth.notes.trim();
    if notes.chars().count() > MAX_NOTES_CHARS {
        return Err(err("patients.errors.tooLong").with("max", MAX_NOTES_CHARS));
    }
    Ok(notes.to_owned())
}

fn record_from_row(row: &Row) -> rusqlite::Result<ToothRecord> {
    Ok(ToothRecord {
        state: ToothState {
            number: row.get(0)?,
            status: row.get(1)?,
            caries: row.get(2)?,
            filled: row.get(3)?,
            root_canal: row.get(4)?,
            crown: row.get(5)?,
            mesial_tilt: row.get(6)?,
            buccal_tilt: row.get(7)?,
            depth: row.get(8)?,
            notes: row.get(9)?,
        },
        sync_state: row.get(10)?,
    })
}

/// The teeth recorded for a patient, by number.
pub fn list(db: &Connection, patient_id: &str) -> Result<Vec<ToothRecord>, Message> {
    let mut statement = db
        .prepare(
            "SELECT number, status, caries, filled, root_canal, crown, mesial_tilt, buccal_tilt, depth, notes, sync_state
             FROM patient_teeth WHERE patient_id = ?1 ORDER BY number",
        )
        .map_err(internal)?;
    let rows = statement.query_map([parse_patient(patient_id)?], record_from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Stores the state of one tooth and marks the change for syncing.
pub fn save(db: &Connection, patient_id: &str, tooth: &ToothState, now: i64) -> Result<(), Message> {
    let patient = parse_patient(patient_id)?;
    let notes = check(tooth)?;
    let tx = db.unchecked_transaction().map_err(internal)?;
    let known: bool = tx
        .query_row("SELECT EXISTS (SELECT 1 FROM patients WHERE id = ?1)", [patient], |row| row.get(0))
        .map_err(internal)?;
    if !known {
        return Err(err("patients.errors.notFound"));
    }
    let id = tooth_id(&patient, tooth.number);
    let previous: Option<i64> = tx
        .query_row("SELECT updated_at FROM patient_teeth WHERE id = ?1", [id], |row| row.get(0))
        .optional()
        .map_err(internal)?;
    tx.execute(
        &format!(
            "INSERT INTO patient_teeth (id, patient_id, number, status, caries, filled, root_canal, crown, mesial_tilt,
                buccal_tilt, depth, notes, updated_at, created_at, sync_state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'new')
             ON CONFLICT (id) DO UPDATE SET
                status = excluded.status, caries = excluded.caries, filled = excluded.filled,
                root_canal = excluded.root_canal, crown = excluded.crown, mesial_tilt = excluded.mesial_tilt,
                buccal_tilt = excluded.buccal_tilt, depth = excluded.depth, notes = excluded.notes,
                updated_at = excluded.updated_at, sync_state = {CHANGED_STATE}"
        ),
        params![
            id,
            patient,
            tooth.number,
            tooth.status,
            tooth.caries,
            tooth.filled,
            tooth.root_canal,
            tooth.crown,
            tooth.mesial_tilt,
            tooth.buccal_tilt,
            tooth.depth,
            notes,
            next_update(previous, now),
            now,
        ],
    )
    .map_err(internal)?;
    tx.commit().map_err(internal)
}

/// After a corrected identity code (patients::save_patient): the teeth follow their patient, with the ids they
/// have there. The server has none of them under that patient.
pub(crate) fn move_to_patient(db: &Connection, from: &[u8; 16], to: &[u8; 16]) -> rusqlite::Result<()> {
    let numbers: Vec<u8> = db
        .prepare("SELECT number FROM patient_teeth WHERE patient_id = ?1")?
        .query_map([from], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for number in numbers {
        db.execute(
            "UPDATE patient_teeth SET id = ?3, patient_id = ?2, sync_state = 'new' WHERE patient_id = ?1 AND number = ?4",
            params![from, to, tooth_id(to, number), number],
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_tooth(number: u8) -> ToothState {
    ToothState {
        number,
        status: STATUS_PRESENT.into(),
        caries: false,
        filled: false,
        root_canal: false,
        crown: false,
        mesial_tilt: 0,
        buccal_tilt: 0,
        depth: 0,
        notes: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;
    use crate::patients::{self, PatientInput};

    fn input(identity: &str) -> PatientInput {
        PatientInput {
            identity: identity.into(),
            first_name: "Sara".into(),
            last_name: "Ahmadi".into(),
            birth_date: String::new(),
            gender: "female".into(),
            blood_type: String::new(),
            phone: String::new(),
            landline: String::new(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        }
    }

    fn database(name: &str) -> (Connection, String) {
        let dir = std::env::temp_dir().join(format!("dental-teeth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[14u8; 32]).unwrap();
        let patient = patients::save_patient(&db, None, &input("0012345679"), 1).unwrap();
        (db, patient.id)
    }

    fn updated_at(db: &Connection) -> i64 {
        db.query_row("SELECT updated_at FROM patient_teeth", [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn a_tooth_is_stored_once_and_the_latest_state_stays() {
        let (db, patient) = database("save");
        let wisdom = ToothState { mesial_tilt: 88, depth: 95, notes: " Near the nerve ".into(), ..test_tooth(38) };
        save(&db, &patient, &wisdom, 100).unwrap();
        save(&db, &patient, &ToothState { root_canal: true, crown: true, ..test_tooth(16) }, 100).unwrap();
        let listed = list(&db, &patient).unwrap();
        assert_eq!(listed.iter().map(|tooth| tooth.state.number).collect::<Vec<_>>(), [16, 38]);
        assert_eq!(listed[1].state, ToothState { notes: "Near the nerve".into(), ..wisdom });

        db.execute("DELETE FROM patient_teeth WHERE number = 16", []).unwrap();
        db.execute("UPDATE patient_teeth SET sync_state = 'synced'", []).unwrap();
        save(&db, &patient, &test_tooth(38), 100).unwrap();
        let reset = list(&db, &patient).unwrap();
        assert_eq!((reset.len(), &reset[0].state, reset[0].sync_state.as_str()), (1, &test_tooth(38), "changed"));
        assert_eq!(updated_at(&db), 101, "later than the state it replaces, even on the same clock tick");
    }

    /// The same values as dental-server's tests: both sides must agree.
    #[test]
    fn tooth_id_matches_the_server() {
        let patient = patients::patient_id("0012345679");
        assert_eq!(hex::encode(tooth_id(&patient, 36)), "8ce83ce0fb138c00892d9452f6d8a701");
        assert_eq!(hex::encode(tooth_id(&patient, 11)), "f2c3c5d40566889d825f71c01b6321aa");
    }

    #[test]
    fn checks_the_state() {
        let (db, patient) = database("checks");
        for bad in [
            test_tooth(19),
            test_tooth(51),
            test_tooth(8),
            ToothState { status: "lost".into(), ..test_tooth(11) },
            ToothState { mesial_tilt: -91, ..test_tooth(11) },
            ToothState { buccal_tilt: 46, ..test_tooth(11) },
            ToothState { depth: 141, ..test_tooth(11) },
            ToothState { depth: -1, ..test_tooth(11) },
        ] {
            assert!(save(&db, &patient, &bad, 1).is_err(), "{bad:?}");
        }
        let long = ToothState { notes: "x".repeat(MAX_NOTES_CHARS + 1), ..test_tooth(11) };
        assert_eq!(save(&db, &patient, &long, 1).unwrap_err().key, "patients.errors.tooLong");
        let nobody = hex::encode([9u8; 16]);
        assert_eq!(save(&db, &nobody, &test_tooth(11), 1).unwrap_err().key, "patients.errors.notFound");
        assert!(list(&db, &patient).unwrap().is_empty());
    }

    #[test]
    fn teeth_follow_a_corrected_identity_code_with_its_ids() {
        let (db, patient) = database("identity");
        save(&db, &patient, &test_tooth(36), 1).unwrap();
        let corrected = patients::save_patient(&db, Some(&patient), &input("1234567891"), 2).unwrap();
        assert_eq!(list(&db, &corrected.id).unwrap().len(), 1);
        let id: Vec<u8> = db.query_row("SELECT id FROM patient_teeth", [], |row| row.get(0)).unwrap();
        assert_eq!(id, tooth_id(&hex::decode(&corrected.id).unwrap(), 36));
    }
}

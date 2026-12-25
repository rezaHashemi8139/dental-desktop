//! A patient's medical alerts: what every dentist must know before treating them
//! (drug allergies, current medications, conditions, important notes). Shared with
//! every clinic that treats the patient (MedicalAlert in
//! dental-server/proto/dental/v1/patient.proto).
//!
//! Nothing is ever overwritten: every change is a new, immutable version of the
//! alert (`id`), with the same `entry_id` and `replaces_id` pointing at the version
//! it changes; removing an alert is a version with `removed` set. The local table
//! keeps one row per version: the versions recorded here until the server has them
//! (all of them are sent, in order, so the full history reaches the server), and
//! the current version the server sent of each alert. The current version of an
//! alert is, as on the server, one that no other version replaces; between several
//! (edits made at the same time on different computers), the one recorded last
//! (ties: the larger id). A computer whose clock is wrong cannot reorder a chain.
//! Only current versions are shown, never the history (that is the admin panel's).
//!
//! Synced by sync.rs (localdb::SYNCED_TABLES). A version never changes once
//! recorded, so its `updated_at` is its `recorded_at`.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::localdb::SYNC_SYNCED;
use crate::message::Message;
use crate::secure;

/// The server's limits (MedicalAlert in patient.proto), in characters.
const MAX_TITLE_CHARS: usize = 200;
const MAX_DETAILS_CHARS: usize = 2000;

pub const CATEGORIES: &[&str] = &["allergy", "medication", "condition", "note"];
pub const SEVERITIES: &[&str] = &["info", "warning", "critical"];

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err(not_found))
}

/// The title on one line, without repeated or surrounding whitespace (the server
/// refuses anything else).
fn title(text: &str) -> Result<String, Message> {
    let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return Err(err("patients.alerts.errors.titleRequired"));
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(err("patients.errors.tooLong").with("max", MAX_TITLE_CHARS));
    }
    Ok(title)
}

fn details(text: &str) -> Result<String, Message> {
    let details = text.trim();
    if details.chars().count() > MAX_DETAILS_CHARS {
        return Err(err("patients.errors.tooLong").with("max", MAX_DETAILS_CHARS));
    }
    Ok(details.to_owned())
}

fn one_of(value: &str, allowed: &[&str]) -> Result<String, Message> {
    if allowed.contains(&value) {
        Ok(value.to_owned())
    } else {
        Err(internal(format!("unknown medical alert value {value:?}")))
    }
}

/// An alert as typed in a form.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertInput {
    /// The patient (hex).
    pub patient_id: String,
    /// One of CATEGORIES.
    pub category: String,
    /// One of SEVERITIES.
    pub severity: String,
    pub title: String,
    #[serde(default)]
    pub details: String,
}

/// The current version of an alert, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertRecord {
    /// The alert (hex): what to edit or remove.
    pub entry_id: String,
    pub patient_id: String,
    pub category: String,
    pub severity: String,
    pub title: String,
    pub details: String,
    /// Unix milliseconds. Who recorded it, and where, is for the admin panel only.
    pub recorded_at: i64,
    pub sync_state: String,
}

/// One version, as stored.
struct Version {
    id: [u8; 16],
    entry_id: [u8; 16],
    replaces_id: Option<[u8; 16]>,
    patient_id: [u8; 16],
    category: String,
    severity: String,
    title: String,
    details: String,
    removed: bool,
    recorded_at: i64,
    recorded_by: Vec<u8>,
}

/// What makes `a` not the current version of its alert, as on the server: another
/// version replaces it (whatever the clocks say), or, between versions nothing
/// replaces (edits made at the same time elsewhere), another was recorded later
/// (ties: the larger id).
const NOT_CURRENT: &str = "SELECT 1 FROM medical_alerts later WHERE later.entry_id = a.entry_id
    AND (later.replaces_id = a.id
        OR (NOT EXISTS (SELECT 1 FROM medical_alerts newer WHERE newer.replaces_id = later.id)
            AND (later.recorded_at > a.recorded_at OR (later.recorded_at = a.recorded_at AND later.id > a.id))))";

const RECORD_COLUMNS: &str =
    "a.entry_id, a.patient_id, a.category, a.severity, a.title, a.details, a.recorded_at, a.sync_state, a.removed, a.id";

fn record_from_row(row: &Row) -> rusqlite::Result<AlertRecord> {
    Ok(AlertRecord {
        entry_id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        patient_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
        category: row.get(2)?,
        severity: row.get(3)?,
        title: row.get(4)?,
        details: row.get(5)?,
        recorded_at: row.get(6)?,
        sync_state: row.get(7)?,
    })
}

/// The current version of `entry`: (record, removed, version id).
fn current(db: &Connection, entry: &[u8; 16]) -> Result<Option<(AlertRecord, bool, [u8; 16])>, Message> {
    db.query_row(
        &format!("SELECT {RECORD_COLUMNS} FROM medical_alerts a WHERE a.entry_id = ?1 AND NOT EXISTS ({NOT_CURRENT})"),
        [entry],
        |row| {
            let id: Vec<u8> = row.get(9)?;
            Ok((record_from_row(row)?, row.get::<_, bool>(8)?, id.try_into().unwrap_or_default()))
        },
    )
    .optional()
    .map_err(internal)
}

/// A patient's alerts (current versions, not removed): the most serious first,
/// then the latest recorded.
pub fn list(db: &Connection, patient_id: &str) -> Result<Vec<AlertRecord>, Message> {
    let patient = parse_id(patient_id, "patients.errors.notFound")?;
    let mut statement = db
        .prepare(&format!(
            "SELECT {RECORD_COLUMNS} FROM medical_alerts a
             WHERE a.patient_id = ?1 AND a.removed = 0 AND NOT EXISTS ({NOT_CURRENT})
             ORDER BY CASE a.severity WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, a.recorded_at DESC"
        ))
        .map_err(internal)?;
    let rows = statement.query_map([patient], record_from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

fn insert(db: &Connection, version: &Version, now: i64) -> Result<(), Message> {
    db.execute(
        "INSERT INTO medical_alerts (id, entry_id, replaces_id, patient_id, category, severity, title, details,
            removed, recorded_at, recorded_by, created_at, updated_at, sync_state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?10, 'new')",
        params![
            version.id,
            version.entry_id,
            version.replaces_id,
            version.patient_id,
            version.category,
            version.severity,
            version.title,
            version.details,
            version.removed,
            version.recorded_at,
            version.recorded_by,
            now,
        ],
    )
    .map_err(internal)?;
    Ok(())
}

fn session_user(session: &SessionInfo) -> Result<Vec<u8>, Message> {
    hex::decode(&session.user_id).map_err(|_| internal("session user id is not hex"))
}

/// Records a new alert (no `entry_id`), or a new version of one. Returns its current version.
pub fn save(
    db: &Connection,
    session: &SessionInfo,
    entry_id: Option<&str>,
    input: &AlertInput,
    now: i64,
) -> Result<AlertRecord, Message> {
    let patient = parse_id(&input.patient_id, "patients.errors.notFound")?;
    let known: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM patients WHERE id = ?1)", [patient], |row| row.get(0))
        .map_err(internal)?;
    if !known {
        return Err(err("patients.errors.notFound"));
    }
    let category = one_of(&input.category, CATEGORIES)?;
    let severity = one_of(&input.severity, SEVERITIES)?;
    let title = title(&input.title)?;
    let details = details(&input.details)?;

    let tx = db.unchecked_transaction().map_err(internal)?;
    let id = *secure::random_bytes::<16>();
    let (entry, replaces_id, recorded_at) = match entry_id {
        None => (id, None, now),
        Some(hex_id) => {
            let entry = parse_id(hex_id, "patients.alerts.errors.notFound")?;
            let (previous, removed, previous_id) = current(&tx, &entry)?
                .filter(|(record, _, _)| record.patient_id == hex::encode(patient))
                .ok_or_else(|| err("patients.alerts.errors.notFound"))?;
            if removed {
                return Err(err("patients.alerts.errors.notFound"));
            }
            // Recorded after the version it replaces, so it becomes the current one.
            (entry, Some(previous_id), now.max(previous.recorded_at + 1))
        }
    };
    insert(
        &tx,
        &Version {
            id,
            entry_id: entry,
            replaces_id,
            patient_id: patient,
            category,
            severity,
            title,
            details,
            removed: false,
            recorded_at,
            recorded_by: session_user(session)?,
        },
        now,
    )?;
    let (saved, _, _) = current(&tx, &entry)?.ok_or_else(|| internal("saved medical alert not found"))?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// Removes an alert: a new version that says it no longer applies.
pub fn remove(db: &Connection, session: &SessionInfo, entry_id: &str, now: i64) -> Result<(), Message> {
    let entry = parse_id(entry_id, "patients.alerts.errors.notFound")?;
    let tx = db.unchecked_transaction().map_err(internal)?;
    let (previous, removed, previous_id) =
        current(&tx, &entry)?.ok_or_else(|| err("patients.alerts.errors.notFound"))?;
    if removed {
        return Err(err("patients.alerts.errors.notFound"));
    }
    let patient = parse_id(&previous.patient_id, "patients.errors.notFound")?;
    insert(
        &tx,
        &Version {
            id: *secure::random_bytes::<16>(),
            entry_id: entry,
            replaces_id: Some(previous_id),
            patient_id: patient,
            // The server still checks these on a removal.
            category: previous.category,
            severity: previous.severity,
            title: previous.title,
            details: previous.details,
            removed: true,
            recorded_at: now.max(previous.recorded_at + 1),
            recorded_by: session_user(session)?,
        },
        now,
    )?;
    tx.commit().map_err(internal)
}

/// Forgets the versions of `entry` the server already has and that are not its
/// current one, and the whole alert once its current version is a removal the
/// server has. Versions not sent yet always stay: they still have to go.
pub(crate) fn prune(db: &Connection, entry: &[u8]) -> rusqlite::Result<()> {
    db.execute(
        &format!(
            "DELETE FROM medical_alerts AS a WHERE a.entry_id = ?1 AND a.sync_state = '{SYNC_SYNCED}'
               AND (EXISTS ({NOT_CURRENT}) OR a.removed = 1)"
        ),
        [entry],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_STAFF};
    use crate::patients::{self, PatientInput};

    fn database(name: &str) -> (Connection, String) {
        let dir = std::env::temp_dir().join(format!("dental-medical-alerts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[13u8; 32]).unwrap();
        localdb::record_login(&db, &[1; 16], "doctor", "Dr. A", ROLE_STAFF, 1).unwrap();
        let patient = patients::save_patient(&db, None, &patient_input(), 1).unwrap();
        (db, patient.id)
    }

    fn patient_input() -> PatientInput {
        PatientInput {
            identity: "0012345679".into(),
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

    fn session() -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: "doctor".into(),
            full_name: "Dr. A".into(),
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

    fn input(patient: &str, title: &str) -> AlertInput {
        AlertInput {
            patient_id: patient.into(),
            category: "allergy".into(),
            severity: "critical".into(),
            title: title.into(),
            details: String::new(),
        }
    }

    fn versions(db: &Connection) -> i64 {
        db.query_row("SELECT count(*) FROM medical_alerts", [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn every_change_is_a_new_version_and_only_the_current_one_shows() {
        let (db, patient) = database("versions");
        let created = save(&db, &session(), None, &input(&patient, "  Penicillin \n "), 100).unwrap();
        assert_eq!(created.title, "Penicillin", "one line, trimmed");

        let edited = save(&db, &session(), Some(&created.entry_id), &input(&patient, "Penicillin, amoxicillin"), 100).unwrap();
        assert_eq!(edited.entry_id, created.entry_id);
        assert_eq!(edited.recorded_at, 101, "after the version it replaces, even on the same clock tick");
        assert_eq!(versions(&db), 2, "the first version is kept");
        let listed = list(&db, &patient).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "Penicillin, amoxicillin");

        let (replaces, first): (Vec<u8>, Vec<u8>) = db
            .query_row(
                "SELECT a.replaces_id, b.id FROM medical_alerts a JOIN medical_alerts b ON b.id = b.entry_id
                 WHERE a.id <> a.entry_id",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(replaces, first, "the edit replaces the first version");

        remove(&db, &session(), &created.entry_id, 200).unwrap();
        assert!(list(&db, &patient).unwrap().is_empty());
        assert_eq!(versions(&db), 3, "the removal is a version too, to be sent");
        assert_eq!(remove(&db, &session(), &created.entry_id, 300).unwrap_err().key, "patients.alerts.errors.notFound");
        assert!(save(&db, &session(), Some(&created.entry_id), &input(&patient, "x"), 300).is_err());
    }

    #[test]
    fn a_replaced_version_is_never_current_whatever_the_clocks() {
        let (db, patient) = database("clocks");
        let created = save(&db, &session(), None, &input(&patient, "Aspirin"), 1000).unwrap();
        let first: Vec<u8> = db.query_row("SELECT id FROM medical_alerts", [], |row| row.get(0)).unwrap();
        // An edit from a computer whose clock is behind, with a smaller id.
        db.execute(
            "INSERT INTO medical_alerts (id, entry_id, replaces_id, patient_id, category, severity, title, details,
                removed, recorded_at, recorded_by, created_at, updated_at, sync_state)
             SELECT zeroblob(16), entry_id, id, patient_id, category, severity, 'Aspirin, ibuprofen', details,
                0, 10, recorded_by, 10, 10, 'synced' FROM medical_alerts",
            [],
        )
        .unwrap();
        assert_eq!(list(&db, &patient).unwrap()[0].title, "Aspirin, ibuprofen", "it replaces the first version");

        // Two versions that both replace the first (made at the same time elsewhere): the later one wins.
        db.execute(
            "INSERT INTO medical_alerts (id, entry_id, replaces_id, patient_id, category, severity, title, details,
                removed, recorded_at, recorded_by, created_at, updated_at, sync_state)
             SELECT randomblob(16), entry_id, ?1, patient_id, category, severity, 'Aspirin (elsewhere)', details,
                0, 2000, recorded_by, 2000, 2000, 'synced' FROM medical_alerts WHERE id = ?1",
            [&first],
        )
        .unwrap();
        assert_eq!(list(&db, &patient).unwrap()[0].title, "Aspirin (elsewhere)");
        db.execute("UPDATE medical_alerts SET sync_state = 'synced'", []).unwrap();
        prune(&db, &hex::decode(&created.entry_id).unwrap()).unwrap();
        assert_eq!(versions(&db), 1, "the server has the others");
        assert_eq!(list(&db, &patient).unwrap()[0].title, "Aspirin (elsewhere)");
    }

    #[test]
    fn checks_the_input() {
        let (db, patient) = database("checks");
        assert_eq!(save(&db, &session(), None, &input(&patient, " \n "), 1).unwrap_err().key, "patients.alerts.errors.titleRequired");
        assert_eq!(save(&db, &session(), None, &input(&patient, &"x".repeat(201)), 1).unwrap_err().key, "patients.errors.tooLong");
        let mut bad = input(&patient, "x");
        bad.severity = "huge".into();
        assert!(save(&db, &session(), None, &bad, 1).is_err());
        assert_eq!(
            save(&db, &session(), None, &input(&hex::encode([9u8; 16]), "x"), 1).unwrap_err().key,
            "patients.errors.notFound"
        );
    }

    #[test]
    fn pruning_keeps_what_has_not_been_sent() {
        let (db, patient) = database("prune");
        let created = save(&db, &session(), None, &input(&patient, "Latex"), 100).unwrap();
        save(&db, &session(), Some(&created.entry_id), &input(&patient, "Latex gloves"), 200).unwrap();
        let entry = hex::decode(&created.entry_id).unwrap();
        prune(&db, &entry).unwrap();
        assert_eq!(versions(&db), 2, "nothing sent yet");

        db.execute("UPDATE medical_alerts SET sync_state = 'synced'", []).unwrap();
        prune(&db, &entry).unwrap();
        assert_eq!(versions(&db), 1, "only the current version stays");
        assert_eq!(list(&db, &patient).unwrap()[0].title, "Latex gloves");

        remove(&db, &session(), &created.entry_id, 300).unwrap();
        db.execute("UPDATE medical_alerts SET sync_state = 'synced'", []).unwrap();
        prune(&db, &entry).unwrap();
        assert_eq!(versions(&db), 0, "a removal the server has: the alert is gone");
    }
}

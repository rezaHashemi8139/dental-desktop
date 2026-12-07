//! Patients' appointments with this clinic: when they come and, optionally, which
//! doctor sees them (Appointment in dental-server/proto/dental/v1/patient.proto).
//!
//! An appointment belongs to the clinic that booked it: sync.rs sends it to the
//! server and the clinic's other installations get it from there; no other clinic
//! does. Every change is saved here first and marked for syncing, so booking works
//! offline too. Cancelling one keeps it as a tombstone until the deletion syncs.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::message::Message;
use crate::secure;

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err(not_found))
}

const MINUTE_MS: i64 = 60_000;

/// `sync_state` after a local change: a record the server never stored stays new.
const CHANGED_STATE: &str = "CASE sync_state WHEN 'new' THEN 'new' ELSE 'changed' END";

/// An appointment as typed in a form.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppointmentInput {
    /// The patient (hex).
    pub patient_id: String,
    /// Server user id (hex) of the doctor who sees the patient, if given.
    #[serde(default)]
    pub doctor_id: Option<String>,
    /// Unix milliseconds.
    pub scheduled_at: i64,
}

/// An appointment as stored, sent to the frontend. Cancelled ones are not listed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Appointment {
    pub id: String,
    pub patient_id: String,
    /// "First Last"; empty while the patient has not reached this computer.
    pub patient_name: String,
    pub doctor_id: Option<String>,
    /// Unix milliseconds.
    pub scheduled_at: i64,
    /// Server user id (hex) of who booked it; None if unknown.
    pub recorded_by: Option<String>,
    pub sync_state: String,
}

const COLUMNS: &str = "a.id, a.patient_id, coalesce(p.first_name || ' ' || p.last_name, ''), a.doctor_id, \
     a.scheduled_at, a.recorded_by, a.sync_state";
const FROM: &str = "appointments a LEFT JOIN patients p ON p.id = a.patient_id";

fn from_row(row: &Row) -> rusqlite::Result<Appointment> {
    Ok(Appointment {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        patient_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
        patient_name: row.get(2)?,
        doctor_id: row.get::<_, Option<Vec<u8>>>(3)?.map(hex::encode),
        scheduled_at: row.get(4)?,
        recorded_by: row.get::<_, Option<Vec<u8>>>(5)?.map(hex::encode),
        sync_state: row.get(6)?,
    })
}

fn get(db: &Connection, id: &[u8]) -> Result<Option<Appointment>, Message> {
    db.query_row(&format!("SELECT {COLUMNS} FROM {FROM} WHERE a.id = ?1 AND a.deleted_at IS NULL"), [id], from_row)
        .optional()
        .map_err(internal)
}

/// Refuses a time before the current minute (times are picked to the minute).
fn check_not_past(scheduled_at: i64, now: i64) -> Result<(), Message> {
    if scheduled_at < now - now.rem_euclid(MINUTE_MS) {
        return Err(err("appointments.errors.inPast"));
    }
    Ok(())
}

fn scheduled_at(db: &Connection, id: &[u8]) -> Result<Option<i64>, Message> {
    db.query_row("SELECT scheduled_at FROM appointments WHERE id = ?1 AND deleted_at IS NULL", [id], |row| row.get(0))
        .optional()
        .map_err(internal)
}

/// Books an appointment (new without `id`, booked by the user `recorded_by`, hex)
/// or changes one, and marks it for syncing. A change keeps who booked it.
/// A new appointment, or a changed time, cannot be in the past; a past appointment
/// keeping its time can still be changed otherwise.
pub fn save(
    db: &Connection,
    id: Option<&str>,
    input: &AppointmentInput,
    recorded_by: &str,
    now: i64,
) -> Result<Appointment, Message> {
    let patient = parse_id(&input.patient_id, "patients.errors.notFound")?;
    let known: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM patients WHERE id = ?1)", [patient], |row| row.get(0))
        .map_err(internal)?;
    if !known {
        return Err(err("patients.errors.notFound"));
    }
    let doctor = match input.doctor_id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(hex_id) => Some(parse_id(hex_id, "appointments.errors.invalidDoctor")?),
    };
    if input.scheduled_at <= 0 {
        return Err(err("appointments.errors.invalidTime"));
    }

    let target = match id {
        None => {
            check_not_past(input.scheduled_at, now)?;
            let id = *secure::random_bytes::<16>();
            let recorded_by = parse_id(recorded_by, "errors.unknown")?;
            db.execute(
                "INSERT INTO appointments (id, patient_id, doctor_id, scheduled_at, recorded_by, created_at, updated_at,
                    sync_state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, 'new')",
                params![id, patient, doctor, input.scheduled_at, recorded_by, now],
            )
            .map_err(internal)?;
            id
        }
        Some(hex_id) => {
            let id = parse_id(hex_id, "appointments.errors.notFound")?;
            let current = scheduled_at(db, &id)?.ok_or_else(|| err("appointments.errors.notFound"))?;
            if input.scheduled_at != current {
                check_not_past(input.scheduled_at, now)?;
            }
            // Always later than the previous change, so it wins when syncing.
            let changed = db
                .execute(
                    &format!(
                        "UPDATE appointments SET patient_id = ?2, doctor_id = ?3, scheduled_at = ?4,
                            updated_at = max(?5, updated_at + 1), sync_state = {CHANGED_STATE}
                         WHERE id = ?1 AND deleted_at IS NULL"
                    ),
                    params![id, patient, doctor, input.scheduled_at, now],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(err("appointments.errors.notFound"));
            }
            id
        }
    };
    get(db, &target)?.ok_or_else(|| internal("saved appointment not found"))
}

/// Cancels an appointment. It stays as a tombstone, so the cancellation reaches the
/// server and the clinic's other installations.
pub fn delete(db: &Connection, id: &str, now: i64) -> Result<(), Message> {
    let id = parse_id(id, "appointments.errors.notFound")?;
    let changed = db
        .execute(
            &format!(
                "UPDATE appointments SET deleted_at = ?2, updated_at = max(?2, updated_at + 1), sync_state = {CHANGED_STATE}
                 WHERE id = ?1 AND deleted_at IS NULL"
            ),
            params![id, now],
        )
        .map_err(internal)?;
    if changed == 0 {
        return Err(err("appointments.errors.notFound"));
    }
    Ok(())
}

/// The clinic's appointments in [from, to) (unix milliseconds), of one patient
/// (hex) or of all, earliest first.
pub fn list(db: &Connection, from: i64, to: i64, patient_id: Option<&str>) -> Result<Vec<Appointment>, Message> {
    let patient = patient_id.map(|id| parse_id(id, "patients.errors.notFound")).transpose()?;
    let mut statement = db
        .prepare(&format!(
            "SELECT {COLUMNS} FROM {FROM}
             WHERE a.deleted_at IS NULL AND a.scheduled_at >= ?1 AND a.scheduled_at < ?2
                AND (?3 IS NULL OR a.patient_id = ?3)
             ORDER BY a.scheduled_at, a.id"
        ))
        .map_err(internal)?;
    let rows = statement.query_map(params![from, to, patient], from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;
    use crate::patients::{self, PatientInput};

    const BOOKER: &str = "07070707070707070707070707070707";
    const DOCTOR: &str = "01010101010101010101010101010101";

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-appointments-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[13u8; 32]).unwrap()
    }

    fn patient(db: &Connection) -> String {
        let input = PatientInput {
            identity: "0012345679".into(),
            first_name: "Sara".into(),
            last_name: "Ahmadi".into(),
            birth_date: String::new(),
            gender: String::new(),
            blood_type: String::new(),
            phone: String::new(),
            landline: String::new(),
            father_name: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        };
        patients::save_patient(db, None, &input, 1000).unwrap().id
    }

    fn input(patient_id: &str, doctor: Option<&str>, at: i64) -> AppointmentInput {
        AppointmentInput { patient_id: patient_id.into(), doctor_id: doctor.map(Into::into), scheduled_at: at }
    }

    #[test]
    fn book_change_and_cancel() {
        let db = database("book");
        let patient = patient(&db);
        let later = save(&db, None, &input(&patient, None, 5000), BOOKER, 100).unwrap();
        let first = save(&db, None, &input(&patient, Some(DOCTOR), 3000), BOOKER, 100).unwrap();
        assert_eq!(
            (first.patient_name.as_str(), first.doctor_id.as_deref(), first.recorded_by.as_deref(), first.sync_state.as_str()),
            ("Sara Ahmadi", Some(DOCTOR), Some(BOOKER), "new")
        );

        let all = list(&db, 0, 10_000, None).unwrap();
        assert_eq!(all.iter().map(|a| a.scheduled_at).collect::<Vec<_>>(), [3000, 5000]);
        assert_eq!(list(&db, 4000, 10_000, Some(&patient)).unwrap(), std::slice::from_ref(&later));

        // A change keeps who booked it; the doctor can be taken off.
        let moved = save(&db, Some(&first.id), &input(&patient, None, 7000), "0".repeat(32).as_str(), 200).unwrap();
        assert_eq!((moved.scheduled_at, moved.doctor_id.as_deref(), moved.recorded_by.as_deref()), (7000, None, Some(BOOKER)));

        delete(&db, &later.id, 300).unwrap();
        assert_eq!(list(&db, 0, 10_000, None).unwrap(), [moved]);
        assert_eq!(delete(&db, &later.id, 400).unwrap_err().key, "appointments.errors.notFound");
        let tombstone: (Option<i64>, String) = db
            .query_row("SELECT deleted_at, sync_state FROM appointments WHERE id = ?1", [hex::decode(&later.id).unwrap()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(tombstone, (Some(300), "new".to_owned()));
    }

    #[test]
    fn keeps_appointments_out_of_the_past() {
        let db = database("past");
        let patient = patient(&db);
        let now = 10 * MINUTE_MS + 30_000;
        let booked = save(&db, None, &input(&patient, None, 20 * MINUTE_MS), BOOKER, 0).unwrap();

        // Earlier in the current minute is fine; an earlier minute is not.
        save(&db, None, &input(&patient, None, 10 * MINUTE_MS), BOOKER, now).unwrap();
        let in_past = save(&db, None, &input(&patient, None, 10 * MINUTE_MS - 1), BOOKER, now);
        assert_eq!(in_past.unwrap_err().key, "appointments.errors.inPast");

        // Once past, it cannot be moved to another past time, but its doctor can change.
        let later = 30 * MINUTE_MS;
        let moved = save(&db, Some(&booked.id), &input(&patient, None, 5 * MINUTE_MS), BOOKER, later);
        assert_eq!(moved.unwrap_err().key, "appointments.errors.inPast");
        let changed = save(&db, Some(&booked.id), &input(&patient, Some(DOCTOR), 20 * MINUTE_MS), BOOKER, later).unwrap();
        assert_eq!(changed.doctor_id.as_deref(), Some(DOCTOR));
    }

    #[test]
    fn checks_input() {
        let db = database("checks");
        let patient = patient(&db);
        let key = |input: AppointmentInput| save(&db, None, &input, BOOKER, 100).unwrap_err().key;
        assert_eq!(key(input(&"ab".repeat(16), None, 1000)), "patients.errors.notFound");
        assert_eq!(key(input(&patient, Some("nonsense"), 1000)), "appointments.errors.invalidDoctor");
        assert_eq!(key(input(&patient, None, 0)), "appointments.errors.invalidTime");
        assert_eq!(
            save(&db, Some(&"cd".repeat(16)), &input(&patient, None, 1000), BOOKER, 100).unwrap_err().key,
            "appointments.errors.notFound"
        );
    }
}

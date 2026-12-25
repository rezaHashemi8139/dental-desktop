//! Patients' appointments with this clinic: when they come and, optionally, which
//! doctor sees them (Appointment in dental-server/proto/dental/v1/patient.proto).
//!
//! An appointment belongs to the clinic that booked it: sync.rs sends it to the
//! server and the clinic's other installations get it from there; no other clinic
//! does. Every change is saved here first and marked for syncing, so booking works
//! offline too. Cancelling one keeps it as a tombstone until the deletion syncs.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::{roles, secure};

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

/// Booked; not marked done (for a past appointment: nobody marked it).
pub const STATUS_SCHEDULED: &str = "scheduled";
/// The patient's visit for it was closed (closeout.rs).
pub const STATUS_DONE: &str = "done";
/// Every value of `appointments.status`; the column has no CHECK, so only these are written.
#[allow(dead_code)] // Read by the sync mapping test.
pub const STATUSES: &[&str] = &[STATUS_SCHEDULED, STATUS_DONE];

/// SQL: whether the appointment's time falls on or before the local calendar day of the time `now` (a parameter).
fn not_after_today(now: &str) -> String {
    format!("date(scheduled_at / 1000, 'unixepoch', 'localtime') <= date({now} / 1000, 'unixepoch', 'localtime')")
}

/// The visit's appointment is scheduled after today (local date), so it cannot be marked done yet.
pub const AFTER_TODAY_ERROR: &str = "closeout.errors.appointmentAfterToday";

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
    /// One of STATUSES.
    pub status: String,
}

const COLUMNS: &str = "a.id, a.patient_id, coalesce(p.first_name || ' ' || p.last_name, ''), a.doctor_id, \
     a.scheduled_at, a.recorded_by, a.sync_state, a.status";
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
        status: row.get(7)?,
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

/// What the `save_appointment` command does for the user of `info`: books an appointment (no `id`,
/// needs appointments.create) or changes one (appointments.edit), and with `set_not_done` sets a
/// done one back to not done (`save_set_back`); a new appointment cannot take it. A refusal names
/// the missing permission.
pub fn save_as(
    info: &SessionInfo,
    db: &Connection,
    id: Option<&str>,
    input: &AppointmentInput,
    set_not_done: bool,
    now: i64,
) -> Result<Appointment, Message> {
    let permission = if id.is_some() { roles::APPOINTMENTS_EDIT } else { roles::APPOINTMENTS_CREATE };
    roles::require(info, permission).map_err(|message| message.with("permission", permission))?;
    match (id, set_not_done) {
        (None, true) => Err(err("appointments.errors.notFound")),
        (Some(id), true) => save_set_back(db, id, input, &info.user_id, now),
        (id, false) => save(db, id, input, &info.user_id, now),
    }
}

/// Changes appointment `id` as `save` does and sets it back from done to scheduled (a wrong
/// "done"), in one transaction: both are written or neither.
pub fn save_set_back(
    db: &Connection,
    id: &str,
    input: &AppointmentInput,
    recorded_by: &str,
    now: i64,
) -> Result<Appointment, Message> {
    let target = parse_id(id, "appointments.errors.notFound")?;
    let tx = db.unchecked_transaction().map_err(internal)?;
    save(&tx, Some(id), input, recorded_by, now)?;
    mark_scheduled(&tx, &target, now)?;
    let saved = get(&tx, &target)?.ok_or_else(|| internal("saved appointment not found"))?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// Checks that appointment `id` can be marked done for `patient` at `now`: it exists, is not
/// cancelled and is the patient's (else "not found", revealing nothing about another patient's),
/// and it is scheduled no later than today, local date. Returns whether it is already done.
pub(crate) fn check_visit(db: &Connection, id: &[u8], patient: &[u8], now: i64) -> Result<bool, Message> {
    let found: Option<(Vec<u8>, String, Option<i64>, bool)> = db
        .query_row(
            &format!("SELECT patient_id, status, deleted_at, {} FROM appointments WHERE id = ?1", not_after_today("?2")),
            params![id, now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((owner, status, deleted_at, not_after_today)) = found else {
        return Err(err("appointments.errors.notFound"));
    };
    if owner != patient || deleted_at.is_some() {
        return Err(err("appointments.errors.notFound"));
    }
    if !not_after_today {
        return Err(err(AFTER_TODAY_ERROR));
    }
    Ok(status == STATUS_DONE)
}

/// Marks the patient's appointment `id` done, if it is not cancelled, not after today and not
/// done yet, and marks it for syncing. Returns whether it changed. No transaction of its own.
pub(crate) fn mark_done(db: &Connection, id: &[u8], patient: &[u8], now: i64) -> Result<bool, Message> {
    let changed = db
        .execute(
            &format!(
                "UPDATE appointments SET status = '{STATUS_DONE}', updated_at = max(?3, updated_at + 1),
                    sync_state = {CHANGED_STATE}
                 WHERE id = ?1 AND patient_id = ?2 AND deleted_at IS NULL AND status <> '{STATUS_DONE}'
                    AND {}",
                not_after_today("?3")
            ),
            params![id, patient, now],
        )
        .map_err(internal)?;
    Ok(changed > 0)
}

/// Sets a done appointment back to scheduled and marks it for syncing; the only change of status
/// it makes. A cancelled or unknown one is "not found"; one already scheduled is left as it is
/// (not touched, nothing to sync). Returns whether it changed. No transaction of its own.
pub(crate) fn mark_scheduled(db: &Connection, id: &[u8], now: i64) -> Result<bool, Message> {
    let changed = db
        .execute(
            &format!(
                "UPDATE appointments SET status = '{STATUS_SCHEDULED}', updated_at = max(?2, updated_at + 1),
                    sync_state = {CHANGED_STATE}
                 WHERE id = ?1 AND deleted_at IS NULL AND status = '{STATUS_DONE}'"
            ),
            params![id, now],
        )
        .map_err(internal)?;
    if changed == 0 && scheduled_at(db, id)?.is_none() {
        return Err(err("appointments.errors.notFound"));
    }
    Ok(changed > 0)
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
            supplementary_insurance: String::new(),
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

    const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
    /// A fixed "now"; the tests move whole days away from it, so the time zone does not matter.
    const NOW: i64 = 1_766_000_000_000;

    fn row(db: &Connection, id: &str) -> (String, i64, String) {
        db.query_row(
            "SELECT status, updated_at, sync_state FROM appointments WHERE id = ?1",
            [hex::decode(id).unwrap()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    }

    fn other_patient(db: &Connection) -> String {
        let input = PatientInput {
            identity: "0076229645".into(),
            first_name: "Ali".into(),
            last_name: "Karimi".into(),
            birth_date: String::new(),
            gender: String::new(),
            blood_type: String::new(),
            phone: String::new(),
            landline: String::new(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        };
        patients::save_patient(db, None, &input, 1000).unwrap().id
    }

    #[test]
    fn new_appointments_are_scheduled_and_a_change_keeps_done() {
        let db = database("status");
        let patient = patient(&db);
        let booked = save(&db, None, &input(&patient, None, NOW), BOOKER, NOW - DAY_MS).unwrap();
        assert_eq!(booked.status, STATUS_SCHEDULED);
        let id = hex::decode(&booked.id).unwrap();
        let owner = hex::decode(&patient).unwrap();

        assert!(!check_visit(&db, &id, &owner, NOW).unwrap());
        assert!(mark_done(&db, &id, &owner, NOW).unwrap());
        assert!(check_visit(&db, &id, &owner, NOW).unwrap());
        let (status, updated_at, sync_state) = row(&db, &booked.id);
        assert_eq!((status.as_str(), sync_state.as_str()), (STATUS_DONE, "new"));
        assert!(updated_at >= NOW);
        // Already done: nothing changes.
        assert!(!mark_done(&db, &id, &owner, NOW + 1).unwrap());
        assert_eq!(row(&db, &booked.id).1, updated_at);

        // Moving it, or changing its doctor, keeps it done.
        let moved = save(&db, Some(&booked.id), &input(&patient, Some(DOCTOR), NOW + MINUTE_MS), BOOKER, NOW).unwrap();
        assert_eq!(moved.status, STATUS_DONE);
    }

    #[test]
    fn only_todays_appointment_of_the_patient_can_be_marked_done() {
        let db = database("visit");
        let patient = patient(&db);
        let owner = hex::decode(&patient).unwrap();
        let stranger = hex::decode(other_patient(&db)).unwrap();
        let tomorrow = save(&db, None, &input(&patient, None, NOW + 2 * DAY_MS), BOOKER, NOW).unwrap();
        let yesterday = save(&db, None, &input(&patient, None, NOW - 2 * DAY_MS), BOOKER, NOW - 3 * DAY_MS).unwrap();
        let cancelled = save(&db, None, &input(&patient, None, NOW), BOOKER, NOW).unwrap();
        delete(&db, &cancelled.id, NOW).unwrap();
        let id = |a: &Appointment| hex::decode(&a.id).unwrap();

        assert_eq!(check_visit(&db, &id(&tomorrow), &owner, NOW).unwrap_err().key, AFTER_TODAY_ERROR);
        assert!(!mark_done(&db, &id(&tomorrow), &owner, NOW).unwrap());
        assert_eq!(check_visit(&db, &id(&yesterday), &stranger, NOW).unwrap_err().key, "appointments.errors.notFound");
        assert!(!mark_done(&db, &id(&yesterday), &stranger, NOW).unwrap());
        assert_eq!(check_visit(&db, &id(&cancelled), &owner, NOW).unwrap_err().key, "appointments.errors.notFound");
        assert_eq!(check_visit(&db, &[3; 16], &owner, NOW).unwrap_err().key, "appointments.errors.notFound");
        // A late entry: yesterday's appointment can still be marked.
        assert!(mark_done(&db, &id(&yesterday), &owner, NOW).unwrap());
    }

    #[test]
    fn a_done_appointment_is_set_back_only_from_done() {
        let db = database("set-back");
        let patient = patient(&db);
        let owner = hex::decode(&patient).unwrap();
        let past = NOW - 2 * DAY_MS;
        let booked = save(&db, None, &input(&patient, None, past), BOOKER, past - DAY_MS).unwrap();
        let id = hex::decode(&booked.id).unwrap();

        // Scheduled: left as it is, no change to sync.
        db.execute("UPDATE appointments SET sync_state = 'synced'", []).unwrap();
        let before = row(&db, &booked.id);
        assert!(!mark_scheduled(&db, &id, NOW).unwrap());
        assert_eq!(row(&db, &booked.id), before);

        // Done, in the past: set back without the "in the past" error, with its other values unchanged.
        mark_done(&db, &id, &owner, NOW).unwrap();
        db.execute("UPDATE appointments SET sync_state = 'synced'", []).unwrap();
        let undone = save_set_back(&db, &booked.id, &input(&patient, None, past), BOOKER, NOW + 1).unwrap();
        assert_eq!((undone.status.as_str(), undone.scheduled_at, undone.sync_state.as_str()), (STATUS_SCHEDULED, past, "changed"));

        // A failing change in the same save leaves it done.
        mark_done(&db, &id, &owner, NOW + 2).unwrap();
        let in_past = save_set_back(&db, &booked.id, &input(&patient, None, past - MINUTE_MS), BOOKER, NOW + 3);
        assert_eq!(in_past.unwrap_err().key, "appointments.errors.inPast");
        assert_eq!(row(&db, &booked.id).0, STATUS_DONE);

        // Cancelled or unknown: not found.
        delete(&db, &booked.id, NOW + 4).unwrap();
        assert_eq!(mark_scheduled(&db, &id, NOW + 5).unwrap_err().key, "appointments.errors.notFound");
        assert_eq!(
            save_set_back(&db, &booked.id, &input(&patient, None, past), BOOKER, NOW + 5).unwrap_err().key,
            "appointments.errors.notFound"
        );
    }

    fn session_with(permissions: &[&str]) -> SessionInfo {
        SessionInfo {
            user_id: BOOKER.into(),
            username: "secretary".into(),
            full_name: String::new(),
            role: "custom".into(),
            permissions: permissions.iter().map(|p| p.to_string()).collect(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    #[test]
    fn setting_back_needs_appointments_edit() {
        let db = database("set-back-permission");
        let patient = patient(&db);
        let owner = hex::decode(&patient).unwrap();
        let booked = save(&db, None, &input(&patient, None, NOW - DAY_MS), BOOKER, NOW - 2 * DAY_MS).unwrap();
        mark_done(&db, &hex::decode(&booked.id).unwrap(), &owner, NOW).unwrap();
        let same = input(&patient, None, NOW - DAY_MS);

        // Without appointments.edit: refused, naming it, and the appointment stays done.
        let receptionist = session_with(&[roles::APPOINTMENTS_VIEW, roles::APPOINTMENTS_CREATE]);
        let refused = save_as(&receptionist, &db, Some(&booked.id), &same, true, NOW + 1).unwrap_err();
        assert_eq!(
            (refused.key.as_str(), refused.params.get("permission").and_then(|v| v.as_str())),
            ("roles.errors.denied", Some(roles::APPOINTMENTS_EDIT))
        );
        assert_eq!(row(&db, &booked.id).0, STATUS_DONE);

        // A new appointment cannot be "set back", whatever the permissions.
        let editor = session_with(&[roles::APPOINTMENTS_VIEW, roles::APPOINTMENTS_CREATE, roles::APPOINTMENTS_EDIT]);
        let new = save_as(&editor, &db, None, &input(&patient, None, NOW + DAY_MS), true, NOW + 1).unwrap_err();
        assert_eq!(new.key, "appointments.errors.notFound");

        // With it: set back.
        let undone = save_as(&editor, &db, Some(&booked.id), &same, true, NOW + 2).unwrap();
        assert_eq!(undone.status, STATUS_SCHEDULED);
    }

    #[test]
    fn a_status_sent_with_an_appointment_is_ignored() {
        let db = database("no-status-input");
        let patient = patient(&db);
        let input: AppointmentInput = serde_json::from_value(serde_json::json!({
            "patientId": patient, "scheduledAt": NOW, "status": STATUS_DONE
        }))
        .unwrap();
        assert_eq!(save(&db, None, &input, BOOKER, NOW).unwrap().status, STATUS_SCHEDULED);
    }
}

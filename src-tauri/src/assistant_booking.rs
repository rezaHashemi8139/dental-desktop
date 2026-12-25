//! The database side of the assistant's appointment tools: the clash check at one minute
//! (per doctor and per patient, D-079), the same-day and closed-day warnings, doctors, and
//! the writes with their log rows in one transaction (db-design "The write transaction").
//!
//! The regular appointment dialog does none of this (AC-82): it stays as it is.

use rusqlite::{params, Connection, OptionalExtension};

use crate::appointments::{self, AppointmentInput};
use crate::assistant_history::{self as history, ActionRow};
use crate::message::Message;

const MINUTE_MS: i64 = 60_000;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn id16(bytes: Vec<u8>) -> rusqlite::Result<[u8; 16]> {
    bytes.try_into().map_err(|_| rusqlite::Error::InvalidQuery)
}

/// An appointment as the assistant reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored {
    pub id: [u8; 16],
    pub patient: [u8; 16],
    pub doctor: Option<[u8; 16]>,
    pub scheduled_at: i64,
    pub updated_at: i64,
}

fn stored_from_row(row: &rusqlite::Row) -> rusqlite::Result<Stored> {
    Ok(Stored {
        id: id16(row.get(0)?)?,
        patient: id16(row.get(1)?)?,
        doctor: row.get::<_, Option<Vec<u8>>>(2)?.map(id16).transpose()?,
        scheduled_at: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

const STORED_COLUMNS: &str = "id, patient_id, doctor_id, scheduled_at, updated_at";

/// A current (not cancelled) appointment.
pub fn find(db: &Connection, id: &[u8; 16]) -> Result<Option<Stored>, Message> {
    db.query_row(&format!("SELECT {STORED_COLUMNS} FROM appointments WHERE id = ?1 AND deleted_at IS NULL"), [id], stored_from_row)
        .optional()
        .map_err(internal)
}

/// Whether the current appointment was marked done (visit close-out): the assistant neither moves nor cancels it (FR-27).
pub fn is_done(db: &Connection, id: &[u8; 16]) -> Result<bool, Message> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM appointments WHERE id = ?1 AND deleted_at IS NULL AND status = ?2)",
        params![id, appointments::STATUS_DONE],
        |row| row.get(0),
    )
    .map_err(internal)
}

/// Current appointments in [from, to), of one patient and/or one doctor, earliest first.
pub fn in_range(
    db: &Connection,
    from: i64,
    to: i64,
    patient: Option<&[u8; 16]>,
    doctor: Option<&[u8; 16]>,
    limit: i64,
) -> Result<Vec<Stored>, Message> {
    let mut statement = db
        .prepare(&format!(
            "SELECT {STORED_COLUMNS} FROM appointments
             WHERE deleted_at IS NULL AND scheduled_at >= ?1 AND scheduled_at < ?2
                AND (?3 IS NULL OR patient_id = ?3) AND (?4 IS NULL OR doctor_id = ?4)
             ORDER BY scheduled_at, id LIMIT ?5"
        ))
        .map_err(internal)?;
    let rows = statement.query_map(params![from, to, patient, doctor, limit], stored_from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// What the checks before a booking or a move found (FR-24, FR-26.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Checks {
    /// Another appointment of the same doctor at that minute.
    pub doctor_clash: Option<Stored>,
    /// Another appointment of the same patient at that minute, any doctor.
    pub patient_clash: Option<Stored>,
    /// The patient has another appointment that day.
    pub same_day: bool,
    /// The day is a Friday (holidays are not known offline; FR-36 claims nothing about them).
    pub closed_day: bool,
}

impl Checks {
    pub fn clash(&self) -> bool {
        self.doctor_clash.is_some() || self.patient_clash.is_some()
    }
}

/// The checks for `patient` with `doctor` at `at`, leaving out `moving` (the appointment being
/// moved). `day` is that local day [start, end); `closed` whether it is a Friday or a known holiday (Q8, Q9).
pub fn check(
    db: &Connection,
    patient: &[u8; 16],
    doctor: Option<&[u8; 16]>,
    at: i64,
    moving: Option<&[u8; 16]>,
    day: (i64, i64),
    closed: bool,
) -> Result<Checks, Message> {
    let minute = at - at.rem_euclid(MINUTE_MS);
    let clash = |column: &str, value: &[u8; 16]| -> Result<Option<Stored>, Message> {
        db.query_row(
            &format!(
                "SELECT {STORED_COLUMNS} FROM appointments
                 WHERE deleted_at IS NULL AND {column} = ?1 AND scheduled_at >= ?2 AND scheduled_at < ?3
                    AND (?4 IS NULL OR id <> ?4)
                 ORDER BY scheduled_at, id LIMIT 1"
            ),
            params![value, minute, minute + MINUTE_MS, moving],
            stored_from_row,
        )
        .optional()
        .map_err(internal)
    };
    let same_day: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM appointments
                WHERE deleted_at IS NULL AND patient_id = ?1 AND scheduled_at >= ?2 AND scheduled_at < ?3
                    AND (?4 IS NULL OR id <> ?4))",
            params![patient, day.0, day.1, moving],
            |row| row.get(0),
        )
        .map_err(internal)?;
    Ok(Checks {
        doctor_clash: doctor.map(|doctor| clash("doctor_id", doctor)).transpose()?.flatten(),
        patient_clash: clash("patient_id", patient)?,
        same_day,
        closed_day: closed,
    })
}

/// The clinic's doctors on this computer: (id, name), by name.
pub fn doctors(db: &Connection) -> Result<Vec<([u8; 16], String)>, Message> {
    let mut statement = db
        .prepare("SELECT id, CASE WHEN full_name <> '' THEN full_name ELSE username END FROM users WHERE is_doctor = 1 ORDER BY full_name, username, id")
        .map_err(internal)?;
    let rows = statement.query_map([], |row| Ok((id16(row.get(0)?)?, row.get(1)?))).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// What a write did, for its log row and card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flags {
    pub confirmed: bool,
    pub clash_warning: bool,
    pub check_not_run: bool,
    /// Where the turn came from: one of `history::ORIGINS`.
    pub origin: &'static str,
    /// The log row's time (`Env::log_time`).
    pub logged_at: i64,
}

/// The write itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    Create { patient: [u8; 16], doctor: Option<[u8; 16]>, at: i64 },
    Move { appointment: Stored, doctor: Option<[u8; 16]>, at: i64 },
    Cancel { appointment: Stored },
    Undo { appointment: Stored },
}

impl Write {
    fn tool(&self) -> &'static str {
        match self {
            Write::Create { .. } => "create_appointment",
            Write::Move { .. } => "update_appointment",
            Write::Cancel { .. } => "cancel_appointment",
            Write::Undo { .. } => history::UNDO,
        }
    }
}

/// Runs `write` with its log row (and nothing else) in one transaction (db-design steps 3.5-3.6),
/// after `before` (the permission re-read and the checks, inside the same transaction) agreed.
/// The call's earlier row, if any, wins: nothing is written twice (Q6).
pub fn run<T>(
    db: &Connection,
    user_id: &str,
    turn: Option<([u8; 16], &str)>,
    write: Write,
    flags: Flags,
    now: i64,
    before: impl FnOnce(&Connection) -> Result<Result<(), T>, Message>,
) -> Result<Result<Done, T>, Message> {
    let tx = db.unchecked_transaction().map_err(internal)?;
    if let Some((turn_id, call_id)) = turn {
        if let Some(recorded) = history::recorded(&tx, &turn_id, call_id)? {
            return Ok(Ok(Done { appointment: recorded.appointment, already: true, succeeded: recorded.outcome == "succeeded" }));
        }
    }
    if let Err(refused) = before(&tx)? {
        return Ok(Err(refused));
    }
    let (appointment, patient, scheduled_at) = match write {
        Write::Create { patient, doctor, at } => {
            let input = AppointmentInput { patient_id: hex::encode(patient), doctor_id: doctor.map(hex::encode), scheduled_at: at };
            let saved = appointments::save(&tx, None, &input, user_id, now)?;
            (hex::decode(&saved.id).ok().and_then(|b| b.try_into().ok()), patient, at)
        }
        Write::Move { appointment, doctor, at } => {
            // The patient comes from the stored row, never from the model (FR-27).
            let input = AppointmentInput {
                patient_id: hex::encode(appointment.patient),
                doctor_id: doctor.map(hex::encode),
                scheduled_at: at,
            };
            appointments::save(&tx, Some(&hex::encode(appointment.id)), &input, user_id, now)?;
            (Some(appointment.id), appointment.patient, at)
        }
        Write::Cancel { appointment } | Write::Undo { appointment } => {
            appointments::delete(&tx, &hex::encode(appointment.id), now)?;
            (Some(appointment.id), appointment.patient, appointment.scheduled_at)
        }
    };
    history::record_action(
        &tx,
        &ActionRow {
            turn,
            user_id,
            tool: write.tool(),
            outcome: "succeeded",
            confirmed: flags.confirmed,
            patient_id: Some(patient),
            appointment_id: appointment,
            scheduled_at: Some(scheduled_at),
            payment: None,
            clash_warning: flags.clash_warning,
            check_not_run: flags.check_not_run,
            missing_permission: "",
            origin: flags.origin,
        },
        flags.logged_at,
    )?;
    tx.commit().map_err(internal)?;
    Ok(Ok(Done { appointment, already: false, succeeded: true }))
}

/// A write that ran, or had run before for the same call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Done {
    pub appointment: Option<[u8; 16]>,
    /// The call had already run: nothing was written this time.
    pub already: bool,
    pub succeeded: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;
    use crate::patients::{self, PatientInput};

    const BOOKER: &str = "07070707070707070707070707070707";
    const DAY: (i64, i64) = (0, 86_400_000);

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-assistant-booking-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[17u8; 32]).unwrap()
    }

    fn patient(db: &Connection, identity: &str) -> [u8; 16] {
        let input = PatientInput {
            identity: identity.into(),
            first_name: "سارا".into(),
            last_name: "نمونه".into(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            birth_date: String::new(),
            gender: String::new(),
            blood_type: String::new(),
            phone: String::new(),
            landline: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        };
        hex::decode(patients::save_patient(db, None, &input, 1).unwrap().id).unwrap().try_into().unwrap()
    }

    fn book(db: &Connection, patient: [u8; 16], doctor: Option<[u8; 16]>, at: i64) -> [u8; 16] {
        let input = AppointmentInput { patient_id: hex::encode(patient), doctor_id: doctor.map(hex::encode), scheduled_at: at };
        hex::decode(appointments::save(db, None, &input, BOOKER, 0).unwrap().id).unwrap().try_into().unwrap()
    }

    #[test]
    fn clashes_are_per_doctor_and_per_patient_at_the_minute() {
        let db = database("clash");
        let (sara, other) = (patient(&db, "0012345679"), patient(&db, "1234567891"));
        let (dr_a, dr_b) = ([0xa; 16], [0xb; 16]);
        let ten = 10 * 3_600_000;
        let booked = book(&db, other, Some(dr_a), ten + 30_000);

        // Same doctor, same minute (a row 30 s inside the minute counts).
        let found = check(&db, &sara, Some(&dr_a), ten, None, DAY, false).unwrap();
        assert_eq!(found.doctor_clash.map(|s| s.id), Some(booked));
        assert!(found.patient_clash.is_none() && !found.same_day);
        // Another doctor, or no doctor, at that minute: none (AC-78).
        assert!(!check(&db, &sara, Some(&dr_b), ten, None, DAY, false).unwrap().clash());
        assert!(!check(&db, &sara, None, ten, None, DAY, false).unwrap().clash());
        // The next minute: none.
        assert!(!check(&db, &sara, Some(&dr_a), ten + 60_000, None, DAY, false).unwrap().clash());

        // The same patient at that minute with any doctor (AC-79), and on the same day.
        let mine = book(&db, sara, Some(dr_b), ten);
        let found = check(&db, &sara, None, ten, None, DAY, false).unwrap();
        assert_eq!(found.patient_clash.map(|s| s.id), Some(mine));
        assert!(check(&db, &sara, None, ten + 3_600_000, None, DAY, true).unwrap().same_day);
        // The moved appointment never clashes with itself (AC-81).
        let moving = check(&db, &sara, Some(&dr_b), ten, Some(&mine), DAY, false).unwrap();
        assert!(!moving.clash() && !moving.same_day);
        // A cancelled one never counts.
        appointments::delete(&db, &hex::encode(booked), 5).unwrap();
        assert!(check(&db, &sara, Some(&dr_a), ten, Some(&mine), DAY, false).unwrap().doctor_clash.is_none());
    }

    #[test]
    fn a_write_and_its_log_row_go_together_once() {
        let db = database("write");
        let sara = patient(&db, "0012345679");
        let at = 3_600_000;
        let turn = Some(([9u8; 16], "call-1"));
        let flags = Flags { confirmed: false, clash_warning: false, check_not_run: true, origin: history::ORIGIN_DESKTOP, logged_at: 7 };
        let ok = |_: &Connection| -> Result<Result<(), ()>, Message> { Ok(Ok(())) };
        let first = run(&db, BOOKER, turn, Write::Create { patient: sara, doctor: None, at }, flags, 0, ok).unwrap().unwrap();
        assert!(!first.already && first.appointment.is_some());
        // The same call again writes nothing (AC-64, AC-86).
        let again = run(&db, BOOKER, turn, Write::Create { patient: sara, doctor: None, at }, flags, 0, ok).unwrap().unwrap();
        assert!(again.already);
        assert_eq!(again.appointment, first.appointment);
        assert_eq!(appointments::list(&db, 0, i64::MAX, None).unwrap().len(), 1);
        let rows: i64 = db.query_row("SELECT count(*) FROM ai_actions WHERE check_not_run = 1 AND recorded_at = 7", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);

        // A refusal inside the transaction writes nothing.
        let refused = run(&db, BOOKER, Some(([9; 16], "call-2")), Write::Create { patient: sara, doctor: None, at }, flags, 0, |_| Ok(Err("changed")));
        assert_eq!(refused.unwrap(), Err("changed"));
        // A failing write rolls back its log row too.
        let failed = run(&db, BOOKER, Some(([9; 16], "call-3")), Write::Create { patient: [1; 16], doctor: None, at }, flags, 0, ok);
        assert_eq!(failed.unwrap_err().key, "patients.errors.notFound");
        let rows: i64 = db.query_row("SELECT count(*) FROM ai_actions", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);

        // A move keeps the stored patient.
        let stored = find(&db, &first.appointment.unwrap()).unwrap().unwrap();
        run(&db, BOOKER, Some(([9; 16], "call-4")), Write::Move { appointment: stored, doctor: Some([0xa; 16]), at: at + 60_000 }, flags, 0, ok).unwrap().unwrap();
        let moved = find(&db, &stored.id).unwrap().unwrap();
        assert_eq!((moved.patient, moved.doctor, moved.scheduled_at), (sara, Some([0xa; 16]), at + 60_000));
    }
}

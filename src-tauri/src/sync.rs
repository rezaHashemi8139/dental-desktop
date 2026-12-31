//! Two-way sync of the clinic's records with the server (SyncService in
//! dental-server/proto/dental/v1/sync.proto).
//!
//! The local database is always the one the app works on, online or offline.
//! Every synced record carries a `sync_state` (localdb.rs): a change marks it
//! "new" or "changed", and here, whenever there is an online session:
//! 0. Users added offline (member_queue.rs) go to the server first.
//! 1. Push: changed records go to the server in batches; each one the server took
//!    becomes "synced" (unless it changed again meanwhile), each one it refused
//!    becomes "rejected" and waits for a fix.
//! 2. Pull: what changed on the server since the last pull (other installations of
//!    the clinic, other clinics treating the same patients) is applied, the latest
//!    change winning record by record; a newer local change not sent yet is kept.
//!
//! Only the tables in localdb::SYNCED_TABLES are ever read here, field by field:
//! financial data lives in local-only tables and never reaches the server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::api::{Api, ApiError};
use crate::auth::{self, Session};
use crate::localdb::{SYNC_CHANGED, SYNC_NEW, SYNC_REJECTED, SYNC_SYNCED};
use crate::message::Message;
use crate::{appointments, clock, medical_alerts, member_queue, members, patients, proto, suppliers, teeth};

/// The event the frontend listens to; its payload is a `SyncStatus`.
pub const EVENT: &str = "sync";
/// Records per push (the server takes up to 500).
const BATCH: usize = 200;
/// Pushes or pulls per run at most, so a run always ends; the next one goes on.
const MAX_ROUNDS: usize = 100;
/// The one pull scope so far: everything of the session's clinic.
const CLINIC_SCOPE: &str = "clinic";

// ---------------------------------------------------------------------------
// Conversions

fn timestamp(millis: i64) -> prost_types::Timestamp {
    prost_types::Timestamp { seconds: millis.div_euclid(1000), nanos: (millis.rem_euclid(1000) * 1_000_000) as i32 }
}

fn millis(timestamp: &Option<prost_types::Timestamp>) -> Option<i64> {
    timestamp.as_ref().map(|t| t.seconds * 1000 + i64::from(t.nanos) / 1_000_000)
}

fn gender_to_proto(gender: &str) -> proto::Gender {
    match gender {
        "male" => proto::Gender::Male,
        "female" => proto::Gender::Female,
        _ => proto::Gender::Unspecified,
    }
}

fn category_to_proto(category: &str) -> proto::MedicalAlertCategory {
    match category {
        "allergy" => proto::MedicalAlertCategory::Allergy,
        "medication" => proto::MedicalAlertCategory::Medication,
        "condition" => proto::MedicalAlertCategory::Condition,
        "note" => proto::MedicalAlertCategory::Note,
        _ => proto::MedicalAlertCategory::Unspecified,
    }
}

fn category_from_proto(value: i32) -> Option<&'static str> {
    match proto::MedicalAlertCategory::try_from(value) {
        Ok(proto::MedicalAlertCategory::Allergy) => Some("allergy"),
        Ok(proto::MedicalAlertCategory::Medication) => Some("medication"),
        Ok(proto::MedicalAlertCategory::Condition) => Some("condition"),
        Ok(proto::MedicalAlertCategory::Note) => Some("note"),
        _ => None,
    }
}

fn appointment_status_to_proto(status: &str) -> proto::AppointmentStatus {
    match status {
        appointments::STATUS_SCHEDULED => proto::AppointmentStatus::Scheduled,
        appointments::STATUS_DONE => proto::AppointmentStatus::Done,
        _ => proto::AppointmentStatus::Unspecified,
    }
}

/// None for UNSPECIFIED and for a value this version does not know: the local status is kept.
fn appointment_status_from_proto(value: i32) -> Option<&'static str> {
    match proto::AppointmentStatus::try_from(value) {
        Ok(proto::AppointmentStatus::Scheduled) => Some(appointments::STATUS_SCHEDULED),
        Ok(proto::AppointmentStatus::Done) => Some(appointments::STATUS_DONE),
        _ => None,
    }
}

fn severity_to_proto(severity: &str) -> proto::MedicalAlertSeverity {
    match severity {
        "info" => proto::MedicalAlertSeverity::Info,
        "warning" => proto::MedicalAlertSeverity::Warning,
        "critical" => proto::MedicalAlertSeverity::Critical,
        _ => proto::MedicalAlertSeverity::Unspecified,
    }
}

fn tooth_status_to_proto(status: &str) -> proto::ToothStatus {
    match status {
        teeth::STATUS_PRESENT => proto::ToothStatus::Present,
        teeth::STATUS_IMPLANT => proto::ToothStatus::Implant,
        teeth::STATUS_MISSING => proto::ToothStatus::Missing,
        teeth::STATUS_ABSENT => proto::ToothStatus::Absent,
        _ => proto::ToothStatus::Unspecified,
    }
}

fn tooth_status_from_proto(value: i32) -> Option<&'static str> {
    match proto::ToothStatus::try_from(value) {
        Ok(proto::ToothStatus::Present) => Some(teeth::STATUS_PRESENT),
        Ok(proto::ToothStatus::Implant) => Some(teeth::STATUS_IMPLANT),
        Ok(proto::ToothStatus::Missing) => Some(teeth::STATUS_MISSING),
        Ok(proto::ToothStatus::Absent) => Some(teeth::STATUS_ABSENT),
        _ => None,
    }
}

fn severity_from_proto(value: i32) -> Option<&'static str> {
    match proto::MedicalAlertSeverity::try_from(value) {
        Ok(proto::MedicalAlertSeverity::Info) => Some("info"),
        Ok(proto::MedicalAlertSeverity::Warning) => Some("warning"),
        Ok(proto::MedicalAlertSeverity::Critical) => Some("critical"),
        _ => None,
    }
}

fn gender_from_proto(value: i32) -> &'static str {
    match proto::Gender::try_from(value) {
        Ok(proto::Gender::Male) => "male",
        Ok(proto::Gender::Female) => "female",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// Push

/// A row that was sent, to recognize it when the answer comes.
struct Sent {
    table: &'static str,
    id: Vec<u8>,
    updated_at: i64,
}

/// One push: the request and what it contains.
pub struct Outbox {
    pub(crate) request: proto::PushRequest,
    sent: Vec<Sent>,
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.sent.is_empty()
    }
}

const WAITING: &str = "sync_state IN ('new', 'changed')";

fn patient_to_proto(row: &Row) -> rusqlite::Result<(proto::Patient, i64)> {
    let updated_at: i64 = row.get(9)?;
    let patient = proto::Patient {
        id: row.get(0)?,
        identity: Some(proto::PersonIdentity { number: row.get(1)? }),
        first_name: row.get(2)?,
        last_name: row.get(3)?,
        birth_date: row.get(4)?,
        gender: gender_to_proto(&row.get::<_, String>(5)?) as i32,
        phone: row.get(6)?,
        address: row.get(7)?,
        medical_notes: row.get(8)?,
        email: row.get(10)?,
        blood_type: patients::blood_type_to_proto(&row.get::<_, String>(11)?) as i32,
        landline: row.get(12)?,
        father_name: row.get(13)?,
        supplementary_insurance: row.get(14)?,
        updated_at: Some(timestamp(updated_at)),
    };
    Ok((patient, updated_at))
}

fn treatment_to_proto(row: &Row) -> rusqlite::Result<(proto::Treatment, i64)> {
    let updated_at: i64 = row.get(7)?;
    let treatment = proto::Treatment {
        id: row.get(0)?,
        patient_id: row.get(1)?,
        performed_by: row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
        performed_at: Some(timestamp(row.get(3)?)),
        tooth: row.get(4)?,
        procedure: row.get(5)?,
        notes: row.get(6)?,
        updated_at: Some(timestamp(updated_at)),
        deleted_at: row.get::<_, Option<i64>>(8)?.map(timestamp),
        // The server keeps the first one it receives; the installation is its own to set.
        recorded_by: row.get::<_, Option<Vec<u8>>>(9)?.unwrap_or_default(),
        treatment_type_id: row.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default(),
        ..Default::default()
    };
    Ok((treatment, updated_at))
}

fn appointment_to_proto(row: &Row) -> rusqlite::Result<(proto::Appointment, i64)> {
    let updated_at: i64 = row.get(4)?;
    let appointment = proto::Appointment {
        id: row.get(0)?,
        patient_id: row.get(1)?,
        doctor_id: row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
        scheduled_at: Some(timestamp(row.get(3)?)),
        updated_at: Some(timestamp(updated_at)),
        deleted_at: row.get::<_, Option<i64>>(5)?.map(timestamp),
        // The server keeps the first one it receives.
        recorded_by: row.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default(),
        status: appointment_status_to_proto(&row.get::<_, String>(7)?) as i32,
    };
    Ok((appointment, updated_at))
}

fn alert_to_proto(row: &Row) -> rusqlite::Result<(proto::MedicalAlert, i64)> {
    let recorded_at: i64 = row.get(9)?;
    let alert = proto::MedicalAlert {
        id: row.get(0)?,
        entry_id: row.get(1)?,
        replaces_id: row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
        patient_id: row.get(3)?,
        category: category_to_proto(&row.get::<_, String>(4)?) as i32,
        severity: severity_to_proto(&row.get::<_, String>(5)?) as i32,
        title: row.get(6)?,
        details: row.get(7)?,
        removed: row.get(8)?,
        recorded_at: Some(timestamp(recorded_at)),
        recorded_by: row.get(10)?,
    };
    // A version never changes: its updated_at is its recorded_at.
    Ok((alert, recorded_at))
}

fn tooth_to_proto(row: &Row) -> rusqlite::Result<(proto::PatientTooth, i64)> {
    let updated_at: i64 = row.get(12)?;
    let tooth = proto::PatientTooth {
        id: row.get(0)?,
        patient_id: row.get(1)?,
        number: row.get(2)?,
        status: tooth_status_to_proto(&row.get::<_, String>(3)?) as i32,
        caries: row.get(4)?,
        filled: row.get(5)?,
        root_canal: row.get(6)?,
        crown: row.get(7)?,
        mesial_tilt: row.get(8)?,
        buccal_tilt: row.get(9)?,
        depth: row.get(10)?,
        notes: row.get(11)?,
        updated_at: Some(timestamp(updated_at)),
    };
    Ok((tooth, updated_at))
}

fn supplier_to_proto(row: &Row) -> rusqlite::Result<(proto::Supplier, i64)> {
    let updated_at: i64 = row.get(7)?;
    let deleted_at: Option<i64> = row.get(8)?;
    let supplier = proto::Supplier {
        id: row.get(0)?,
        kind: suppliers::kind_to_proto(&row.get::<_, String>(1)?) as i32,
        name: row.get(2)?,
        mobile: row.get(3)?,
        landline: row.get(4)?,
        address: row.get(5)?,
        city_id: row.get(6)?,
        updated_at: Some(timestamp(updated_at)),
        deleted_at: deleted_at.map(timestamp),
    };
    Ok((supplier, updated_at))
}

/// The next records waiting to be sent, patients first: a treatment's, medical alert's, tooth's
/// or appointment's patient must be on the server before it, so they wait until every
/// patient has gone. Versions of an alert go in the order they were recorded.
pub fn outbox(db: &Connection) -> rusqlite::Result<Outbox> {
    let mut request = proto::PushRequest::default();
    let mut sent = Vec::new();

    let mut statement = db.prepare(&format!(
        "SELECT id, identity, first_name, last_name, birth_date, gender, phone, address, medical_notes, updated_at,
            email, blood_type, landline, father_name, supplementary_insurance
         FROM patients WHERE {WAITING} ORDER BY updated_at LIMIT ?1"
    ))?;
    for row in statement.query_map([BATCH as i64], patient_to_proto)? {
        let (patient, updated_at) = row?;
        sent.push(Sent { table: "patients", id: patient.id.clone(), updated_at });
        request.patients.push(patient);
    }

    if sent.len() < BATCH {
        let mut statement = db.prepare(&format!(
            "SELECT id, patient_id, performed_by, performed_at, tooth, procedure, notes, updated_at, deleted_at,
                recorded_by, treatment_type_id
             FROM treatments WHERE {WAITING} ORDER BY updated_at LIMIT ?1"
        ))?;
        for row in statement.query_map([(BATCH - sent.len()) as i64], treatment_to_proto)? {
            let (treatment, updated_at) = row?;
            sent.push(Sent { table: "treatments", id: treatment.id.clone(), updated_at });
            request.treatments.push(treatment);
        }
    }

    if sent.len() < BATCH {
        let mut statement = db.prepare(&format!(
            "SELECT id, entry_id, replaces_id, patient_id, category, severity, title, details, removed, recorded_at,
                recorded_by
             FROM medical_alerts WHERE {WAITING} ORDER BY recorded_at, id LIMIT ?1"
        ))?;
        for row in statement.query_map([(BATCH - sent.len()) as i64], alert_to_proto)? {
            let (alert, updated_at) = row?;
            sent.push(Sent { table: "medical_alerts", id: alert.id.clone(), updated_at });
            request.medical_alerts.push(alert);
        }
    }

    if sent.len() < BATCH {
        let mut statement = db.prepare(&format!(
            "SELECT id, patient_id, number, status, caries, filled, root_canal, crown, mesial_tilt, buccal_tilt, depth,
                notes, updated_at
             FROM patient_teeth WHERE {WAITING} ORDER BY updated_at LIMIT ?1"
        ))?;
        for row in statement.query_map([(BATCH - sent.len()) as i64], tooth_to_proto)? {
            let (tooth, updated_at) = row?;
            sent.push(Sent { table: "patient_teeth", id: tooth.id.clone(), updated_at });
            request.teeth.push(tooth);
        }
    }

    if sent.len() < BATCH {
        let mut statement = db.prepare(&format!(
            "SELECT id, patient_id, doctor_id, scheduled_at, updated_at, deleted_at, recorded_by, status
             FROM appointments WHERE {WAITING} ORDER BY updated_at LIMIT ?1"
        ))?;
        for row in statement.query_map([(BATCH - sent.len()) as i64], appointment_to_proto)? {
            let (appointment, updated_at) = row?;
            sent.push(Sent { table: "appointments", id: appointment.id.clone(), updated_at });
            request.appointments.push(appointment);
        }
    }

    if sent.len() < BATCH {
        let mut statement = db.prepare(&format!(
            "SELECT id, kind, name, mobile, landline, address, city_id, updated_at, archived_at
             FROM suppliers WHERE {WAITING} ORDER BY updated_at LIMIT ?1"
        ))?;
        for row in statement.query_map([(BATCH - sent.len()) as i64], supplier_to_proto)? {
            let (supplier, updated_at) = row?;
            sent.push(Sent { table: "suppliers", id: supplier.id.clone(), updated_at });
            request.suppliers.push(supplier);
        }
    }
    Ok(Outbox { request, sent })
}

/// Records the server's answer to `outbox`. A record changed again since it was
/// sent keeps waiting: its newer change goes in the next push.
pub fn after_push(db: &Connection, outbox: &Outbox, response: &proto::PushResponse) -> rusqlite::Result<()> {
    let rejected: HashMap<&[u8], &proto::RejectedRecord> = response.rejected.iter().map(|r| (r.id.as_slice(), r)).collect();
    for record in &response.rejected {
        eprintln!("Sync: the server refused record {}: {}", hex::encode(&record.id), record.reason);
    }

    let tx = db.unchecked_transaction()?;
    for sent in &outbox.sent {
        let refusal = rejected.get(sent.id.as_slice());
        let state = if refusal.is_some() { SYNC_REJECTED } else { SYNC_SYNCED };
        tx.execute(
            &format!("UPDATE {} SET sync_state = ?3 WHERE id = ?1 AND updated_at = ?2", sent.table),
            params![sent.id, sent.updated_at, state],
        )?;
        if state == SYNC_SYNCED {
            // Changed again meanwhile: still waiting, but the server has it now.
            tx.execute(
                &format!("UPDATE {} SET sync_state = '{SYNC_CHANGED}' WHERE id = ?1 AND sync_state = '{SYNC_NEW}'", sent.table),
                [&sent.id],
            )?;
        }
        // Why a supplier was refused, and which one it duplicates, until the user acts on it.
        if let (Some(refusal), "suppliers") = (refusal, sent.table) {
            suppliers::rejected(&tx, &sent.id, &refusal.reason, &refusal.existing_id)?;
        }
        // Why a treatment was refused (e.g. it has no type), shown until it is sent again.
        if sent.table == "treatments" {
            tx.execute(
                "UPDATE treatments SET rejected_reason = ?3 WHERE id = ?1 AND updated_at = ?2",
                params![sent.id, sent.updated_at, refusal.map_or("", |refusal| refusal.reason.as_str())],
            )?;
        }
        // Treatments, alerts, teeth and appointments refused because their patient was not
        // on the server yet go again now that it is.
        if sent.table == "patients" && state == SYNC_SYNCED {
            for table in ["treatments", "medical_alerts", "patient_teeth", "appointments"] {
                tx.execute(
                    &format!("UPDATE {table} SET sync_state = 'changed' WHERE patient_id = ?1 AND sync_state = 'rejected'"),
                    [&sent.id],
                )?;
            }
        }
        // The server has this version now: older ones are not needed here any more.
        if sent.table == "medical_alerts" && state == SYNC_SYNCED {
            let entry: Option<Vec<u8>> = tx
                .query_row("SELECT entry_id FROM medical_alerts WHERE id = ?1", [&sent.id], |row| row.get(0))
                .optional()?;
            if let Some(entry) = entry {
                medical_alerts::prune(&tx, &entry)?;
            }
        }
    }
    tx.commit()
}

// ---------------------------------------------------------------------------
// Pull

/// Where the last pull stopped (0: never pulled).
pub fn cursor(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT revision FROM sync_cursors WHERE scope = ?1", [CLINIC_SCOPE], |row| row.get(0))
        .optional()
        .map(Option::unwrap_or_default)
}

/// Applies a PullResponse: each record replaces the local one unless the local one
/// has a newer change that was not sent yet.
pub fn apply_pull(db: &Connection, response: &proto::PullResponse, now: i64) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    for patient in &response.patients {
        let Some(identity) = patient.identity.as_ref() else { continue };
        tx.execute(
            &format!(
                "INSERT INTO patients (id, identity, first_name, last_name, birth_date, gender, phone, address,
                    medical_notes, updated_at, created_at, sync_state, email, blood_type, landline, father_name,
                    supplementary_insurance)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'synced', ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT (id) DO UPDATE SET
                    first_name = excluded.first_name,
                    last_name = excluded.last_name, birth_date = excluded.birth_date, gender = excluded.gender,
                    phone = excluded.phone, address = excluded.address, medical_notes = excluded.medical_notes,
                    email = excluded.email, blood_type = excluded.blood_type, landline = excluded.landline,
                    father_name = excluded.father_name, supplementary_insurance = excluded.supplementary_insurance,
                    updated_at = excluded.updated_at, sync_state = 'synced'
                 WHERE NOT (patients.{WAITING} AND patients.updated_at > excluded.updated_at)"
            ),
            params![
                patient.id,
                identity.number,
                patient.first_name,
                patient.last_name,
                patient.birth_date,
                gender_from_proto(patient.gender),
                patient.phone,
                patient.address,
                patient.medical_notes,
                millis(&patient.updated_at).unwrap_or(0),
                now,
                patient.email,
                patients::blood_type_from_proto(patient.blood_type),
                patient.landline,
                patient.father_name,
                patient.supplementary_insurance,
            ],
        )?;
    }
    patients::number_new_files(&tx)?;
    // The administrators' list, before the treatments that name its types. Only the
    // server changes it.
    for treatment_type in &response.treatment_types {
        tx.execute(
            "INSERT INTO treatment_types (id, name, active) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, active = excluded.active",
            params![treatment_type.id, treatment_type.name, treatment_type.active],
        )?;
    }
    // Who recorded each treatment and where are the server's from now on (it keeps
    // the first values it received); empty for treatments stored before it kept them.
    for treatment in &response.treatments {
        let present = |bytes: &Vec<u8>| (!bytes.is_empty()).then(|| bytes.clone());
        tx.execute(
            &format!(
                "INSERT INTO treatments (id, patient_id, performed_by, performed_at, tooth, procedure, notes,
                    updated_at, deleted_at, created_at, sync_state, recorded_by, recorded_installation_id,
                    recorded_installation_name, treatment_type_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'synced', ?11, ?12, ?13, ?14)
                 ON CONFLICT (id) DO UPDATE SET
                    patient_id = excluded.patient_id, performed_by = excluded.performed_by,
                    performed_at = excluded.performed_at, tooth = excluded.tooth, procedure = excluded.procedure,
                    notes = excluded.notes, updated_at = excluded.updated_at, deleted_at = excluded.deleted_at,
                    sync_state = 'synced', rejected_reason = '', recorded_by = excluded.recorded_by,
                    recorded_installation_id = excluded.recorded_installation_id,
                    recorded_installation_name = excluded.recorded_installation_name,
                    treatment_type_id = excluded.treatment_type_id
                 WHERE NOT (treatments.{WAITING} AND treatments.updated_at > excluded.updated_at)"
            ),
            params![
                treatment.id,
                treatment.patient_id,
                present(&treatment.performed_by),
                millis(&treatment.performed_at).unwrap_or(0),
                treatment.tooth,
                treatment.procedure,
                treatment.notes,
                millis(&treatment.updated_at).unwrap_or(0),
                millis(&treatment.deleted_at),
                now,
                present(&treatment.recorded_by),
                present(&treatment.recorded_installation_id),
                treatment.recorded_installation_name,
                present(&treatment.treatment_type_id),
            ],
        )?;
    }
    // The current version of each alert that changed. A version never changes:
    // one already here is only marked as on the server. The server does not say who
    // recorded it (recorded_by is empty): that is for the admin panel only.
    for alert in &response.medical_alerts {
        let (Some(category), Some(severity)) = (category_from_proto(alert.category), severity_from_proto(alert.severity)) else {
            eprintln!("Sync: skipping medical alert {} of an unknown kind", hex::encode(&alert.id));
            continue;
        };
        let replaces_id = (!alert.replaces_id.is_empty()).then_some(&alert.replaces_id);
        let recorded_at = millis(&alert.recorded_at).unwrap_or(0);
        tx.execute(
            "INSERT INTO medical_alerts (id, entry_id, replaces_id, patient_id, category, severity, title, details,
                removed, recorded_at, recorded_by, created_at, updated_at, sync_state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?10, 'synced')
             ON CONFLICT (id) DO UPDATE SET sync_state = 'synced'",
            params![
                alert.id,
                alert.entry_id,
                replaces_id,
                alert.patient_id,
                category,
                severity,
                alert.title,
                alert.details,
                alert.removed,
                recorded_at,
                alert.recorded_by,
                now,
            ],
        )?;
        // Older versions the server has go; a removed alert goes altogether. A
        // newer version recorded here and not sent yet stays the current one.
        medical_alerts::prune(&tx, &alert.entry_id)?;
    }
    for tooth in &response.teeth {
        let Some(status) = tooth_status_from_proto(tooth.status) else {
            eprintln!("Sync: skipping tooth {} of an unknown status", hex::encode(&tooth.id));
            continue;
        };
        tx.execute(
            &format!(
                "INSERT INTO patient_teeth (id, patient_id, number, status, caries, filled, root_canal, crown,
                    mesial_tilt, buccal_tilt, depth, notes, updated_at, created_at, sync_state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'synced')
                 ON CONFLICT (id) DO UPDATE SET
                    status = excluded.status, caries = excluded.caries, filled = excluded.filled,
                    root_canal = excluded.root_canal, crown = excluded.crown, mesial_tilt = excluded.mesial_tilt,
                    buccal_tilt = excluded.buccal_tilt, depth = excluded.depth, notes = excluded.notes,
                    updated_at = excluded.updated_at, sync_state = 'synced'
                 WHERE NOT (patient_teeth.{WAITING} AND patient_teeth.updated_at > excluded.updated_at)"
            ),
            params![
                tooth.id,
                tooth.patient_id,
                tooth.number,
                status,
                tooth.caries,
                tooth.filled,
                tooth.root_canal,
                tooth.crown,
                tooth.mesial_tilt,
                tooth.buccal_tilt,
                tooth.depth,
                tooth.notes,
                millis(&tooth.updated_at).unwrap_or(0),
                now,
            ],
        )?;
    }
    // Who booked each appointment is the server's from now on (it keeps the first value it received).
    for appointment in &response.appointments {
        let present = |bytes: &Vec<u8>| (!bytes.is_empty()).then(|| bytes.clone());
        tx.execute(
            &format!(
                "INSERT INTO appointments (id, patient_id, doctor_id, scheduled_at, recorded_by, updated_at, deleted_at,
                    created_at, sync_state, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'synced', coalesce(?9, '{scheduled}'))
                 ON CONFLICT (id) DO UPDATE SET
                    patient_id = excluded.patient_id, doctor_id = excluded.doctor_id,
                    scheduled_at = excluded.scheduled_at, recorded_by = excluded.recorded_by,
                    updated_at = excluded.updated_at, deleted_at = excluded.deleted_at, sync_state = 'synced',
                    status = coalesce(?9, appointments.status)
                 WHERE NOT (appointments.{WAITING} AND appointments.updated_at > excluded.updated_at)",
                scheduled = appointments::STATUS_SCHEDULED
            ),
            params![
                appointment.id,
                appointment.patient_id,
                present(&appointment.doctor_id),
                millis(&appointment.scheduled_at).unwrap_or(0),
                present(&appointment.recorded_by),
                millis(&appointment.updated_at).unwrap_or(0),
                millis(&appointment.deleted_at),
                now,
                appointment_status_from_proto(appointment.status),
            ],
        )?;
    }
    // Suppliers' details are shared with other clinics. The server's win, except a newer
    // change or a deletion not sent yet, or one the server refused, which waits for the
    // user (suppliers.rs). One the clinic uses again comes back into the list.
    for supplier in &response.suppliers {
        if supplier.deleted_at.is_some() {
            suppliers::unlinked(&tx, &supplier.id, now)?;
            continue;
        }
        let Some(kind) = suppliers::kind_from_proto(supplier.kind) else {
            eprintln!("Sync: skipping supplier {} of an unknown kind", hex::encode(&supplier.id));
            continue;
        };
        tx.execute(
            &format!(
                "INSERT INTO suppliers (id, kind, name, mobile, landline, address, city_id, updated_at, created_at, sync_state)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'synced')
                 ON CONFLICT (id) DO UPDATE SET
                    kind = excluded.kind, name = excluded.name, mobile = excluded.mobile,
                    landline = excluded.landline, address = excluded.address, city_id = excluded.city_id,
                    updated_at = excluded.updated_at, sync_state = 'synced', archived_at = NULL
                 WHERE NOT ((suppliers.{WAITING}
                        AND (suppliers.updated_at > excluded.updated_at OR suppliers.archived_at IS NOT NULL))
                    OR suppliers.sync_state = '{SYNC_REJECTED}')"
            ),
            params![
                supplier.id,
                kind,
                supplier.name,
                supplier.mobile,
                supplier.landline,
                supplier.address,
                supplier.city_id,
                millis(&supplier.updated_at).unwrap_or(0),
                now,
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO sync_cursors (scope, revision) VALUES (?1, ?2)
         ON CONFLICT (scope) DO UPDATE SET revision = excluded.revision",
        params![CLINIC_SCOPE, response.revision],
    )?;
    tx.commit()
}

/// After a restore the data is not what the server last saw: everything is sent
/// again (the server keeps whichever change is newer) and pulled again from the start.
pub fn resync_all(db: &Connection) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    for table in crate::localdb::SYNCED_TABLES {
        // Medical alert versions never change, so one the server had, it still has;
        // a pulled one could not even be sent again (it comes without recorded_by).
        if *table == "medical_alerts" {
            continue;
        }
        tx.execute(&format!("UPDATE {table} SET sync_state = '{SYNC_CHANGED}' WHERE sync_state = '{SYNC_SYNCED}'"), [])?;
    }
    tx.execute("DELETE FROM sync_cursors", [])?;
    tx.commit()
}

// ---------------------------------------------------------------------------
// Running

/// Counts of records and users added offline waiting to be sent, and refused by the server.
fn counts(db: &Connection) -> rusqlite::Result<(u32, u32)> {
    let (mut waiting, mut rejected) = member_queue::counts(db)?;
    for table in crate::localdb::SYNCED_TABLES {
        let (w, r): (u32, u32) = db.query_row(
            &format!(
                "SELECT count(*) FILTER (WHERE sync_state IN ('{SYNC_NEW}', '{SYNC_CHANGED}')),
                        count(*) FILTER (WHERE sync_state = '{SYNC_REJECTED}')
                 FROM {table}"
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        waiting += w;
        rejected += r;
    }
    Ok((waiting, rejected))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncState {
    /// No online session: changes are kept here until there is one.
    Offline,
    Syncing,
    /// The last run finished.
    Idle,
    /// The last run failed; the next one tries again.
    Error,
}

/// Sent to the frontend (src/lib/sync.ts).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub state: SyncState,
    /// Records changed here and not on the server yet.
    pub pending: u32,
    /// Records the server refused; they wait for a fix.
    pub rejected: u32,
    /// When a run last finished without error (unix seconds; 0 = not in this session).
    pub last_synced_at: i64,
    pub error: Option<Message>,
}

pub enum SyncError {
    /// No session, or an offline one.
    NotOnline,
    Api(ApiError),
    /// The server no longer accepts the session's token (`api::UNAUTHENTICATED`): the
    /// token, so only the session that used it is ended (not a later login).
    SessionRejected(Zeroizing<String>),
    Local(rusqlite::Error),
}

impl SyncError {
    fn api(error: ApiError, token: &Zeroizing<String>) -> Self {
        match error {
            ApiError::Server { reason, .. } if reason == crate::api::UNAUTHENTICATED => {
                SyncError::SessionRejected(token.clone())
            }
            error => SyncError::Api(error),
        }
    }

    /// The token the server refused, if it did.
    pub fn rejected_token(&self) -> Option<&str> {
        match self {
            SyncError::SessionRejected(token) => Some(token.as_str()),
            _ => None,
        }
    }

    pub fn is_update_required(&self) -> bool {
        matches!(self, SyncError::Api(ApiError::Server { reason, .. }) if reason == crate::api::UPDATE_REQUIRED)
    }

    fn message(&self) -> Option<Message> {
        match self {
            SyncError::NotOnline => None,
            SyncError::Api(ApiError::Network(e)) => Some(Message::error("errors.network", e)),
            SyncError::Api(ApiError::Server { code, reason }) => Some(auth::server_error(code, reason)),
            SyncError::SessionRejected(_) => Some(Message::new(auth::SESSION_REJECTED_ERROR)),
            SyncError::Local(e) => Some(Message::error("errors.unknown", e)),
        }
    }
}

impl From<rusqlite::Error> for SyncError {
    fn from(e: rusqlite::Error) -> Self {
        SyncError::Local(e)
    }
}

/// One run: push everything waiting, then pull everything new. Locks the session
/// only for local work, never during a request. If the data was replaced while a
/// request ran (logout, another login, a restore or clearing), its answer is
/// dropped and the run ends: the next one starts from the new data.
async fn run(api: &Api, session: &Mutex<Option<Session>>) -> Result<(), SyncError> {
    // The token and the data the request is about, read together.
    let start = |read: &dyn Fn(&Connection) -> rusqlite::Result<()>| -> Result<(Zeroizing<String>, u64), SyncError> {
        let guard = session.lock().unwrap();
        let session = guard.as_ref().ok_or(SyncError::NotOnline)?;
        let token = Zeroizing::new(session.token().ok_or(SyncError::NotOnline)?.to_owned());
        read(&session.db)?;
        Ok((token, session.data_epoch()))
    };
    // Runs `apply` on the session's database if it is still the data the request was about.
    let finish = |epoch: u64, apply: &dyn Fn(&Connection) -> rusqlite::Result<()>| -> Result<bool, SyncError> {
        let guard = session.lock().unwrap();
        match guard.as_ref() {
            Some(session) if session.data_epoch() == epoch => Ok(apply(&session.db).map(|()| true)?),
            _ => Ok(false),
        }
    };

    // Users added offline (member_queue.rs).
    for _ in 0..MAX_ROUNDS {
        let next = Mutex::new(None);
        let (token, epoch) = start(&|db| {
            *next.lock().unwrap() = member_queue::next(db)?;
            Ok(())
        })?;
        let Some((id, member)) = next.into_inner().unwrap() else {
            break;
        };
        let result = match members::create_request(&member) {
            Err(invalid) => Err(invalid),
            Ok(request) => match members::create(api, &token, &request).await {
                Ok(created) => Ok(created),
                Err(e) if members::is_refusal(&e) => Err(members::api_error(e)),
                Err(e) => return Err(SyncError::api(e, &token)),
            },
        };
        let applied = finish(epoch, &|db| match &result {
            Ok(created) => member_queue::sent(db, &id, created, clock::now_unix()),
            Err(refusal) => member_queue::refused(db, &id, refusal),
        })?;
        if !applied {
            return Ok(());
        }
    }

    for _ in 0..MAX_ROUNDS {
        let pending = Mutex::new(None);
        let (token, epoch) = start(&|db| {
            *pending.lock().unwrap() = Some(outbox(db)?);
            Ok(())
        })?;
        let pending = pending.into_inner().unwrap().expect("set by start");
        if pending.is_empty() {
            break;
        }
        let response = api.push(&token, &pending.request).await.map_err(|e| SyncError::api(e, &token))?;
        if !finish(epoch, &|db| after_push(db, &pending, &response))? {
            return Ok(());
        }
    }

    for _ in 0..MAX_ROUNDS {
        let since = Mutex::new(0);
        let (token, epoch) = start(&|db| {
            *since.lock().unwrap() = cursor(db)?;
            Ok(())
        })?;
        let response = api.pull(&token, since.into_inner().unwrap()).await.map_err(|e| SyncError::api(e, &token))?;
        if !finish(epoch, &|db| apply_pull(db, &response, clock::now_millis()))? || !response.has_more {
            break;
        }
    }
    Ok(())
}

/// Runs syncs one at a time and keeps their status for the frontend.
pub struct Syncer {
    running: tauri::async_runtime::Mutex<()>,
    /// Asked for while a run was going: run once more when it ends, so a change
    /// made during a run does not wait for the next trigger.
    again: AtomicBool,
    status: Mutex<SyncStatus>,
}

impl Syncer {
    pub fn new() -> Self {
        Self {
            running: tauri::async_runtime::Mutex::new(()),
            again: AtomicBool::new(false),
            status: Mutex::new(SyncStatus { state: SyncState::Offline, pending: 0, rejected: 0, last_synced_at: 0, error: None }),
        }
    }

    /// The status, with fresh counts from the session's database.
    pub fn status(&self, session: &Mutex<Option<Session>>) -> SyncStatus {
        let counted = session.lock().unwrap().as_ref().map(|s| (counts(&s.db), s.token().is_some()));
        let mut status = self.status.lock().unwrap();
        match counted {
            Some((Ok((pending, rejected)), online)) => {
                status.pending = pending;
                status.rejected = rejected;
                if !online && status.state != SyncState::Syncing {
                    status.state = SyncState::Offline;
                }
            }
            Some((Err(e), _)) => eprintln!("Sync status unavailable: {e}"),
            None => {
                *status = SyncStatus { state: SyncState::Offline, pending: 0, rejected: 0, last_synced_at: 0, error: None };
            }
        }
        status.clone()
    }

    /// Syncs now, or after the run in progress. `notify` gets every status change.
    /// Returns the last run's error, if any.
    pub async fn sync(
        &self,
        api: &Api,
        session: &Mutex<Option<Session>>,
        notify: impl Fn(SyncStatus),
    ) -> Result<(), SyncError> {
        self.again.store(true, Ordering::SeqCst);
        let Ok(_running) = self.running.try_lock() else {
            return Ok(());
        };
        self.runs(api, session, notify).await
    }

    /// Syncs with a run that starts after this call, after the one in progress, if any:
    /// the assistant's check before a booking needs the others' latest appointments (FR-24).
    pub async fn sync_fresh(
        &self,
        api: &Api,
        session: &Mutex<Option<Session>>,
        notify: impl Fn(SyncStatus),
    ) -> Result<(), SyncError> {
        let _running = self.running.lock().await;
        self.again.store(true, Ordering::SeqCst);
        self.runs(api, session, notify).await
    }

    /// Runs while asked to, with the running lock held.
    async fn runs(&self, api: &Api, session: &Mutex<Option<Session>>, notify: impl Fn(SyncStatus)) -> Result<(), SyncError> {
        let mut result = Ok(());
        while self.again.swap(false, Ordering::SeqCst) {
            self.status.lock().unwrap().state = SyncState::Syncing;
            notify(self.status(session));

            result = run(api, session).await;
            {
                let mut status = self.status.lock().unwrap();
                status.error = result.as_ref().err().and_then(SyncError::message);
                status.state = match &result {
                    Ok(()) => {
                        status.last_synced_at = clock::now_unix();
                        SyncState::Idle
                    }
                    Err(SyncError::NotOnline) => SyncState::Offline,
                    Err(_) => SyncState::Error,
                };
            }
            if let Err(SyncError::Api(e)) = &result {
                eprintln!("Sync failed: {e}");
            }
            notify(self.status(session));
            if result.is_err() {
                break;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;
    use crate::appointments;
    use crate::patients::{PatientInput, TreatmentInput};

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-sync-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[4u8; 32]).unwrap()
    }

    fn patient(first_name: &str) -> PatientInput {
        PatientInput {
            identity: "0012345679".into(),
            first_name: first_name.into(),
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

    fn state(db: &Connection, table: &str) -> String {
        db.query_row(&format!("SELECT sync_state FROM {table}"), [], |row| row.get(0)).unwrap()
    }

    fn accepted(outbox: &Outbox) -> proto::PushResponse {
        proto::PushResponse { accepted: outbox.sent.len() as u32, rejected: vec![] }
    }

    #[test]
    fn push_marks_sent_records_and_keeps_newer_changes() {
        let db = database("push");
        let mut with_father = patient("Sara");
        with_father.father_name = "Reza".into();
        with_father.supplementary_insurance = " Dana ".into();
        let saved = patients::save_patient(&db, None, &with_father, 1000).unwrap();
        let treatment = TreatmentInput {
            patient_id: saved.id.clone(),
            treatment_type_id: Some(crate::treatment_types::test_type(&db)),
            performed_by: Some(patients::TEST_RECORDER.user_id.into()),
            performed_at: 900,
            tooth: "36".into(),
            procedure: "Filling".into(),
            notes: String::new(),
        };
        patients::save_treatment(&db, None, &treatment, &patients::TEST_RECORDER, 1000).unwrap();
        assert_eq!(counts(&db).unwrap(), (2, 0));

        let first = outbox(&db).unwrap();
        assert_eq!((first.request.patients.len(), first.request.treatments.len()), (1, 1));
        let sent = &first.request.patients[0];
        assert_eq!(sent.identity.as_ref().unwrap().number, "0012345679");
        assert_eq!(millis(&sent.updated_at), Some(1000));
        assert_eq!((sent.father_name.as_str(), sent.supplementary_insurance.as_str()), ("Reza", "Dana"));
        // Who recorded the treatment goes with it; where is for the server to say.
        let sent = &first.request.treatments[0];
        assert_eq!(Some(hex::encode(&sent.treatment_type_id)), treatment.treatment_type_id);
        assert_eq!(hex::encode(&sent.recorded_by), patients::TEST_RECORDER.user_id);
        assert!(sent.recorded_installation_id.is_empty() && sent.recorded_installation_name.is_empty());

        // Changed while the push was on its way: stays waiting.
        patients::save_patient(&db, Some(&saved.id), &patient("Sarah"), 1500).unwrap();
        after_push(&db, &first, &accepted(&first)).unwrap();
        assert_eq!(state(&db, "patients"), SYNC_CHANGED);
        assert_eq!(state(&db, "treatments"), SYNC_SYNCED);

        let second = outbox(&db).unwrap();
        assert_eq!(second.request.patients[0].first_name, "Sarah");
        after_push(&db, &second, &accepted(&second)).unwrap();
        assert_eq!(counts(&db).unwrap(), (0, 0));
        assert!(outbox(&db).unwrap().is_empty());
    }

    #[test]
    fn rejected_records_wait_for_a_fix() {
        let db = database("rejected");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let treatment = TreatmentInput {
            patient_id: saved.id.clone(),
            treatment_type_id: Some(crate::treatment_types::test_type(&db)),
            performed_by: Some(patients::TEST_RECORDER.user_id.into()),
            performed_at: 900,
            tooth: String::new(),
            procedure: "Cleaning".into(),
            notes: String::new(),
        };
        patients::save_treatment(&db, None, &treatment, &patients::TEST_RECORDER, 1000).unwrap();

        let sent = outbox(&db).unwrap();
        let ids = [sent.request.patients[0].id.clone(), sent.request.treatments[0].id.clone()];
        let response = proto::PushResponse {
            accepted: 0,
            rejected: ids.iter().map(|id| proto::RejectedRecord { id: id.clone(), reason: "test".into(), existing_id: vec![] }).collect(),
        };
        after_push(&db, &sent, &response).unwrap();
        assert_eq!(counts(&db).unwrap(), (0, 2));
        assert!(outbox(&db).unwrap().is_empty(), "refused records are not sent again as they are");

        // Fixing the patient sends it again, and its refused treatment with it once it is taken.
        patients::save_patient(&db, Some(&saved.id), &patient("Sara"), 2000).unwrap();
        assert_eq!(state(&db, "patients"), SYNC_NEW, "never stored by the server");
        let retry = outbox(&db).unwrap();
        assert_eq!((retry.request.patients.len(), retry.request.treatments.len()), (1, 0));
        after_push(&db, &retry, &accepted(&retry)).unwrap();
        assert_eq!(state(&db, "treatments"), SYNC_CHANGED);
    }

    /// A treatment recorded before types existed is refused until the user gives it one.
    #[test]
    fn a_treatment_without_a_type_keeps_why_it_was_refused() {
        let db = database("untyped");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let mut input = TreatmentInput {
            patient_id: saved.id.clone(),
            treatment_type_id: Some(crate::treatment_types::test_type(&db)),
            performed_by: Some(patients::TEST_RECORDER.user_id.into()),
            performed_at: 900,
            tooth: String::new(),
            procedure: "Cleaning".into(),
            notes: String::new(),
        };
        let recorded = patients::save_treatment(&db, None, &input, &patients::TEST_RECORDER, 1000).unwrap();
        db.execute("UPDATE treatments SET treatment_type_id = NULL", []).unwrap();
        let listed = |db: &Connection| patients::list_treatments(db, &saved.id).unwrap().remove(0);

        let sent = outbox(&db).unwrap();
        assert!(sent.request.treatments[0].treatment_type_id.is_empty());
        let refusal = |id: &Vec<u8>| proto::RejectedRecord { id: id.clone(), reason: "treatment_type_required".into(), existing_id: vec![] };
        let response = proto::PushResponse { accepted: 1, rejected: vec![refusal(&sent.request.treatments[0].id)] };
        after_push(&db, &sent, &response).unwrap();
        let refused = listed(&db);
        assert_eq!((refused.sync_state.as_str(), refused.rejected_reason.as_str()), (SYNC_REJECTED, "treatment_type_required"));
        assert_eq!(refused.treatment_type_id, None);

        // Given a type, it goes again, and the reason goes once the server takes it.
        input.notes = "Typed".into();
        patients::save_treatment(&db, Some(&recorded.id), &input, &patients::TEST_RECORDER, 2000).unwrap();
        let retry = outbox(&db).unwrap();
        assert_eq!(retry.request.treatments.len(), 1);
        after_push(&db, &retry, &accepted(&retry)).unwrap();
        let fixed = listed(&db);
        assert_eq!((fixed.sync_state.as_str(), fixed.rejected_reason.as_str()), (SYNC_SYNCED, ""));
    }

    #[test]
    fn pull_brings_treatment_types_and_resolves_them_late() {
        let db = database("types");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let type_id = vec![6u8; 16];
        let treatment = proto::Treatment {
            id: vec![8u8; 16],
            patient_id: hex::decode(&saved.id).unwrap(),
            performed_at: Some(timestamp(900)),
            procedure: String::new(),
            treatment_type_id: type_id.clone(),
            updated_at: Some(timestamp(1000)),
            ..Default::default()
        };
        let mut response = proto::PullResponse { treatments: vec![treatment], revision: 3, has_more: true, ..Default::default() };
        let listed = |db: &Connection| patients::list_treatments(db, &saved.id).unwrap().remove(0);

        // A page before its type: kept, without a name for now.
        apply_pull(&db, &response, 5).unwrap();
        let early = listed(&db);
        assert_eq!((early.treatment_type_id, early.treatment_type_name), (Some(hex::encode(&type_id)), None));

        response.treatments.clear();
        response.treatment_types = vec![proto::TreatmentType { id: type_id.clone(), name: "Root canal".into(), active: true }];
        apply_pull(&db, &response, 5).unwrap();
        assert_eq!(listed(&db).treatment_type_name.as_deref(), Some("Root canal"));

        // Renamed and deactivated by the administrators: still named on the treatment.
        response.treatment_types[0] = proto::TreatmentType { id: type_id, name: "Endodontics".into(), active: false };
        apply_pull(&db, &response, 5).unwrap();
        assert_eq!(listed(&db).treatment_type_name.as_deref(), Some("Endodontics"));
        let types = crate::treatment_types::list(&db).unwrap();
        assert_eq!((types.len(), types[0].active), (1, false));
    }

    fn pulled_patient(first_name: &str, updated_at: i64) -> proto::Patient {
        let id = patients::patient_id("0012345679");
        proto::Patient {
            id: id.to_vec(),
            identity: Some(proto::PersonIdentity { number: "0012345679".into() }),
            first_name: first_name.into(),
            last_name: "Ahmadi".into(),
            birth_date: String::new(),
            gender: proto::Gender::Female as i32,
            blood_type: proto::BloodType::Unspecified as i32,
            phone: String::new(),
            landline: String::new(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
            updated_at: Some(timestamp(updated_at)),
        }
    }

    #[test]
    fn pull_applies_the_latest_change() {
        let db = database("pull");
        let response = |patient: proto::Patient, revision: i64| proto::PullResponse {
            patients: vec![patient],
            treatments: vec![],
            medical_alerts: vec![],
            revision,
            has_more: false,
            appointments: vec![],
            suppliers: vec![],
            treatment_types: vec![],
            teeth: vec![],
        };
        let first_name = |db: &Connection| -> String {
            db.query_row("SELECT first_name FROM patients", [], |row| row.get(0)).unwrap()
        };

        // New from another installation.
        apply_pull(&db, &response(pulled_patient("Sara", 1000), 7), 5).unwrap();
        assert_eq!((first_name(&db), state(&db, "patients")), ("Sara".into(), SYNC_SYNCED.into()));
        assert_eq!(cursor(&db).unwrap(), 7);

        // A local change not sent yet, newer than the server's: kept.
        let id = hex::encode(patients::patient_id("0012345679"));
        patients::save_patient(&db, Some(&id), &patient("Local"), 3000).unwrap();
        apply_pull(&db, &response(pulled_patient("Older", 2000), 8), 5).unwrap();
        assert_eq!((first_name(&db), state(&db, "patients")), ("Local".into(), SYNC_CHANGED.into()));

        // A newer change from the server wins over the unsent local one, email, blood type and landline included.
        let mut newer = pulled_patient("Newer", 4000);
        newer.email = "sara@example.com".into();
        newer.blood_type = proto::BloodType::AbNegative as i32;
        newer.landline = "02188887777".into();
        newer.father_name = "Reza".into();
        newer.supplementary_insurance = "Dana".into();
        apply_pull(&db, &response(newer, 9), 5).unwrap();
        assert_eq!((first_name(&db), state(&db, "patients")), ("Newer".into(), SYNC_SYNCED.into()));
        let (email, blood_type): (String, String) =
            db.query_row("SELECT email, blood_type FROM patients", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!((email.as_str(), blood_type.as_str()), ("sara@example.com", "abNegative"));
        let landline: String = db.query_row("SELECT landline FROM patients", [], |row| row.get(0)).unwrap();
        assert_eq!(landline, "02188887777");
        let pulled = patients::get_patient(&db, &patients::patient_id("0012345679")).unwrap().unwrap();
        assert_eq!((pulled.father_name.as_str(), pulled.supplementary_insurance.as_str()), ("Reza", "Dana"));
        let file_number: i64 = db.query_row("SELECT file_number FROM patients", [], |row| row.get(0)).unwrap();
        assert_eq!(file_number, 1001, "numbered when first pulled, and kept");

        // Every push sends the email, blood type and landline on file: the latest change wins for the whole record.
        let mut local = patient("Local");
        local.email = "sara@example.com".into();
        local.blood_type = "abNegative".into();
        local.landline = "02188887777".into();
        patients::save_patient(&db, Some(&id), &local, 5000).unwrap();
        let pushed = &outbox(&db).unwrap().request.patients[0];
        assert_eq!((pushed.email.as_str(), pushed.blood_type), ("sara@example.com", proto::BloodType::AbNegative as i32));
        assert_eq!(pushed.landline, "02188887777");

        // A treatment deleted elsewhere arrives as a tombstone.
        let treatment = proto::Treatment {
            id: vec![1; 16],
            patient_id: patients::patient_id("0012345679").to_vec(),
            performed_by: vec![],
            performed_at: Some(timestamp(100)),
            tooth: String::new(),
            procedure: "Filling".into(),
            notes: String::new(),
            updated_at: Some(timestamp(5000)),
            deleted_at: Some(timestamp(5000)),
            ..Default::default()
        };
        let with_treatment =
            proto::PullResponse { patients: vec![], treatments: vec![treatment], medical_alerts: vec![], revision: 10, has_more: false, appointments: vec![], suppliers: vec![], treatment_types: vec![], teeth: vec![] };
        apply_pull(&db, &with_treatment, 5).unwrap();
        assert!(patients::list_treatments(&db, &id).unwrap().is_empty());

        resync_all(&db).unwrap();
        assert_eq!(cursor(&db).unwrap(), 0);
        assert_eq!(counts(&db).unwrap(), (2, 0), "everything is sent again after a restore");
    }

    /// The server's recorder and computer replace the local ones; empty ones (older treatments) become unknown.
    #[test]
    fn pull_keeps_who_recorded_a_treatment_and_where() {
        let db = database("recorder");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let input = TreatmentInput {
            patient_id: saved.id.clone(),
            treatment_type_id: Some(crate::treatment_types::test_type(&db)),
            performed_by: Some(patients::TEST_RECORDER.user_id.into()),
            performed_at: 900,
            tooth: String::new(),
            procedure: "Filling".into(),
            notes: String::new(),
        };
        let local = patients::save_treatment(&db, None, &input, &patients::TEST_RECORDER, 1000).unwrap();
        let pulled = |id: Vec<u8>, recorded_by: Vec<u8>, installation: &str| proto::Treatment {
            id,
            patient_id: patients::patient_id("0012345679").to_vec(),
            performed_at: Some(timestamp(900)),
            procedure: "Filling".into(),
            updated_at: Some(timestamp(2000)),
            recorded_by,
            recorded_installation_id: if installation.is_empty() { vec![] } else { vec![9; 16] },
            recorded_installation_name: installation.into(),
            ..Default::default()
        };
        let response = proto::PullResponse {
            patients: vec![],
            treatments: vec![
                pulled(hex::decode(&local.id).unwrap(), vec![7; 16], "RECEPTION"),
                pulled(vec![2; 16], vec![], ""),
            ],
            medical_alerts: vec![],
            revision: 3,
            has_more: false,
            appointments: vec![],
            suppliers: vec![],
            treatment_types: vec![],
            teeth: vec![],
        };
        apply_pull(&db, &response, 5).unwrap();

        let treatments = patients::list_treatments(&db, &saved.id).unwrap();
        let shown: Vec<(Option<String>, &str)> =
            treatments.iter().map(|t| (t.recorded_by.clone(), t.recorded_installation_name.as_str())).collect();
        assert!(shown.contains(&(Some(hex::encode([7; 16])), "RECEPTION")));
        assert!(shown.contains(&(None, "")));
        let installation: Option<Vec<u8>> = db
            .query_row("SELECT recorded_installation_id FROM treatments WHERE id = ?1", [hex::decode(&local.id).unwrap()], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(installation, Some(vec![9; 16]));
    }

    #[test]
    fn timestamps_round_trip() {
        for value in [0, 1, 999, 1000, 1_732_442_400_123, -1] {
            assert_eq!(millis(&Some(timestamp(value))), Some(value));
        }
    }

    fn doctor() -> auth::SessionInfo {
        auth::SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: "doctor".into(),
            full_name: "Dr. A".into(),
            role: localdb::ROLE_MANAGER.into(),
            permissions: crate::roles::test_permissions(localdb::ROLE_MANAGER),
            is_admin: false,
            is_owner: false,
            online: true,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    fn alert_input(patient: &str, title: &str) -> medical_alerts::AlertInput {
        medical_alerts::AlertInput {
            patient_id: patient.into(),
            category: "allergy".into(),
            severity: "critical".into(),
            title: title.into(),
            details: String::new(),
        }
    }

    fn alert_versions(db: &Connection) -> i64 {
        db.query_row("SELECT count(*) FROM medical_alerts", [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn medical_alerts_send_every_version_and_keep_the_current_one() {
        let db = database("alerts");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let created = medical_alerts::save(&db, &doctor(), None, &alert_input(&saved.id, "Penicillin"), 1000).unwrap();
        let edited = medical_alerts::save(&db, &doctor(), Some(&created.entry_id), &alert_input(&saved.id, "Amoxicillin"), 1001).unwrap();

        // The patient goes first, then both versions in the order they were recorded.
        let outbox = outbox(&db).unwrap();
        assert_eq!(outbox.request.patients.len(), 1);
        let sent = &outbox.request.medical_alerts;
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].id, sent[0].entry_id, "first version");
        assert!(sent[0].replaces_id.is_empty());
        assert_eq!(sent[1].entry_id, sent[0].entry_id);
        assert_eq!(sent[1].replaces_id, sent[0].id, "the edit replaces the first version");
        assert_eq!(sent[1].title, "Amoxicillin");
        assert_eq!(sent[1].recorded_by, vec![1u8; 16]);
        assert_eq!(sent[1].category, proto::MedicalAlertCategory::Allergy as i32);
        assert_eq!(sent[1].severity, proto::MedicalAlertSeverity::Critical as i32);

        after_push(&db, &outbox, &accepted(&outbox)).unwrap();
        assert_eq!(alert_versions(&db), 1, "the server has both: only the current one stays here");
        assert!(super::outbox(&db).unwrap().is_empty());

        // The pull brings it back.
        let current = sent[1].clone();
        // As the server sends it: without who recorded it.
        let pull = |alert: proto::MedicalAlert, revision: i64| proto::PullResponse {
            medical_alerts: vec![proto::MedicalAlert { recorded_by: vec![], ..alert }],
            revision,
            ..Default::default()
        };
        apply_pull(&db, &pull(current.clone(), 1), 2000).unwrap();
        // After a restore, versions the server has are not sent again.
        resync_all(&db).unwrap();
        assert!(super::outbox(&db).unwrap().request.medical_alerts.is_empty());
        let listed = medical_alerts::list(&db, &saved.id).unwrap();
        assert_eq!((listed[0].title.as_str(), listed[0].sync_state.as_str()), ("Amoxicillin", "synced"));
        assert_eq!(edited.entry_id, listed[0].entry_id);

        // Another computer's newer version becomes the current one.
        let other = proto::MedicalAlert {
            id: vec![7; 16],
            replaces_id: current.id.clone(),
            title: "Amoxicillin, cefalexin".into(),
            recorded_at: Some(timestamp(3000)),
            ..current.clone()
        };
        apply_pull(&db, &pull(other.clone(), 2), 3500).unwrap();
        assert_eq!(medical_alerts::list(&db, &saved.id).unwrap()[0].title, "Amoxicillin, cefalexin");
        assert_eq!(alert_versions(&db), 1);

        // A version recorded here and not sent yet stays the current one through a pull.
        medical_alerts::save(&db, &doctor(), Some(&created.entry_id), &alert_input(&saved.id, "Mine"), 4000).unwrap();
        apply_pull(&db, &pull(other.clone(), 3), 4500).unwrap();
        assert_eq!(medical_alerts::list(&db, &saved.id).unwrap()[0].title, "Mine");
        let outbox = super::outbox(&db).unwrap();
        assert_eq!(outbox.request.medical_alerts[0].replaces_id, other.id);
        after_push(&db, &outbox, &accepted(&outbox)).unwrap();

        // Removed elsewhere: gone here too.
        let removal = proto::MedicalAlert {
            id: vec![8; 16],
            replaces_id: outbox.request.medical_alerts[0].id.clone(),
            removed: true,
            recorded_at: Some(timestamp(5000)),
            ..other
        };
        apply_pull(&db, &pull(removal, 4), 5500).unwrap();
        assert!(medical_alerts::list(&db, &saved.id).unwrap().is_empty());
        assert_eq!(alert_versions(&db), 0);
    }

    #[test]
    fn medical_alerts_wait_for_their_patient() {
        let db = database("alerts-patient");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        db.execute("UPDATE patients SET sync_state = 'synced'", []).unwrap();
        medical_alerts::save(&db, &doctor(), None, &alert_input(&saved.id, "Latex"), 1000).unwrap();

        let outbox = super::outbox(&db).unwrap();
        let refused = proto::PushResponse {
            accepted: 0,
            rejected: vec![proto::RejectedRecord {
                id: outbox.request.medical_alerts[0].id.clone(),
                reason: "unknown_patient".into(),
                existing_id: vec![],
            }],
        };
        after_push(&db, &outbox, &refused).unwrap();
        assert_eq!(state(&db, "medical_alerts"), "rejected");

        // Once the patient reaches the server, the alert goes again.
        patients::save_patient(&db, Some(&saved.id), &patient("Sarah"), 2000).unwrap();
        let outbox = super::outbox(&db).unwrap();
        after_push(&db, &outbox, &accepted(&outbox)).unwrap();
        assert_eq!(state(&db, "medical_alerts"), "changed");
        assert_eq!(super::outbox(&db).unwrap().request.medical_alerts.len(), 1);
    }

    /// A typo in the identity code, corrected while the server does not have the patient yet: every
    /// version of their alerts follows, is listed, and goes to the server under the new id.
    #[test]
    fn medical_alerts_follow_a_corrected_identity_code() {
        let db = database("alerts-identity");
        let wrong = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let penicillin = medical_alerts::save(&db, &doctor(), None, &alert_input(&wrong.id, "Penicilin"), 1000).unwrap();
        medical_alerts::save(&db, &doctor(), Some(&penicillin.entry_id), &alert_input(&wrong.id, "Penicillin"), 1001).unwrap();
        let latex = medical_alerts::save(&db, &doctor(), None, &alert_input(&wrong.id, "Latex"), 1002).unwrap();
        medical_alerts::remove(&db, &doctor(), &latex.entry_id, 1003).unwrap();
        // Another patient's alert stays theirs.
        let other = patients::save_patient(&db, None, &PatientInput { identity: "AB12345".into(), ..patient("Reza") }, 1000).unwrap();
        medical_alerts::save(&db, &doctor(), None, &alert_input(&other.id, "Aspirin"), 1004).unwrap();
        // The server refused the wrong code, and the alerts with it.
        db.execute("UPDATE patients SET sync_state = 'rejected'", []).unwrap();
        db.execute("UPDATE medical_alerts SET sync_state = 'rejected'", []).unwrap();

        let corrected = PatientInput { identity: "1234567891".into(), ..patient("Sara") };
        let right = patients::save_patient(&db, Some(&wrong.id), &corrected, 2000).unwrap();
        assert_ne!(right.id, wrong.id);

        let titles = |patient: &str| -> Vec<String> {
            medical_alerts::list(&db, patient).unwrap().into_iter().map(|alert| alert.title).collect()
        };
        assert_eq!(titles(&right.id), ["Penicillin"], "the current version, without the removed alert");
        assert!(titles(&wrong.id).is_empty());
        assert_eq!(titles(&other.id), ["Aspirin"]);

        // All four versions go, in order, after their patient.
        let outbox = super::outbox(&db).unwrap();
        let id = hex::decode(&right.id).unwrap();
        assert_eq!(outbox.request.patients.iter().map(|p| p.id.clone()).collect::<Vec<_>>(), [id.clone()]);
        let sent = &outbox.request.medical_alerts;
        assert_eq!(sent.iter().map(|alert| alert.title.as_str()).collect::<Vec<_>>(), ["Penicilin", "Penicillin", "Latex", "Latex"]);
        assert!(sent.iter().all(|alert| alert.patient_id == id));
        assert_eq!(sent[1].replaces_id, sent[0].id);
        assert!(sent[3].removed);

        after_push(&db, &outbox, &accepted(&outbox)).unwrap();
        assert_eq!(titles(&right.id), ["Penicillin"]);
        // The alert can still be changed.
        medical_alerts::save(&db, &doctor(), Some(&penicillin.entry_id), &alert_input(&right.id, "Penicillin, severe"), 3000).unwrap();
        assert_eq!(titles(&right.id), ["Penicillin, severe"]);
    }

    /// A tooth goes with every field, comes back changed elsewhere, and the latest change stays.
    #[test]
    fn teeth_go_and_come() {
        let db = database("teeth");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let wisdom = teeth::ToothState {
            caries: true,
            crown: true,
            mesial_tilt: -35,
            buccal_tilt: 5,
            depth: 95,
            notes: "Near the nerve".into(),
            ..teeth::test_tooth(38)
        };
        teeth::save(&db, &saved.id, &wisdom, 1000).unwrap();

        let sent = outbox(&db).unwrap();
        let tooth = sent.request.teeth[0].clone();
        assert_eq!((tooth.number, tooth.status, tooth.mesial_tilt, tooth.depth), (38, proto::ToothStatus::Present as i32, -35, 95));
        // Its patient is refused, and the tooth with it: it goes again once the server has the patient.
        let refused = |id: &[u8]| proto::RejectedRecord { id: id.to_vec(), reason: "unknown_patient".into(), existing_id: vec![] };
        after_push(&db, &sent, &proto::PushResponse { accepted: 1, rejected: vec![refused(&tooth.id)] }).unwrap();
        assert_eq!(state(&db, "patient_teeth"), SYNC_REJECTED);
        patients::save_patient(&db, Some(&saved.id), &patient("Sara"), 2000).unwrap();
        for _ in 0..2 {
            let sent = outbox(&db).unwrap();
            after_push(&db, &sent, &accepted(&sent)).unwrap();
        }
        assert_eq!(counts(&db).unwrap(), (0, 0));

        let pulled = |status: proto::ToothStatus, updated_at: i64| proto::PullResponse {
            teeth: vec![proto::PatientTooth { status: status as i32, updated_at: Some(timestamp(updated_at)), ..tooth.clone() }],
            ..Default::default()
        };
        let status = || teeth::list(&db, &saved.id).unwrap()[0].state.status.clone();
        apply_pull(&db, &pulled(proto::ToothStatus::Missing, 3000), 5).unwrap();
        assert_eq!(teeth::list(&db, &saved.id).unwrap()[0].state, teeth::ToothState { status: teeth::STATUS_MISSING.into(), ..wisdom.clone() });
        apply_pull(&db, &pulled(proto::ToothStatus::Unspecified, 4000), 6).unwrap();
        assert_eq!(status(), teeth::STATUS_MISSING, "a status of a later version is skipped");

        teeth::save(&db, &saved.id, &teeth::ToothState { status: teeth::STATUS_IMPLANT.into(), ..wisdom }, 6000).unwrap();
        apply_pull(&db, &pulled(proto::ToothStatus::Present, 5000), 7).unwrap();
        assert_eq!(status(), teeth::STATUS_IMPLANT, "a newer change not sent yet stays");
    }

    #[test]
    fn tooth_status_maps_both_ways() {
        for status in teeth::STATUSES {
            let value = tooth_status_to_proto(status) as i32;
            assert_ne!(value, proto::ToothStatus::Unspecified as i32, "{status}");
            assert_eq!(tooth_status_from_proto(value), Some(*status));
        }
    }

    #[test]
    fn appointments_go_and_come() {
        let db = database("appointments");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let input = appointments::AppointmentInput { patient_id: saved.id.clone(), doctor_id: None, scheduled_at: 9000 };
        let booked = appointments::save(&db, None, &input, patients::TEST_RECORDER.user_id, 1000).unwrap();

        let sent = outbox(&db).unwrap();
        let appointment = &sent.request.appointments[0];
        assert_eq!(hex::encode(&appointment.recorded_by), patients::TEST_RECORDER.user_id);
        assert!(appointment.doctor_id.is_empty() && appointment.deleted_at.is_none());
        after_push(&db, &sent, &accepted(&sent)).unwrap();
        assert_eq!(state(&db, "appointments"), SYNC_SYNCED);

        // Moved on another installation, then cancelled there.
        let pulled = |scheduled_at: i64, updated_at: i64, deleted: bool| proto::PullResponse {
            appointments: vec![proto::Appointment {
                id: hex::decode(&booked.id).unwrap(),
                patient_id: hex::decode(&saved.id).unwrap(),
                doctor_id: vec![7; 16],
                scheduled_at: Some(timestamp(scheduled_at)),
                updated_at: Some(timestamp(updated_at)),
                deleted_at: deleted.then(|| timestamp(updated_at)),
                recorded_by: appointment.recorded_by.clone(),
                status: proto::AppointmentStatus::Unspecified as i32,
            }],
            ..Default::default()
        };
        apply_pull(&db, &pulled(12_000, 2000, false), 5).unwrap();
        let shown = appointments::list(&db, 0, 20_000, None).unwrap();
        assert_eq!((shown[0].scheduled_at, shown[0].doctor_id.clone()), (12_000, Some(hex::encode([7; 16]))));
        apply_pull(&db, &pulled(12_000, 3000, true), 6).unwrap();
        assert!(appointments::list(&db, 0, 20_000, None).unwrap().is_empty());
    }

    #[test]
    fn appointment_status_maps_both_ways() {
        for status in appointments::STATUSES {
            let value = appointment_status_to_proto(status) as i32;
            assert_ne!(value, proto::AppointmentStatus::Unspecified as i32, "{status}");
            assert_eq!(appointment_status_from_proto(value), Some(*status));
        }
        assert_eq!(appointment_status_from_proto(proto::AppointmentStatus::Unspecified as i32), None);
        // A value of a later version (e.g. NO_SHOW = 3) keeps the local status.
        assert_eq!(appointment_status_from_proto(3), None);
    }

    #[test]
    fn appointment_status_goes_and_comes() {
        let db = database("appointment-status");
        let saved = patients::save_patient(&db, None, &patient("Sara"), 1000).unwrap();
        let patient = hex::decode(&saved.id).unwrap();
        let input = appointments::AppointmentInput { patient_id: saved.id.clone(), doctor_id: None, scheduled_at: 9000 };
        let booked = appointments::save(&db, None, &input, patients::TEST_RECORDER.user_id, 1000).unwrap();
        let id = hex::decode(&booked.id).unwrap();
        let status = || appointments::list(&db, 0, 20_000, None).unwrap()[0].status.clone();

        // Sent as SCHEDULED, then as DONE once marked.
        let sent = outbox(&db).unwrap();
        assert_eq!(sent.request.appointments[0].status, proto::AppointmentStatus::Scheduled as i32);
        after_push(&db, &sent, &accepted(&sent)).unwrap();
        assert!(appointments::mark_done(&db, &id, &patient, 20_000).unwrap());
        let sent = outbox(&db).unwrap();
        assert_eq!(sent.request.appointments[0].status, proto::AppointmentStatus::Done as i32);
        after_push(&db, &sent, &accepted(&sent)).unwrap();

        let pulled = |updated_at: i64, status: i32| proto::PullResponse {
            appointments: vec![proto::Appointment {
                id: id.clone(),
                patient_id: patient.clone(),
                scheduled_at: Some(timestamp(9000)),
                updated_at: Some(timestamp(updated_at)),
                status,
                ..Default::default()
            }],
            ..Default::default()
        };
        // An older installation's change (no status) keeps "done"; so does a value this version does not know.
        apply_pull(&db, &pulled(30_000, proto::AppointmentStatus::Unspecified as i32), 5).unwrap();
        assert_eq!(status(), appointments::STATUS_DONE);
        apply_pull(&db, &pulled(31_000, 3), 6).unwrap();
        assert_eq!(status(), appointments::STATUS_DONE);
        // Set back on another computer.
        apply_pull(&db, &pulled(32_000, proto::AppointmentStatus::Scheduled as i32), 7).unwrap();
        assert_eq!(status(), appointments::STATUS_SCHEDULED);

        // A newer change waiting here wins over the pulled "done".
        appointments::save(&db, Some(&booked.id), &input, patients::TEST_RECORDER.user_id, 40_000).unwrap();
        apply_pull(&db, &pulled(35_000, proto::AppointmentStatus::Done as i32), 8).unwrap();
        assert_eq!(status(), appointments::STATUS_SCHEDULED);

        // A new appointment pulled without a status, or with an unknown one, is scheduled.
        let other = proto::PullResponse {
            appointments: vec![proto::Appointment {
                id: vec![9; 16],
                patient_id: patient.clone(),
                scheduled_at: Some(timestamp(10_000)),
                updated_at: Some(timestamp(1000)),
                status: 3,
                ..Default::default()
            }],
            ..Default::default()
        };
        apply_pull(&db, &other, 9).unwrap();
        let listed = appointments::list(&db, 10_000, 10_001, None).unwrap();
        assert_eq!(listed[0].status, appointments::STATUS_SCHEDULED);
    }

    /// Suppliers go to the server; a refusal keeps why and which supplier it duplicates,
    /// and the server's details then never overwrite it until the user acts.
    #[test]
    fn suppliers_sync_and_keep_a_refusal() {
        let db = database("suppliers");
        let input = |name: &str, mobile: &str| crate::suppliers::SupplierInput {
            kind: crate::suppliers::KIND_COMPANY.into(),
            name: name.into(),
            mobile: mobile.into(),
            landline: String::new(),
            address: String::new(),
            city_id: 0,
            notes: String::new(),
        };
        let saved = crate::suppliers::save(&db, None, &input("Pars Dental", "09121234567"), 1000).unwrap();
        let id = hex::decode(&saved.id).unwrap();

        let sent = outbox(&db).unwrap();
        let supplier = &sent.request.suppliers[0];
        assert_eq!((supplier.kind, supplier.mobile.as_str()), (proto::SupplierKind::Company as i32, "09121234567"));
        let refused = proto::PushResponse {
            accepted: 0,
            rejected: vec![proto::RejectedRecord { id: id.clone(), reason: "supplier_mobile_taken".into(), existing_id: vec![9; 16] }],
        };
        after_push(&db, &sent, &refused).unwrap();
        let rejected = crate::suppliers::get(&db, &saved.id).unwrap();
        assert_eq!(rejected.sync_state, SYNC_REJECTED);
        assert_eq!(rejected.existing_id, Some(hex::encode([9u8; 16])));
        assert!(outbox(&db).unwrap().is_empty(), "not sent again as it is");

        let pulled = |name: &str, updated_at: i64| proto::PullResponse {
            suppliers: vec![proto::Supplier {
                id: id.clone(),
                kind: proto::SupplierKind::Workshop as i32,
                name: name.into(),
                updated_at: Some(timestamp(updated_at)),
                ..Default::default()
            }],
            ..Default::default()
        };
        apply_pull(&db, &pulled("Server name", 5000), 6).unwrap();
        assert_eq!(crate::suppliers::get(&db, &saved.id).unwrap().name, "Pars Dental", "a refused change stays");

        // Fixed by the user, accepted, then changed on the server by another clinic.
        crate::suppliers::save(&db, Some(&saved.id), &input("Pars Dental", "09350000000"), 2000).unwrap();
        let sent = outbox(&db).unwrap();
        after_push(&db, &sent, &accepted(&sent)).unwrap();
        assert_eq!(state(&db, "suppliers"), SYNC_SYNCED);
        apply_pull(&db, &pulled("Pars Dental Lab", 5000), 7).unwrap();
        let synced = crate::suppliers::get(&db, &saved.id).unwrap();
        assert_eq!((synced.name.as_str(), synced.kind.as_str(), synced.rejection.is_none()), ("Pars Dental Lab", "workshop", true));
    }

    /// Deleting a supplier removes it from the clinic on all its computers: it goes to
    /// the server as deleted and a pulled tombstone hides it, unless an invoice here keeps
    /// it, which links the clinic again. Used again elsewhere, it comes back.
    #[test]
    fn deleted_suppliers_leave_the_clinic() {
        let db = database("supplier-delete");
        let input = |name: &str| crate::suppliers::SupplierInput {
            kind: crate::suppliers::KIND_COMPANY.into(),
            name: name.into(),
            mobile: String::new(),
            landline: String::new(),
            address: String::new(),
            city_id: 0,
            notes: String::new(),
        };
        let listed = |db: &Connection| crate::suppliers::list(db, "").unwrap().len();
        // Never sent: there is nothing to tell the server.
        let unsent = crate::suppliers::save(&db, None, &input("Lab Noor"), 1000).unwrap();
        crate::suppliers::delete(&db, &unsent.id, 1100).unwrap();
        assert!(outbox(&db).unwrap().is_empty());

        let saved = crate::suppliers::save(&db, None, &input("Lab Pars"), 1000).unwrap();
        let id = hex::decode(&saved.id).unwrap();
        let sent = outbox(&db).unwrap();
        after_push(&db, &sent, &accepted(&sent)).unwrap();
        crate::suppliers::delete(&db, &saved.id, 2000).unwrap();
        let sent = outbox(&db).unwrap();
        assert_eq!(sent.request.suppliers[0].deleted_at, Some(timestamp(2000)));
        after_push(&db, &sent, &accepted(&sent)).unwrap();
        assert_eq!((listed(&db), state(&db, "suppliers")), (0, SYNC_SYNCED.to_owned()));

        let pulled = |deleted: bool| proto::PullResponse {
            suppliers: vec![proto::Supplier {
                id: id.clone(),
                kind: proto::SupplierKind::Company as i32,
                name: "Lab Pars".into(),
                updated_at: Some(timestamp(1000)),
                deleted_at: deleted.then(|| timestamp(3000)),
                ..Default::default()
            }],
            ..Default::default()
        };
        apply_pull(&db, &pulled(false), 3000).unwrap();
        assert_eq!(listed(&db), 1, "added again on another computer");
        apply_pull(&db, &pulled(true), 4000).unwrap();
        assert_eq!((listed(&db), state(&db, "suppliers")), (0, SYNC_SYNCED.to_owned()), "deleted on another computer");

        apply_pull(&db, &pulled(false), 5000).unwrap();
        db.execute(
            "INSERT INTO invoices (id, number, supplier_id, issued_at, recorded_by, created_at, updated_at)
             VALUES (x'01', 1, ?1, 1, x'02', 1, 1)",
            [&id],
        )
        .unwrap();
        apply_pull(&db, &pulled(true), 6000).unwrap();
        assert_eq!((listed(&db), state(&db, "suppliers")), (1, SYNC_CHANGED.to_owned()), "kept for its invoice");
        assert_eq!(outbox(&db).unwrap().request.suppliers[0].deleted_at, None);
    }

    /// SQLite uses a partial index only when the query's condition matches the index's
    /// (localdb migration 39), so the outbox must keep reading through the `_waiting` indexes.
    #[test]
    fn outbox_reads_waiting_indexes() {
        let db = database("waiting-indexes");
        for table in localdb::SYNCED_TABLES {
            let order = if *table == "medical_alerts" { "recorded_at, id" } else { "updated_at" };
            let plan: Vec<String> = db
                .prepare(&format!("EXPLAIN QUERY PLAN SELECT id FROM {table} WHERE {WAITING} ORDER BY {order} LIMIT 1"))
                .unwrap()
                .query_map([], |row| row.get("detail"))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert!(plan.iter().any(|step| step.contains(&format!("{table}_waiting"))), "{table}: {plan:?}");
        }
    }
}

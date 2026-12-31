//! Patients and their treatments in the local database.
//!
//! Every change is saved here first and marked for syncing (`sync_state`, see
//! localdb.rs): the app works the same offline, and sync.rs sends the changes to
//! the server once it can. Financial data never goes in these tables; it belongs
//! in local-only tables (localdb::LOCAL_ONLY_TABLES).
//!
//! A patient is a person, unique across the whole system by identification code
//! (see person.rs), and their id is derived from it
//! (`patient_id`): every installation gives the same person the same id, even
//! offline, so their records meet on the server.

use std::ops::Range;

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::localdb::{SYNC_NEW, SYNC_REJECTED};
use crate::message::Message;
use crate::name_match;
use crate::paging;
use crate::person::{self, latin_digits};
use crate::proto;
use crate::secure;
use crate::teeth;
use crate::treatment_types;

const MAX_NAME_CHARS: usize = 100;
const MAX_ADDRESS_CHARS: usize = 500;
const MAX_NOTES_CHARS: usize = 5000;
/// Room for the FDI codes of all 32 teeth, comma-separated (e.g. "11,12,21").
const MAX_TOOTH_CHARS: usize = 95;
const MAX_PROCEDURE_CHARS: usize = 200;

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// A patient's id, from their identification code (already normalized): the same
/// on every installation and on the server (Patient.id in
/// dental-server/proto/dental/v1/patient.proto).
pub fn patient_id(code: &str) -> [u8; 16] {
    let input = format!("dental/patient/v2\0{code}");
    let mut id = [0u8; 16];
    id.copy_from_slice(&secure::sha256(input.as_bytes())[..16]);
    id[6] = (id[6] & 0x0f) | 0x80; // version 8
    id[8] = (id[8] & 0x3f) | 0x80; // RFC 4122 variant
    id
}

// ---------------------------------------------------------------------------
// Checks shared by patients and treatments

fn required(text: &str, max: usize, missing: &str) -> Result<String, Message> {
    let text = text.trim();
    if text.is_empty() {
        return Err(err(missing));
    }
    optional(text, max)
}

fn optional(text: &str, max: usize) -> Result<String, Message> {
    let text = text.trim();
    if text.chars().count() > max {
        return Err(err("patients.errors.tooLong").with("max", max));
    }
    Ok(text.to_owned())
}

/// Empty, or 7–15 digits optionally starting with '+', stored without spaces or dashes.
fn check_phone(phone: &str, invalid: &'static str) -> Result<String, Message> {
    let phone: String = latin_digits(phone).chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    let digits = phone.strip_prefix('+').unwrap_or(&phone);
    if phone.is_empty() || ((7..=15).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit())) {
        Ok(phone)
    } else {
        Err(err(invalid))
    }
}

/// Empty, or an email address the server takes (Patient.email in
/// dental-server/proto/dental/v1/patient.proto). Checked here, a little more
/// strictly than the server, because one address it refuses would fail every
/// push of the clinic's changes.
fn check_email(email: &str) -> Result<String, Message> {
    let email = email.trim();
    if email.is_empty() || is_email(email) {
        Ok(email.to_owned())
    } else {
        Err(err("patients.errors.invalidEmail"))
    }
}

/// A plain address such as name@example.com: at most 254 characters; a local part
/// of up to 64 of the usual characters, without leading, trailing or double dots;
/// and a domain of at least two dot-separated labels (letters, digits and inner
/// hyphens, up to 63 each), whose last one is not all digits.
fn is_email(email: &str) -> bool {
    const LOCAL_SYMBOLS: &str = ".!#$%&'*+/=?^_`{|}~-";
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let local_ok = (1..=64).contains(&local.len())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local.chars().all(|c| c.is_ascii_alphanumeric() || LOCAL_SYMBOLS.contains(c));
    let labels: Vec<&str> = domain.split('.').collect();
    let domain_ok = labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
        && !labels.last().is_some_and(|tld| tld.chars().all(|c| c.is_ascii_digit()));
    email.len() <= 254 && local_ok && domain_ok
}

/// A Gregorian "YYYY-MM-DD" that exists, or empty.
pub fn check_date(date: &str) -> Result<String, Message> {
    let date = latin_digits(date.trim());
    if date.is_empty() {
        return Ok(date);
    }
    let parts: Vec<u32> = date.split('-').filter_map(|p| p.parse().ok()).collect();
    let shaped = date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-';
    let valid = shaped
        && parts.len() == 3
        && (1..=12).contains(&parts[1])
        && (1..=days_in_month(parts[0], parts[1])).contains(&parts[2]);
    if valid {
        Ok(date)
    } else {
        Err(err("patients.errors.invalidBirthDate"))
    }
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err(not_found))
}

/// The next `updated_at` of a record: now, but always later than its previous one,
/// so the change wins over what it replaces and an edit during a sync is noticed.
pub(crate) fn next_update(previous: Option<i64>, now: i64) -> i64 {
    previous.map_or(now, |previous| now.max(previous + 1))
}

/// `sync_state` after a local change: a record the server never stored stays new.
pub(crate) const CHANGED_STATE: &str = "CASE sync_state WHEN 'new' THEN 'new' ELSE 'changed' END";

// ---------------------------------------------------------------------------
// Patients

/// The blood types a patient may have, as stored and sent to the frontend, with
/// their value on the server (Patient.blood_type in dental-server/proto/dental/v1/patient.proto).
const BLOOD_TYPES: [(&str, proto::BloodType); 8] = [
    ("aPositive", proto::BloodType::APositive),
    ("aNegative", proto::BloodType::ANegative),
    ("bPositive", proto::BloodType::BPositive),
    ("bNegative", proto::BloodType::BNegative),
    ("abPositive", proto::BloodType::AbPositive),
    ("abNegative", proto::BloodType::AbNegative),
    ("oPositive", proto::BloodType::OPositive),
    ("oNegative", proto::BloodType::ONegative),
];

/// A stored blood type ("" for none) as the server takes it.
pub fn blood_type_to_proto(blood_type: &str) -> proto::BloodType {
    BLOOD_TYPES.iter().find(|(name, _)| *name == blood_type).map_or(proto::BloodType::Unspecified, |(_, value)| *value)
}

/// A blood type from the server as stored: "" if not given or unknown.
pub fn blood_type_from_proto(value: i32) -> &'static str {
    BLOOD_TYPES.iter().find(|(_, known)| *known as i32 == value).map_or("", |(name, _)| *name)
}

fn check_blood_type(blood_type: &str) -> Result<String, Message> {
    let blood_type = blood_type.trim();
    if blood_type.is_empty() || BLOOD_TYPES.iter().any(|(name, _)| *name == blood_type) {
        Ok(blood_type.to_owned())
    } else {
        Err(err("patients.errors.invalidBloodType"))
    }
}

/// A patient as typed in a form.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatientInput {
    /// The identification code.
    pub identity: String,
    pub first_name: String,
    pub last_name: String,
    /// Optional; empty for none.
    #[serde(default)]
    pub father_name: String,
    /// Optional name of the supplementary insurance; empty for none.
    #[serde(default)]
    pub supplementary_insurance: String,
    #[serde(default)]
    pub birth_date: String,
    /// "", "male" or "female".
    #[serde(default)]
    pub gender: String,
    /// One of BLOOD_TYPES, or empty for none.
    #[serde(default)]
    pub blood_type: String,
    #[serde(default)]
    pub phone: String,
    /// Optional landline (fixed-line) phone; empty for none.
    #[serde(default)]
    pub landline: String,
    /// Optional; empty for none.
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub medical_notes: String,
}

/// A patient as stored, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatientRecord {
    /// 32 hex digits.
    pub id: String,
    pub identity: String,
    pub first_name: String,
    pub last_name: String,
    /// Empty for none.
    pub father_name: String,
    /// Empty for none.
    pub supplementary_insurance: String,
    pub birth_date: String,
    pub gender: String,
    /// Empty for none.
    pub blood_type: String,
    pub phone: String,
    /// Empty for none.
    pub landline: String,
    /// Empty for none.
    pub email: String,
    pub address: String,
    pub medical_notes: String,
    /// Unix milliseconds.
    pub created_at: i64,
    pub updated_at: i64,
    /// "new", "changed", "synced" or "rejected" (see localdb.rs).
    pub sync_state: String,
    /// This computer's own number for the patient (`number_new_files`); never sent.
    pub file_number: i64,
}

const PATIENT_COLUMNS: &str = "id, identity, first_name, last_name, birth_date, gender, phone, address, medical_notes, \
     created_at, updated_at, sync_state, email, blood_type, landline, file_number, father_name, \
     supplementary_insurance";

fn patient_from_row(row: &Row) -> rusqlite::Result<PatientRecord> {
    Ok(PatientRecord {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        identity: row.get(1)?,
        first_name: row.get(2)?,
        last_name: row.get(3)?,
        birth_date: row.get(4)?,
        gender: row.get(5)?,
        phone: row.get(6)?,
        address: row.get(7)?,
        medical_notes: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
        sync_state: row.get(11)?,
        email: row.get(12)?,
        blood_type: row.get(13)?,
        landline: row.get(14)?,
        file_number: row.get(15)?,
        father_name: row.get(16)?,
        supplementary_insurance: row.get(17)?,
    })
}

/// The file number of the first patient added to this computer.
const FIRST_FILE_NUMBER: i64 = 1001;

/// Gives every patient without a file number the next ones, in the order they
/// were added to this computer, whether here or pulled from the server.
pub fn number_new_files(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE patients SET file_number = numbered.file_number
         FROM (SELECT id, (SELECT coalesce(max(file_number), ?1 - 1) FROM patients)
                   + row_number() OVER (ORDER BY created_at, rowid) AS file_number
               FROM patients WHERE file_number IS NULL) AS numbered
         WHERE patients.id = numbered.id",
        [FIRST_FILE_NUMBER],
    )?;
    Ok(())
}

/// After a backup is merged in (backup.rs): a merged patient whose file number
/// was already taken here gets a new one; the patients already here keep theirs.
pub fn renumber_merged_files(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE patients SET file_number = NULL WHERE EXISTS (
            SELECT 1 FROM patients kept WHERE kept.file_number = patients.file_number AND kept.rowid < patients.rowid)",
        [],
    )?;
    number_new_files(db)
}

/// A checked PatientInput, ready to store.
struct CheckedPatient {
    id: [u8; 16],
    code: String,
    first_name: String,
    last_name: String,
    father_name: String,
    supplementary_insurance: String,
    birth_date: String,
    gender: String,
    blood_type: String,
    phone: String,
    landline: String,
    email: String,
    address: String,
    medical_notes: String,
}

fn check_patient(input: &PatientInput) -> Result<CheckedPatient, Message> {
    let code = person::normalize(&input.identity)?;
    let gender = match input.gender.trim() {
        g @ ("" | "male" | "female") => g.to_owned(),
        _ => return Err(err("patients.errors.invalidGender")),
    };
    Ok(CheckedPatient {
        id: patient_id(&code),
        code,
        first_name: required(&input.first_name, MAX_NAME_CHARS, "patients.errors.nameRequired")?,
        last_name: required(&input.last_name, MAX_NAME_CHARS, "patients.errors.nameRequired")?,
        father_name: optional(&input.father_name, MAX_NAME_CHARS)?,
        supplementary_insurance: optional(&input.supplementary_insurance, MAX_NAME_CHARS)?,
        birth_date: check_date(&input.birth_date)?,
        gender,
        blood_type: check_blood_type(&input.blood_type)?,
        phone: check_phone(&input.phone, "patients.errors.invalidPhone")?,
        landline: check_phone(&input.landline, "patients.errors.invalidLandline")?,
        email: check_email(&input.email)?,
        address: optional(&input.address, MAX_ADDRESS_CHARS)?,
        medical_notes: optional(&input.medical_notes, MAX_NOTES_CHARS)?,
    })
}

pub fn get_patient(db: &Connection, id: &[u8]) -> Result<Option<PatientRecord>, Message> {
    db.query_row(&format!("SELECT {PATIENT_COLUMNS} FROM patients WHERE id = ?1"), [id], patient_from_row)
        .optional()
        .map_err(internal)
}

/// Whether `save_patient` would add a patient rather than change one already here.
pub fn is_new_patient(db: &Connection, id: Option<&str>, input: &PatientInput) -> Result<bool, Message> {
    Ok(id.is_none() && get_patient(db, &check_patient(input)?.id)?.is_none())
}

/// Saves a patient and marks the change for syncing.
///
/// - Without `id`: adds the patient, or, if someone with the same identity is
///   already here, updates them (the same person is never stored twice).
/// - With `id` (hex): updates that patient. Their identity may change only while
///   the server has never stored them (a typo caught early); the patient then gets
///   the id of the new identity, and their treatments, medical alerts, teeth, appointments
///   and payments follow.
pub fn save_patient(db: &Connection, id: Option<&str>, input: &PatientInput, now: i64) -> Result<PatientRecord, Message> {
    let patient = check_patient(input)?;
    let tx = db.unchecked_transaction().map_err(internal)?;

    let target = match id {
        None => patient.id,
        Some(hex_id) => {
            let current = parse_id(hex_id, "patients.errors.notFound")?;
            let existing = get_patient(&tx, &current)?.ok_or_else(|| err("patients.errors.notFound"))?;
            if current != patient.id {
                // A new identity: only for patients the server does not know yet.
                if existing.sync_state != SYNC_NEW && existing.sync_state != SYNC_REJECTED {
                    return Err(err("patients.errors.identityLocked"));
                }
                // An alert pulled from the server has no recorder: the server knows this patient after all. Sent again
                // under the new id, such an alert would make it refuse every push of the clinic.
                let pulled: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM medical_alerts WHERE patient_id = ?1 AND length(recorded_by) = 0)",
                        [current],
                        |row| row.get(0),
                    )
                    .map_err(internal)?;
                if pulled {
                    return Err(err("patients.errors.identityLocked"));
                }
                if get_patient(&tx, &patient.id)?.is_some() {
                    return Err(err("patients.errors.identityTaken"));
                }
                tx.execute("UPDATE patients SET id = ?2, sync_state = 'new' WHERE id = ?1", params![current, patient.id])
                    .map_err(internal)?;
                for table in ["treatments", "appointments"] {
                    tx.execute(
                        &format!(
                            "UPDATE {table} SET patient_id = ?2, updated_at = max(?3, updated_at + 1), sync_state = {CHANGED_STATE}
                             WHERE patient_id = ?1"
                        ),
                        params![current, patient.id, now],
                    )
                    .map_err(internal)?;
                }
                // Every version, as recorded (medical_alerts.rs): the server has none of them under this patient.
                tx.execute(
                    "UPDATE medical_alerts SET patient_id = ?2, sync_state = 'new' WHERE patient_id = ?1",
                    params![current, patient.id],
                )
                .map_err(internal)?;
                teeth::move_to_patient(&tx, &current, &patient.id).map_err(internal)?;
                // Local only (payments.rs): nothing to sync.
                tx.execute("UPDATE patient_payments SET patient_id = ?2 WHERE patient_id = ?1", params![current, patient.id])
                    .map_err(internal)?;
                // The assistant's log too (assistant_history.rs), or its rows lose their patient.
                tx.execute("UPDATE ai_actions SET patient_id = ?2 WHERE patient_id = ?1", params![current, patient.id])
                    .map_err(internal)?;
                // And the cards in the assistant's conversations.
                tx.execute("UPDATE ai_messages SET patient_id = ?2 WHERE patient_id = ?1", params![current, patient.id])
                    .map_err(internal)?;
            }
            patient.id
        }
    };

    let previous: Option<i64> = tx
        .query_row("SELECT updated_at FROM patients WHERE id = ?1", [target], |row| row.get(0))
        .optional()
        .map_err(internal)?;
    let updated_at = next_update(previous, now);
    let values = params![
        target,
        patient.code,
        patient.first_name,
        patient.last_name,
        patient.birth_date,
        patient.gender,
        patient.phone,
        patient.address,
        patient.medical_notes,
        updated_at,
        patient.email,
        patient.blood_type,
        patient.landline,
        patient.father_name,
        patient.supplementary_insurance,
    ];
    if previous.is_some() {
        // A patient the server refused was never stored there: still new.
        tx.execute(
            "UPDATE patients SET identity = ?2, first_name = ?3, last_name = ?4, birth_date = ?5, gender = ?6,
                phone = ?7, address = ?8, medical_notes = ?9, updated_at = ?10, email = ?11, blood_type = ?12,
                landline = ?13, father_name = ?14, supplementary_insurance = ?15,
                sync_state = CASE sync_state WHEN 'new' THEN 'new' WHEN 'rejected' THEN 'new' ELSE 'changed' END
             WHERE id = ?1",
            values,
        )
    } else {
        tx.execute(
            "INSERT INTO patients (id, identity, first_name, last_name, birth_date, gender, phone, address,
                medical_notes, updated_at, created_at, sync_state, email, blood_type, landline, father_name,
                supplementary_insurance)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, 'new', ?11, ?12, ?13, ?14, ?15)",
            values,
        )
    }
    .map_err(internal)?;
    number_new_files(&tx).map_err(internal)?;

    let saved = get_patient(&tx, &target)?.ok_or_else(|| internal("saved patient not found"))?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// A patient in the list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedPatient {
    #[serde(flatten)]
    pub patient: PatientRecord,
    /// Their earliest appointment on the day asked for (unix milliseconds), if any.
    pub appointment_at: Option<i64>,
    /// Whether they owe the clinic something: set by payments::mark_debtors only.
    pub owes: bool,
}

/// One page of the patient list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatientPage {
    pub patients: Vec<ListedPatient>,
    /// Matching patients on every page.
    pub total: i64,
    pub page_size: i64,
    /// Nobody matches the query: these have a name similar to it.
    pub similar: bool,
}

/// A LIKE pattern (with ESCAPE '\') for text that contains `text`.
pub fn contains_pattern(text: &str) -> String {
    format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

/// Page `page` (paging.rs) of the patients whose name ("first last"),
/// identification code, phone or landline contains `query`, or whose file number
/// is `query` (all if empty), or if there are none, whose name is similar to it: first those with an appointment during `day` (unix
/// milliseconds), by its time, then the others, by name.
/// Codes and phones are stored without spaces or dashes, so they are compared to
/// the query without those too: "0912 123" finds 09121234567.
pub fn list_patients(
    db: &Connection,
    query: &str,
    page: u32,
    page_size: u32,
    day: Option<Range<i64>>,
) -> Result<PatientPage, Message> {
    let query = latin_digits(query.trim());
    let compact: String = query.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    let (pattern, compact_pattern) = (contains_pattern(&query), contains_pattern(&compact));
    let filter = "WHERE ?1 = '%%'
        OR hex(id) IN (SELECT value FROM json_each(?8))
        OR (?2 <> '%%' AND (identity LIKE ?2 ESCAPE '\\' OR phone LIKE ?2 ESCAPE '\\'
            OR landline LIKE ?2 ESCAPE '\\'))
        OR CAST(file_number AS TEXT) = ?3";
    let none: Option<i64> = None;

    let count = |named: &str| -> Result<i64, Message> {
        db.query_row(
            &format!("SELECT count(*) FROM patients {filter}"),
            params![pattern, compact_pattern, query, none, none, none, none, named],
            |row| row.get(0),
        )
        .map_err(internal)
    };
    let mut named = name_matches(db, &query, contains_name)?;
    let mut total = count(&named)?;
    let mut similar = false;
    if total == 0 {
        named = name_matches(db, &query, name_match::similar)?;
        total = count(&named)?;
        similar = total > 0;
    }
    let (limit, offset) = paging::limits(page, page_size);
    // Without a day these are NULL, which no appointment matches.
    let (day_start, day_end) = day.map(|day| (day.start, day.end)).unzip();
    let mut statement = db
        .prepare(&format!(
            "SELECT {PATIENT_COLUMNS},
                (SELECT min(scheduled_at) FROM appointments
                 WHERE patient_id = patients.id AND deleted_at IS NULL
                    AND scheduled_at >= ?6 AND scheduled_at < ?7) AS appointment_at
             FROM patients {filter}
             ORDER BY appointment_at NULLS LAST, last_name, first_name, id LIMIT ?4 OFFSET ?5"
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map(params![pattern, compact_pattern, query, limit, offset, day_start, day_end, named], |row| {
            Ok(ListedPatient { patient: patient_from_row(row)?, appointment_at: row.get("appointment_at")?, owes: false })
        })
        .map_err(internal)?;
    let patients = rows.collect::<rusqlite::Result<_>>().map_err(internal)?;
    Ok(PatientPage { patients, total, page_size: limit, similar })
}

/// Whether `name` contains `query` (both a `search_key`), or its compact form the compact query.
fn contains_name(query: &str, name: &str) -> bool {
    name.contains(query) || person::compact(name).contains(&person::compact(query))
}

/// The patients whose folded "first last" `matches` the folded `query` (FR-18: the same folding
/// as the assistant's search), as a JSON array of upper-case hex ids for `json_each`. Names are
/// folded in memory: there is no SQL function for it (db-design Q11).
fn name_matches(db: &Connection, query: &str, matches: fn(&str, &str) -> bool) -> Result<String, Message> {
    let key = person::search_key(query);
    if key.is_empty() {
        return Ok("[]".into());
    }
    let mut statement = db.prepare("SELECT id, first_name, last_name FROM patients").map_err(internal)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
        .map_err(internal)?;
    let mut ids = Vec::new();
    for row in rows {
        let (id, first, last) = row.map_err(internal)?;
        let name = person::search_key(&format!("{first} {last}"));
        if matches(&key, &name) {
            ids.push(hex::encode_upper(id));
        }
    }
    serde_json::to_string(&ids).map_err(internal)
}

// ---------------------------------------------------------------------------
// Treatments

/// A treatment as typed in a form.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreatmentInput {
    /// The patient (hex).
    pub patient_id: String,
    /// Server user id (hex) of who performed it, if given.
    #[serde(default)]
    pub performed_by: Option<String>,
    /// Unix milliseconds.
    pub performed_at: i64,
    /// The treatment type (hex): required, see treatment_types::check.
    #[serde(default)]
    pub treatment_type_id: Option<String>,
    #[serde(default)]
    pub tooth: String,
    /// Optional detail on top of the type.
    #[serde(default)]
    pub procedure: String,
    #[serde(default)]
    pub notes: String,
}

/// A treatment as stored, sent to the frontend. Deleted ones are not listed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreatmentRecord {
    pub id: String,
    pub patient_id: String,
    pub performed_by: Option<String>,
    pub performed_at: i64,
    pub tooth: String,
    pub procedure: String,
    pub notes: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub sync_state: String,
    /// Server user id (hex) of who recorded it; None if unknown (older treatments).
    pub recorded_by: Option<String>,
    /// The computer it was recorded on; empty if unknown.
    pub recorded_installation_name: String,
    /// The treatment type (hex); None on treatments recorded before types existed.
    pub treatment_type_id: Option<String>,
    /// The type's name; None without a type, or while the type has not been pulled yet.
    pub treatment_type_name: Option<String>,
    /// Why the server refused it (RejectedRecord.reason), while `sync_state` is "rejected".
    pub rejected_reason: String,
}

const TREATMENT_COLUMNS: &str = "t.id, t.patient_id, t.performed_by, t.performed_at, t.tooth, t.procedure, t.notes, \
     t.created_at, t.updated_at, t.sync_state, t.recorded_by, t.recorded_installation_name, t.treatment_type_id, tt.name, \
     t.rejected_reason";
/// Treatments `t`, with their type `tt` if it is here.
const TREATMENT_SOURCE: &str = "treatments t LEFT JOIN treatment_types tt ON tt.id = t.treatment_type_id";

fn treatment_from_row(row: &Row) -> rusqlite::Result<TreatmentRecord> {
    Ok(TreatmentRecord {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        patient_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
        performed_by: row.get::<_, Option<Vec<u8>>>(2)?.map(hex::encode),
        performed_at: row.get(3)?,
        tooth: row.get(4)?,
        procedure: row.get(5)?,
        notes: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        sync_state: row.get(9)?,
        recorded_by: row.get::<_, Option<Vec<u8>>>(10)?.map(hex::encode),
        recorded_installation_name: row.get(11)?,
        treatment_type_id: row.get::<_, Option<Vec<u8>>>(12)?.map(hex::encode),
        treatment_type_name: row.get(13)?,
        rejected_reason: row.get(14)?,
    })
}

/// Who records a new treatment, and on which computer: kept with it for good
/// (Treatment.recorded_by in dental-server/proto/dental/v1/patient.proto).
pub struct Recorder<'a> {
    /// Server user id (hex) of the user logged in.
    pub user_id: &'a str,
    /// This computer's name, until the server sends back the one it stored.
    pub computer_name: &'a str,
}

#[cfg(test)]
pub const TEST_RECORDER: Recorder<'static> =
    Recorder { user_id: "07070707070707070707070707070707", computer_name: "FRONT-DESK" };

fn get_treatment(db: &Connection, id: &[u8]) -> Result<Option<TreatmentRecord>, Message> {
    db.query_row(
        &format!("SELECT {TREATMENT_COLUMNS} FROM {TREATMENT_SOURCE} WHERE t.id = ?1 AND t.deleted_at IS NULL"),
        [id],
        treatment_from_row,
    )
    .optional()
    .map_err(internal)
}

/// Saves a treatment (new without `id`, recorded by `recorder`) and marks the
/// change for syncing. A change keeps who recorded it, and where.
pub fn save_treatment(
    db: &Connection,
    id: Option<&str>,
    input: &TreatmentInput,
    recorder: &Recorder,
    now: i64,
) -> Result<TreatmentRecord, Message> {
    let tx = db.unchecked_transaction().map_err(internal)?;
    let saved = write_treatment(&tx, id, input, recorder, now)?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// `save_treatment` inside the caller's transaction (closeout.rs): checks and writes, without committing.
pub(crate) fn write_treatment(
    db: &Connection,
    id: Option<&str>,
    input: &TreatmentInput,
    recorder: &Recorder,
    now: i64,
) -> Result<TreatmentRecord, Message> {
    let patient = parse_id(&input.patient_id, "patients.errors.notFound")?;
    if get_patient(db, &patient)?.is_none() {
        return Err(err("patients.errors.notFound"));
    }
    let performed_by = match input.performed_by.as_deref().map(str::trim) {
        None | Some("") => return Err(err("treatments.errors.performerRequired")),
        Some(hex_id) => parse_id(hex_id, "treatments.errors.invalidPerformer")?,
    };
    let procedure = optional(&input.procedure, MAX_PROCEDURE_CHARS)?;
    let tooth = optional(&input.tooth, MAX_TOOTH_CHARS)?;
    let notes = optional(&input.notes, MAX_NOTES_CHARS)?;
    if input.performed_at <= 0 {
        return Err(err("treatments.errors.invalidDate"));
    }

    let target = match id {
        None => *secure::random_bytes::<16>(),
        Some(hex_id) => parse_id(hex_id, "treatments.errors.notFound")?,
    };
    // Its last change and its type.
    let previous: Option<(i64, Option<Vec<u8>>)> = if id.is_some() {
        Some(
            db.query_row(
                "SELECT updated_at, treatment_type_id FROM treatments WHERE id = ?1 AND deleted_at IS NULL",
                [target],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(internal)?
            .ok_or_else(|| err("treatments.errors.notFound"))?,
        )
    } else {
        None
    };
    let kept_type = previous.as_ref().and_then(|(_, kept)| kept.as_deref());
    let treatment_type = treatment_types::check(db, input.treatment_type_id.as_deref(), kept_type)?;
    let updated_at = next_update(previous.as_ref().map(|(at, _)| *at), now);
    let values = params![target, patient, performed_by, input.performed_at, tooth, procedure, notes, updated_at, treatment_type];
    if previous.is_some() {
        db.execute(
            &format!(
                "UPDATE treatments SET patient_id = ?2, performed_by = ?3, performed_at = ?4, tooth = ?5,
                    procedure = ?6, notes = ?7, updated_at = ?8, treatment_type_id = ?9, sync_state = {CHANGED_STATE}
                 WHERE id = ?1"
            ),
            values,
        )
    } else {
        let recorded_by = parse_id(recorder.user_id, "errors.unknown")?;
        db.execute(
            "INSERT INTO treatments (id, patient_id, performed_by, performed_at, tooth, procedure, notes,
                updated_at, created_at, sync_state, recorded_by, recorded_installation_name, treatment_type_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, 'new', ?9, ?10, ?11)",
            params![
                target,
                patient,
                performed_by,
                input.performed_at,
                tooth,
                procedure,
                notes,
                updated_at,
                recorded_by,
                recorder.computer_name,
                treatment_type
            ],
        )
    }
    .map_err(internal)?;

    let saved = get_treatment(db, &target)?.ok_or_else(|| internal("saved treatment not found"))?;
    Ok(saved)
}

/// Deletes a treatment. It stays as a tombstone, so the deletion reaches the
/// server and the clinic's other installations.
pub fn delete_treatment(db: &Connection, id: &str, now: i64) -> Result<(), Message> {
    let id = parse_id(id, "treatments.errors.notFound")?;
    let changed = db
        .execute(
            &format!(
                "UPDATE treatments SET deleted_at = ?2, updated_at = max(?2, updated_at + 1), sync_state = {CHANGED_STATE}
                 WHERE id = ?1 AND deleted_at IS NULL"
            ),
            params![id, now],
        )
        .map_err(internal)?;
    if changed == 0 {
        return Err(err("treatments.errors.notFound"));
    }
    Ok(())
}

/// A patient's treatments in this clinic, newest first.
pub fn list_treatments(db: &Connection, patient_id: &str) -> Result<Vec<TreatmentRecord>, Message> {
    let patient = parse_id(patient_id, "patients.errors.notFound")?;
    let mut statement = db
        .prepare(&format!(
            "SELECT {TREATMENT_COLUMNS} FROM {TREATMENT_SOURCE} WHERE t.patient_id = ?1 AND t.deleted_at IS NULL
             ORDER BY t.performed_at DESC"
        ))
        .map_err(internal)?;
    let rows = statement.query_map([patient], treatment_from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

// ---------------------------------------------------------------------------
// History across clinics (from the server, never stored here)

/// A patient's history in every clinic, sent to the frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatientHistory {
    pub identity: String,
    pub first_name: String,
    pub last_name: String,
    pub father_name: String,
    pub supplementary_insurance: String,
    pub birth_date: String,
    pub gender: String,
    pub blood_type: String,
    pub phone: String,
    pub landline: String,
    pub email: String,
    pub address: String,
    pub medical_notes: String,
    /// Newest first.
    pub treatments: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// The treatment's id (hex), as in TreatmentRecord.
    pub id: String,
    /// Recorded by this clinic: it is in the local database, even if deleted here and not synced yet.
    pub this_clinic: bool,
    /// Unix milliseconds.
    pub performed_at: i64,
    pub tooth: String,
    /// Empty if it has no type (recorded before types existed).
    pub treatment_type_name: String,
    pub procedure: String,
    pub notes: String,
    pub clinic_name: String,
    pub clinic_city: String,
    /// Empty if not given.
    pub performed_by_name: String,
}

fn millis(timestamp: &Option<prost_types::Timestamp>) -> i64 {
    timestamp.as_ref().map_or(0, |t| t.seconds * 1000 + i64::from(t.nanos) / 1_000_000)
}

pub fn history_from_proto(db: &Connection, response: crate::proto::GetPatientHistoryResponse) -> Result<PatientHistory, Message> {
    let patient = response.patient.unwrap_or_default();
    let identity = patient.identity.unwrap_or_default();
    let mut local = db.prepare_cached("SELECT 1 FROM treatments WHERE id = ?1").map_err(internal)?;
    Ok(PatientHistory {
        identity: identity.number,
        first_name: patient.first_name,
        last_name: patient.last_name,
        father_name: patient.father_name,
        supplementary_insurance: patient.supplementary_insurance,
        birth_date: patient.birth_date,
        gender: match crate::proto::Gender::try_from(patient.gender) {
            Ok(crate::proto::Gender::Male) => "male".to_owned(),
            Ok(crate::proto::Gender::Female) => "female".to_owned(),
            _ => String::new(),
        },
        blood_type: blood_type_from_proto(patient.blood_type).to_owned(),
        phone: patient.phone,
        landline: patient.landline,
        email: patient.email,
        address: patient.address,
        medical_notes: patient.medical_notes,
        treatments: response
            .treatments
            .into_iter()
            .map(|entry| {
                let treatment = entry.treatment.unwrap_or_default();
                Ok(HistoryEntry {
                    this_clinic: local.exists([&treatment.id]).map_err(internal)?,
                    id: hex::encode(&treatment.id),
                    performed_at: millis(&treatment.performed_at),
                    tooth: treatment.tooth,
                    treatment_type_name: entry.treatment_type_name,
                    procedure: treatment.procedure,
                    notes: treatment.notes,
                    clinic_name: entry.clinic_name,
                    clinic_city: entry.clinic_city,
                    performed_by_name: entry.performed_by_name,
                })
            })
            .collect::<Result<_, Message>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appointments::{self, AppointmentInput};
    use crate::assistant_history::{self, ActionRow};
    use crate::localdb::{self, SYNC_CHANGED};

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-patients-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[3u8; 32]).unwrap()
    }

    fn input(code: &str) -> PatientInput {
        PatientInput {
            identity: code.into(),
            first_name: " Sara ".into(),
            last_name: "Ahmadi".into(),
            birth_date: "1990-02-28".into(),
            gender: "female".into(),
            blood_type: "oNegative".into(),
            phone: "0912 123 4567".into(),
            landline: "021-8888 7777".into(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            email: " sara@example.com ".into(),
            address: String::new(),
            medical_notes: "Penicillin allergy".into(),
        }
    }

    const SARA: &str = "0012345679";
    const OTHER: &str = "1234567891";

    /// The server derives the same id (dental-server/internal/service/sync.go, patientID).
    #[test]
    fn patient_id_is_stable_and_versioned() {
        let id = patient_id(SARA);
        assert_eq!(id, patient_id(SARA));
        assert_ne!(id, patient_id(OTHER));
        assert_eq!(id[6] >> 4, 8, "UUID version 8");
        assert_eq!(id[8] >> 6, 0b10, "RFC 4122 variant");
        let expected = secure::sha256(b"dental/patient/v2\x000012345679");
        assert_eq!(id[..6], expected[..6]);
    }

    /// The same value as dental-server's TestPatientID: both sides must agree.
    #[test]
    fn patient_id_matches_the_server() {
        assert_eq!(hex::encode(patient_id(SARA)), "3cc05a27428a8621a9efab0ad5d2b80a");
    }

    #[test]
    fn save_normalizes_and_marks_for_sync() {
        let db = database("save");
        let mut persian = input("۰۰۱۲۳۴۵۶۷۹");
        persian.phone = "۰۹۱۲-۱۲۳-۴۵۶۷".into();
        let saved = save_patient(&db, None, &persian, 1000).unwrap();
        assert_eq!(saved.identity, SARA);
        assert_eq!(saved.first_name, "Sara");
        assert_eq!(saved.phone, "09121234567");
        assert_eq!(saved.landline, "02188887777", "without spaces or dashes");
        assert_eq!(saved.email, "sara@example.com", "trimmed");
        assert_eq!(saved.blood_type, "oNegative");
        assert_eq!(saved.sync_state, SYNC_NEW);
        assert_eq!(saved.id, hex::encode(patient_id(SARA)));

        // The same person added again is the same record, updated.
        let mut again = input(SARA);
        again.first_name = "Sarah".into();
        let updated = save_patient(&db, None, &again, 1000).unwrap();
        assert_eq!(updated.id, saved.id);
        assert_eq!(updated.first_name, "Sarah");
        assert_eq!(updated.updated_at, 1001, "a change in the same millisecond still moves forward");
        assert_eq!(list_patients(&db, "", 1, 0, None).unwrap().total, 1);

        // Once the server has it, a change waits to be sent.
        db.execute("UPDATE patients SET sync_state = 'synced'", []).unwrap();
        let changed = save_patient(&db, Some(&saved.id), &input(SARA), 2000).unwrap();
        assert_eq!(changed.sync_state, SYNC_CHANGED);
    }

    #[test]
    fn checks_input() {
        let db = database("checks");
        let key = |input: &PatientInput| save_patient(&db, None, input, 1).unwrap_err().key;
        assert_eq!(key(&input("AB12")), "person.errors.invalidIdentityCode");
        let saved = save_patient(&db, None, &input("ab-12345"), 1).unwrap();
        assert_eq!(saved.identity, "AB12345");

        let mut bad = input(SARA);
        bad.first_name = "  ".into();
        assert_eq!(key(&bad), "patients.errors.nameRequired");
        let mut bad = input(SARA);
        bad.birth_date = "1990-02-30".into();
        assert_eq!(key(&bad), "patients.errors.invalidBirthDate");
        let mut bad = input(SARA);
        bad.phone = "12".into();
        assert_eq!(key(&bad), "patients.errors.invalidPhone");
        let mut bad = input(SARA);
        bad.landline = "021 abc".into();
        assert_eq!(key(&bad), "patients.errors.invalidLandline");
        let mut bad = input(SARA);
        bad.blood_type = "O-".into();
        assert_eq!(key(&bad), "patients.errors.invalidBloodType");
        for email in ["sara", "sara@", "@example.com", "sara@example", "sara..a@example.com", "sara@-example.com", "sara@example.123", "sara example@example.com"] {
            let mut bad = input(SARA);
            bad.email = email.into();
            assert_eq!(key(&bad), "patients.errors.invalidEmail", "{email}");
        }
    }

    #[test]
    fn lists_pages_searched_by_name_code_or_phone() {
        let db = database("list");
        // 25 patients, "Patient 01" to "Patient 25"; the last one has a phone of its own.
        for n in 1..=25 {
            let mut patient = input(&format!("CODE{n:04}"));
            patient.first_name = "Patient".into();
            patient.last_name = format!("{n:02}");
            if n == 25 {
                patient.phone = "0935 777 8899".into();
            }
            if n == 24 {
                patient.landline = "031 3333 4444".into();
            }
            save_patient(&db, None, &patient, 1).unwrap();
        }
        let names = |page: &PatientPage| page.patients.iter().map(|p| p.patient.last_name.clone()).collect::<Vec<_>>();

        // By name, a page at a time, with the total on every page.
        let first = list_patients(&db, "", 0, 0, None).unwrap();
        assert_eq!((first.total, first.patients.len()), (25, 20));
        assert_eq!(first.patients[0].patient.last_name, "01");
        let second = list_patients(&db, "", 2, 0, None).unwrap();
        assert_eq!(second.total, 25);
        assert_eq!(names(&second), ["21", "22", "23", "24", "25"]);
        assert!(list_patients(&db, "", 3, 0, None).unwrap().patients.is_empty());

        let count = |query: &str| list_patients(&db, query, 1, 0, None).unwrap().total;
        assert_eq!(count("  patient 07 "), 1, "full name, any case");
        assert_eq!(count("code0012"), 1, "identification code");
        assert_eq!(count("CODE-001"), 10, "code as typed, with a dash");
        assert_eq!(count("۰۹۳۵ ۷۷۷"), 1, "phone in Persian digits, with spaces");
        assert_eq!(count("031-3333"), 1, "landline");
        assert_eq!(count("0912"), 24);
        assert_eq!(count("%"), 0);
        assert_eq!(count(" - "), 0, "only spaces and dashes match no code or phone");
    }

    /// FR-18: the page search folds names as the assistant does; `json_each` is in the bundled SQLCipher.
    #[test]
    fn name_search_folds_spelling_variants() {
        let db = database("fold");
        let json_each: i64 = db.query_row("SELECT count(*) FROM json_each('[\"A\",\"B\"]')", [], |row| row.get(0)).unwrap();
        assert_eq!(json_each, 2);
        let mut patient = input("CODE0001");
        patient.first_name = "علی".into();
        patient.last_name = "عبدالله‌زاده".into();
        save_patient(&db, None, &patient, 1).unwrap();
        let count = |query: &str| list_patients(&db, query, 1, 0, None).unwrap().total;
        assert_eq!(count("علي"), 1, "Arabic yeh");
        assert_eq!(count("عبد الله"), 1, "compact form");
        assert_eq!(count("علی عبدالله"), 1, "first and last");
        assert_eq!(count("رضا"), 0);
    }

    #[test]
    fn similar_names_are_listed_only_if_nobody_matches() {
        let db = database("similar");
        let mut patient = input("CODE0001");
        (patient.first_name, patient.last_name) = ("محمد".into(), "بهاالدینی".into());
        save_patient(&db, None, &patient, 1).unwrap();
        let found = |query: &str| {
            let page = list_patients(&db, query, 1, 0, None).unwrap();
            (page.total, page.similar)
        };
        assert_eq!(found("بهادینی"), (1, true));
        assert_eq!(found("بهاالدینی"), (1, false));
        assert_eq!(found("کریمی"), (0, false));
        assert_eq!(found(""), (1, false));

        (patient.identity, patient.last_name) = ("CODE0002".into(), "بهادینی".into());
        save_patient(&db, None, &patient, 1).unwrap();
        assert_eq!(found("بهادینی"), (1, false), "the name as written alone");
    }

    #[test]
    fn lists_patients_with_an_appointment_that_day_first() {
        let db = database("list-day");
        let ids: Vec<String> = (1..=5)
            .map(|n| {
                let mut patient = input(&format!("CODE{n:04}"));
                patient.last_name = format!("{n:02}");
                save_patient(&db, None, &patient, 1).unwrap().id
            })
            .collect();
        let book = |n: usize, at: i64| {
            let appointment = AppointmentInput { patient_id: ids[n - 1].clone(), doctor_id: None, scheduled_at: at };
            appointments::save(&db, None, &appointment, &"07".repeat(16), 1).unwrap().id
        };
        let names = |query: &str, day: Option<Range<i64>>| {
            let page = list_patients(&db, query, 1, 0, day).unwrap();
            assert_eq!(page.total as usize, page.patients.len(), "nobody twice");
            page.patients.into_iter().map(|p| p.patient.last_name).collect::<Vec<_>>()
        };

        // The day is [1000, 2000): patient 4 comes first, though also booked later that day.
        book(4, 1900);
        book(4, 1000);
        book(3, 1500);
        // The next day, and a cancelled one: no appointment that day.
        book(5, 2000);
        appointments::delete(&db, &book(2, 1200), 2).unwrap();

        assert_eq!(names("", Some(1000..2000)), ["04", "03", "01", "02", "05"]);
        assert_eq!(names("code", Some(1000..2000)), ["04", "03", "01", "02", "05"], "searching too");
        assert_eq!(names("", None), ["01", "02", "03", "04", "05"], "by name without a day");

        let times: Vec<_> =
            list_patients(&db, "", 1, 0, Some(1000..2000)).unwrap().patients.iter().map(|p| p.appointment_at).collect();
        assert_eq!(times, [Some(1000), Some(1500), None, None, None], "the earliest that day");
    }

    #[test]
    fn file_numbers_count_up_from_1001_and_stay() {
        let db = database("file-numbers");
        let first = save_patient(&db, None, &input(SARA), 1).unwrap();
        let second = save_patient(&db, None, &input(OTHER), 2).unwrap();
        assert_eq!((first.file_number, second.file_number), (1001, 1002));

        // A change, even of the identity, keeps the number.
        let fixed = save_patient(&db, Some(&first.id), &input("AB12345"), 3).unwrap();
        assert_eq!(fixed.file_number, 1001);
        assert_eq!(list_patients(&db, " ۱۰۰۲ ", 1, 0, None).unwrap().patients[0].patient.id, second.id, "found by file number");
        assert_eq!(list_patients(&db, "100", 1, 0, None).unwrap().total, 0, "only by the whole number");

        // A merged patient whose number is already taken here gets the next one.
        db.execute("UPDATE patients SET file_number = 1001 WHERE id = ?1", [parse_id(&second.id, "x").unwrap()]).unwrap();
        renumber_merged_files(&db).unwrap();
        let number = |id: &str| get_patient(&db, &parse_id(id, "x").unwrap()).unwrap().unwrap().file_number;
        assert_eq!((number(&fixed.id), number(&second.id)), (1001, 1002));

        // Patients without numbers (as when the column was added) are numbered in the order they were added.
        db.execute("UPDATE patients SET file_number = NULL, created_at = -created_at", []).unwrap();
        number_new_files(&db).unwrap();
        assert_eq!((number(&second.id), number(&fixed.id)), (1001, 1002));
    }

    #[test]
    fn identity_changes_only_before_the_server_has_it() {
        let db = database("identity");
        let saved = save_patient(&db, None, &input(SARA), 1).unwrap();
        let treatment = TreatmentInput {
            patient_id: saved.id.clone(),
            treatment_type_id: Some(treatment_types::test_type(&db)),
            performed_by: Some(TEST_RECORDER.user_id.into()),
            performed_at: 5,
            tooth: "36".into(),
            procedure: "Filling".into(),
            notes: String::new(),
        };
        save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap();
        let action = ActionRow {
            turn: None,
            user_id: TEST_RECORDER.user_id,
            tool: assistant_history::UNDO,
            outcome: "succeeded",
            confirmed: true,
            patient_id: Some(patient_id(SARA)),
            appointment_id: None,
            scheduled_at: None,
            payment: None,
            clash_warning: false,
            check_not_run: false,
            missing_permission: "",
            origin: assistant_history::ORIGIN_DESKTOP,
        };
        assistant_history::record_action(&db, &action, 2).unwrap();

        // A typo fixed before syncing: new id, treatments and the assistant's log follow.
        let fixed = save_patient(&db, Some(&saved.id), &input(OTHER), 3).unwrap();
        assert_eq!(assistant_history::list_actions(&db, 1, true, false).unwrap()[0].file_number, Some(fixed.file_number));
        assert_eq!(fixed.id, hex::encode(patient_id(OTHER)));
        assert!(get_patient(&db, &parse_id(&saved.id, "x").unwrap()).unwrap().is_none());
        assert_eq!(list_treatments(&db, &fixed.id).unwrap().len(), 1);

        db.execute("UPDATE patients SET sync_state = 'synced'", []).unwrap();
        let error = save_patient(&db, Some(&fixed.id), &input(SARA), 4).unwrap_err();
        assert_eq!(error.key, "patients.errors.identityLocked");
    }

    /// A patient still 'new' here whose alert came from the server keeps the identity code, and nothing moves.
    #[test]
    fn identity_is_locked_by_an_alert_from_the_server() {
        let db = database("identity-pulled-alert");
        let saved = save_patient(&db, None, &input(SARA), 1).unwrap();
        db.execute(
            "INSERT INTO medical_alerts (id, entry_id, patient_id, category, severity, title, recorded_at, recorded_by, created_at, updated_at, sync_state)
             VALUES (x'01', x'01', ?1, 'allergy', 'critical', 'x', 1, x'', 1, 1, 'synced')",
            [patient_id(SARA)],
        )
        .unwrap();
        assert_eq!(save_patient(&db, Some(&saved.id), &input(OTHER), 2).unwrap_err().key, "patients.errors.identityLocked");
        let kept: i64 = db
            .query_row("SELECT count(*) FROM medical_alerts WHERE patient_id = ?1 AND sync_state = 'synced'", [patient_id(SARA)], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, 1);

        // One recorded here moves as before.
        db.execute("UPDATE medical_alerts SET recorded_by = zeroblob(16)", []).unwrap();
        save_patient(&db, Some(&saved.id), &input(OTHER), 3).unwrap();
    }

    /// Whatever table names a patient must follow a corrected identity code: read from the schema,
    /// so a new table cannot be forgotten in save_patient.
    #[test]
    fn every_table_with_a_patient_follows_a_corrected_identity() {
        let db = database("identity-tables");
        let saved = save_patient(&db, None, &input(SARA), 1).unwrap();
        let old = parse_id(&saved.id, "x").unwrap();
        let tables: Vec<String> = db
            .prepare(
                "SELECT m.name FROM sqlite_master m JOIN pragma_table_info(m.name) c
                 WHERE m.type = 'table' AND c.name = 'patient_id' ORDER BY m.name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            tables,
            ["ai_actions", "ai_messages", "appointments", "medical_alerts", "patient_payments", "patient_teeth", "treatments"],
            "a new table with a patient: move its rows in save_patient, then add it here"
        );
        for table in &tables {
            // Every column a row must have, with a value of its type.
            let columns: Vec<(String, String)> = db
                .prepare("SELECT name, type FROM pragma_table_info(?1) WHERE \"notnull\" = 1 AND dflt_value IS NULL AND name <> 'patient_id'")
                .unwrap()
                .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            let names: String = columns.iter().map(|(name, _)| format!(", {name}")).collect();
            let values: String = columns.iter().map(|(_, kind)| if kind == "BLOB" { ", x'01'" } else { ", 1" }).collect();
            db.execute(&format!("INSERT INTO {table} (patient_id{names}) VALUES (?1{values})"), [old]).unwrap();
        }

        save_patient(&db, Some(&saved.id), &input(OTHER), 2).unwrap();
        for table in &tables {
            let moved: i64 = db
                .query_row(&format!("SELECT count(*) FROM {table} WHERE patient_id = ?1"), [patient_id(OTHER)], |row| row.get(0))
                .unwrap();
            assert_eq!(moved, 1, "{table}");
        }
    }

    #[test]
    fn a_treatment_keeps_its_type_after_it_is_deactivated() {
        let db = database("inactive-type");
        let patient = save_patient(&db, None, &input(SARA), 1).unwrap();
        let mut treatment = TreatmentInput {
            patient_id: patient.id.clone(),
            treatment_type_id: Some(treatment_types::test_type(&db)),
            performed_by: Some(TEST_RECORDER.user_id.into()),
            performed_at: 10,
            tooth: String::new(),
            procedure: String::new(),
            notes: String::new(),
        };
        let saved = save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap();
        db.execute("UPDATE treatment_types SET active = 0", []).unwrap();

        treatment.notes = "Changed".into();
        save_treatment(&db, Some(&saved.id), &treatment, &TEST_RECORDER, 3).unwrap();
        assert_eq!(
            save_treatment(&db, None, &treatment, &TEST_RECORDER, 4).unwrap_err().key,
            "treatments.errors.inactiveType",
            "not for a new treatment"
        );
        treatment_types::insert_for_test(&db, [2; 16], "Amalgam filling", false);
        treatment.treatment_type_id = Some(hex::encode([2; 16]));
        assert_eq!(save_treatment(&db, Some(&saved.id), &treatment, &TEST_RECORDER, 5).unwrap_err().key, "treatments.errors.inactiveType");
    }

    #[test]
    fn treatments_are_deleted_as_tombstones() {
        let db = database("treatments");
        let patient = save_patient(&db, None, &input(SARA), 1).unwrap();
        let mut treatment = TreatmentInput {
            patient_id: patient.id.clone(),
            treatment_type_id: None,
            performed_by: None,
            performed_at: 10,
            tooth: "36".into(),
            procedure: " ".into(),
            notes: String::new(),
        };
        assert_eq!(save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap_err().key, "treatments.errors.performerRequired");
        treatment.performed_by = Some(hex::encode([7u8; 16]));
        assert_eq!(save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap_err().key, "treatments.errors.typeRequired");
        treatment.treatment_type_id = Some(treatment_types::test_type(&db));
        let saved = save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap();
        assert_eq!(saved.procedure, "", "the procedure is optional detail");
        assert_eq!((saved.treatment_type_id.as_deref(), saved.treatment_type_name.as_deref()), (treatment.treatment_type_id.as_deref(), Some("Filling")));
        assert_eq!(saved.performed_by, Some(hex::encode([7u8; 16])));
        assert_eq!(saved.recorded_by.as_deref(), Some(TEST_RECORDER.user_id));
        assert_eq!(saved.recorded_installation_name, "FRONT-DESK");

        // A change, by someone else on another computer, keeps who recorded it and where.
        treatment.notes = "Second visit".into();
        let elsewhere = Recorder { user_id: "08080808080808080808080808080808", computer_name: "ROOM-2" };
        let changed = save_treatment(&db, Some(&saved.id), &treatment, &elsewhere, 3).unwrap();
        assert_eq!(changed.recorded_by, saved.recorded_by);
        assert_eq!(changed.recorded_installation_name, "FRONT-DESK");

        db.execute("UPDATE treatments SET sync_state = 'synced'", []).unwrap();
        delete_treatment(&db, &saved.id, 4).unwrap();
        assert!(list_treatments(&db, &patient.id).unwrap().is_empty());
        let (state, deleted): (String, Option<i64>) = db
            .query_row("SELECT sync_state, deleted_at FROM treatments", [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        assert_eq!((state.as_str(), deleted), (SYNC_CHANGED, Some(4)));
        assert_eq!(delete_treatment(&db, &saved.id, 5).unwrap_err().key, "treatments.errors.notFound");
    }

    #[test]
    fn history_marks_this_clinics_treatments_even_when_deleted_here() {
        let db = database("history");
        let patient = save_patient(&db, None, &input(SARA), 1).unwrap();
        let treatment = TreatmentInput {
            patient_id: patient.id.clone(),
            treatment_type_id: Some(treatment_types::test_type(&db)),
            performed_by: Some(hex::encode([7u8; 16])),
            performed_at: 10,
            tooth: String::new(),
            procedure: "Cleaning".into(),
            notes: String::new(),
        };
        let kept = save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap();
        let deleted = save_treatment(&db, None, &treatment, &TEST_RECORDER, 2).unwrap();
        delete_treatment(&db, &deleted.id, 3).unwrap();

        let entry = |id: Vec<u8>| proto::TreatmentHistoryEntry {
            treatment: Some(proto::Treatment { id, ..Default::default() }),
            ..Default::default()
        };
        let other = [9u8; 16];
        let response = proto::GetPatientHistoryResponse {
            treatments: [hex::decode(&kept.id).unwrap(), hex::decode(&deleted.id).unwrap(), other.to_vec()]
                .into_iter()
                .map(entry)
                .collect(),
            ..Default::default()
        };
        let history = history_from_proto(&db, response).unwrap();
        let marks: Vec<_> = history.treatments.iter().map(|entry| (entry.id.as_str(), entry.this_clinic)).collect();
        let other = hex::encode(other);
        assert_eq!(marks, [(kept.id.as_str(), true), (deleted.id.as_str(), true), (other.as_str(), false)]);
    }
}

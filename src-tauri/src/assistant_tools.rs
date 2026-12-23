//! The tools «دندان هوشمند» may ask the app to run (spec "Phase 1 tools", SEC-AS-20).
//!
//! This list is the authority: each tool's app permission, assistant permission and
//! kind are compiled here, and nothing the server sends can lower them.
//! The server only holds the text the model reads (catalog `CATALOG_VERSION`), and the
//! desktop tells it which of these names the colleague may use now.
//!
//! Arguments are parsed strictly: unknown fields, wrong types, out-of-range values and
//! handles this conversation did not issue are refused before anything runs. Dates are
//! date parts (assistant_dates.rs), never timestamps.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::assistant_dates::DateParts;
use crate::message::Message;
use crate::roles;
use crate::secure;

/// The catalog version this build implements (contract section 1.4).
pub const CATALOG_VERSION: u32 = 1;
/// Largest arguments object accepted (contract: 16 KiB).
const MAX_ARGUMENTS_BYTES: usize = 16 * 1024;
/// Patient handles one conversation may hold (contract 1.5 g).
pub const HANDLE_LIMIT: usize = 50;
const HANDLE_BODY_LEN: usize = 10;
const HANDLE_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
const MIN_NAME_CHARS: usize = 2;
const MAX_NAME_CHARS: usize = 60;
const MAX_FILE_NUMBER: i64 = 99_999_999;
const MAX_CHOOSER_CANDIDATES: usize = 5;
pub const MAX_PATIENT_LIST_DAYS: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    SearchPatients,
    ChoosePatient,
    GetPatientDetails,
    ListDoctors,
    ListPatientAppointments,
    ListDayAppointments,
    CheckTime,
    CreateAppointment,
    UpdateAppointment,
    CancelAppointment,
}

/// What a call counts toward in the turn's caps (FR-45).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Read,
    Search,
    Write,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub tool: Tool,
    pub name: &'static str,
    /// The app permission the colleague needs for the same action without the assistant.
    pub app_permission: &'static str,
    pub ai_permission: &'static str,
    pub kind: Kind,
}

const fn spec(
    tool: Tool,
    name: &'static str,
    app_permission: &'static str,
    ai_permission: &'static str,
    kind: Kind,
) -> ToolSpec {
    ToolSpec { tool, name, app_permission, ai_permission, kind }
}

pub const TOOLS: &[ToolSpec] = &[
    spec(Tool::SearchPatients, "search_patients", roles::PATIENTS_VIEW, roles::AI_PATIENTS_SEARCH, Kind::Search),
    spec(Tool::ChoosePatient, "choose_patient", roles::PATIENTS_VIEW, roles::AI_PATIENTS_SEARCH, Kind::Read),
    spec(Tool::GetPatientDetails, "get_patient_details", roles::PATIENTS_VIEW, roles::AI_PATIENTS_SEARCH, Kind::Read),
    spec(Tool::ListDoctors, "list_doctors", roles::APPOINTMENTS_VIEW, roles::AI_APPOINTMENTS_VIEW, Kind::Search),
    spec(
        Tool::ListPatientAppointments,
        "list_patient_appointments",
        roles::APPOINTMENTS_VIEW,
        roles::AI_APPOINTMENTS_VIEW,
        Kind::Search,
    ),
    spec(
        Tool::ListDayAppointments,
        "list_day_appointments",
        roles::APPOINTMENTS_VIEW,
        roles::AI_APPOINTMENTS_VIEW,
        Kind::Search,
    ),
    spec(Tool::CheckTime, "check_time", roles::APPOINTMENTS_VIEW, roles::AI_APPOINTMENTS_VIEW, Kind::Read),
    spec(
        Tool::CreateAppointment,
        "create_appointment",
        roles::APPOINTMENTS_CREATE,
        roles::AI_APPOINTMENTS_CREATE,
        Kind::Write,
    ),
    spec(
        Tool::UpdateAppointment,
        "update_appointment",
        roles::APPOINTMENTS_EDIT,
        roles::AI_APPOINTMENTS_EDIT,
        Kind::Write,
    ),
    spec(
        Tool::CancelAppointment,
        "cancel_appointment",
        roles::APPOINTMENTS_CANCEL,
        roles::AI_APPOINTMENTS_CANCEL,
        Kind::Write,
    ),
];

pub fn find(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|spec| spec.name == name)
}

pub fn spec_of(tool: Tool) -> &'static ToolSpec {
    TOOLS.iter().find(|spec| spec.tool == tool).expect("every tool is in TOOLS")
}

/// The role's permissions read from the database now (FR-37, SEC-AS-3): `users.role`, then
/// that role. Never `SessionInfo.permissions`. A user no longer on this computer has none.
pub fn fresh_permissions(db: &Connection, user_id: &str) -> Result<Vec<String>, Message> {
    let Some(id) = hex::decode(user_id).ok() else {
        return Ok(Vec::new());
    };
    let role: Option<String> = db
        .query_row("SELECT role FROM users WHERE id = ?1", [id], |row| row.get(0))
        .optional()
        .map_err(|e| Message::error("errors.unknown", e))?;
    match role {
        Some(role) => roles::permissions_of(db, &role),
        None => Ok(Vec::new()),
    }
}

/// The first permission `spec` needs that `permissions` lacks: `ai.use`, its AI key, then its app key.
pub fn missing_permission(permissions: &[String], spec: &ToolSpec) -> Option<&'static str> {
    [roles::AI_USE, spec.ai_permission, spec.app_permission]
        .into_iter()
        .find(|needed| !permissions.iter().any(|p| p == needed))
}

/// The tools a colleague with `permissions` may use: offered at the start of a turn (FR-41).
pub fn allowed_tools(permissions: &[String]) -> Vec<&'static str> {
    TOOLS.iter().filter(|spec| missing_permission(permissions, spec).is_none()).map(|spec| spec.name).collect()
}

// ---------------------------------------------------------------------------
// Handles

/// What a handle stands for. Only Rust ever sees the ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    Patient([u8; 16]),
    Appointment([u8; 16]),
    Doctor([u8; 16]),
}

impl Target {
    fn prefix(self) -> &'static str {
        match self {
            Target::Patient(_) => "p_",
            Target::Appointment(_) => "a_",
            Target::Doctor(_) => "d_",
        }
    }
}

/// One conversation's handles, in memory only (SEC-AS-19): a new conversation starts empty.
#[derive(Debug, Default)]
pub struct Handles {
    by_handle: HashMap<String, Target>,
    by_target: HashMap<Target, String>,
}

/// Issuing one more patient handle would pass `HANDLE_LIMIT`.
#[derive(Debug, PartialEq, Eq)]
pub struct HandleLimit;

fn random_body() -> String {
    loop {
        let mut body = String::with_capacity(HANDLE_BODY_LEN);
        while body.len() < HANDLE_BODY_LEN {
            for byte in secure::random_bytes::<16>().iter() {
                // 252 = 7 x 36: dropping the bytes above keeps every character equally likely.
                if *byte < 252 && body.len() < HANDLE_BODY_LEN {
                    body.push(char::from(HANDLE_ALPHABET[usize::from(*byte % 36)]));
                }
            }
        }
        if body.bytes().any(|b| b.is_ascii_lowercase()) && body.bytes().any(|b| b.is_ascii_digit()) {
            return body;
        }
    }
}

/// Whether `text` has the shape of a handle (contract: `^[a-z]{1,2}_[a-z0-9]{10}$`).
pub fn looks_like_handle(text: &str) -> bool {
    let Some((prefix, body)) = text.split_once('_') else {
        return false;
    };
    (1..=2).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_lowercase())
        && body.len() == HANDLE_BODY_LEN
        && body.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

impl Handles {
    pub fn patient_count(&self) -> usize {
        self.by_target.keys().filter(|t| matches!(t, Target::Patient(_))).count()
    }

    /// Whether `count` more patient handles may still be issued.
    pub fn has_room_for(&self, targets: &[Target]) -> bool {
        let new_patients =
            targets.iter().filter(|t| matches!(t, Target::Patient(_)) && !self.by_target.contains_key(t)).count();
        self.patient_count() + new_patients <= HANDLE_LIMIT
    }

    /// The handle of `target`, made on first use; the same target keeps its handle.
    pub fn handle(&mut self, target: Target) -> Result<String, HandleLimit> {
        if let Some(handle) = self.by_target.get(&target) {
            return Ok(handle.clone());
        }
        if matches!(target, Target::Patient(_)) && self.patient_count() >= HANDLE_LIMIT {
            return Err(HandleLimit);
        }
        let handle = loop {
            let candidate = format!("{}{}", target.prefix(), random_body());
            if !self.by_handle.contains_key(&candidate) {
                break candidate;
            }
        };
        self.by_handle.insert(handle.clone(), target);
        self.by_target.insert(target, handle.clone());
        Ok(handle)
    }

    pub fn resolve(&self, handle: &str) -> Option<Target> {
        self.by_handle.get(handle).copied()
    }

    /// `text` with every handle of this conversation replaced by `name(target)`, for display
    /// only (FR-22). Text that only looks like a handle is left as it is.
    pub fn substitute(&self, text: &str, name: impl Fn(Target) -> Option<String>) -> String {
        let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        while let Some(c) = text[at..].chars().next() {
            let starts_word = at == 0 || !is_word(bytes[at - 1]);
            let replaced = starts_word
                .then(|| {
                    // A one- or two-letter prefix, "_" and the body.
                    [HANDLE_BODY_LEN + 2, HANDLE_BODY_LEN + 3].into_iter().find_map(|len| {
                        let candidate = text.get(at..at + len)?;
                        let ends_word = bytes.get(at + len).is_none_or(|b| !is_word(*b));
                        if !ends_word || !looks_like_handle(candidate) {
                            return None;
                        }
                        self.resolve(candidate).and_then(&name).map(|display| (len, display))
                    })
                })
                .flatten();
            match replaced {
                Some((len, display)) => {
                    out.push_str(&display);
                    at += len;
                }
                None => {
                    out.push(c);
                    at += c.len_utf8();
                }
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Arguments

/// Why a call was refused before it ran; the code goes to the AI turn as `error_code`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// Not one of the tools offered this turn.
    NotOffered,
    InvalidArguments,
    UnknownHandle,
}

impl CallError {
    pub fn code(&self) -> &'static str {
        match self {
            CallError::NotOffered => "not_offered",
            CallError::InvalidArguments => "invalid_arguments",
            CallError::UnknownHandle => "unknown_handle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Honorific {
    Mr,
    Mrs,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SearchPatientsArgs {
    name: Option<String>,
    file_number: Option<i64>,
    honorific: Option<Honorific>,
    father_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ChoosePatientArgs {
    candidates: Vec<String>,
    /// With a booking request (T6): what each row would book. Date and time come together.
    date: Option<DateParts>,
    time: Option<String>,
    #[serde(default)]
    day_part_missing: bool,
    doctor: Option<String>,
    #[serde(default)]
    no_doctor: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PatientArgs {
    patient: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListDoctorsArgs {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PatientAppointmentsArgs {
    patient: String,
    from: Option<DateParts>,
    days: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DayAppointmentsArgs {
    date: DateParts,
    doctor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CheckTimeArgs {
    date: DateParts,
    time: String,
    #[serde(default)]
    day_part_missing: bool,
    doctor: Option<String>,
    patient: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CreateArgs {
    patient: String,
    date: DateParts,
    time: String,
    #[serde(default)]
    day_part_missing: bool,
    doctor: Option<String>,
    #[serde(default)]
    no_doctor: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct UpdateArgs {
    appointment: String,
    date: Option<DateParts>,
    time: Option<String>,
    #[serde(default)]
    day_part_missing: bool,
    doctor: Option<String>,
    #[serde(default)]
    no_doctor: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AppointmentArgs {
    appointment: String,
}

/// What the request said about the doctor (FR-25).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorChoice {
    /// Not said: one doctor in the clinic, the colleague if a doctor, otherwise ask.
    Unstated,
    /// «بدون پزشک مشخص».
    NoDoctor,
    Doctor([u8; 16]),
}

/// A date and time as the model sent them, resolved later against the clock.
#[derive(Debug, Clone, PartialEq)]
pub struct When {
    pub date: DateParts,
    pub time: String,
    pub day_part_missing: bool,
}

/// A parsed call, with every handle resolved to this conversation's records.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    SearchPatients { name: Option<String>, file_number: Option<i64>, honorific: Option<Honorific>, father_name: Option<String> },
    ChoosePatient { candidates: Vec<[u8; 16]>, booking: Option<(When, DoctorChoice)> },
    GetPatientDetails { patient: [u8; 16] },
    ListDoctors { name: Option<String> },
    ListPatientAppointments { patient: [u8; 16], from: Option<DateParts>, days: u32 },
    ListDayAppointments { date: DateParts, doctor: Option<[u8; 16]> },
    CheckTime { when: When, doctor: Option<[u8; 16]>, patient: Option<[u8; 16]> },
    CreateAppointment { patient: [u8; 16], when: When, doctor: DoctorChoice },
    UpdateAppointment { appointment: [u8; 16], date: Option<DateParts>, time: Option<String>, day_part_missing: bool, doctor: Option<DoctorChoice> },
    CancelAppointment { appointment: [u8; 16] },
}

fn args<T: DeserializeOwned>(json: &str) -> Result<T, CallError> {
    if json.len() > MAX_ARGUMENTS_BYTES {
        return Err(CallError::InvalidArguments);
    }
    serde_json::from_str(json).map_err(|_| CallError::InvalidArguments)
}

/// A name as the model may search by (FR-19): Persian or other letters, no digits, so a
/// national code or phone number can never be searched for.
fn check_name(name: &str) -> Result<String, CallError> {
    let name = name.trim();
    let length = name.chars().count();
    if !(MIN_NAME_CHARS..=MAX_NAME_CHARS).contains(&length) || name.chars().any(|c| c.is_numeric()) {
        return Err(CallError::InvalidArguments);
    }
    Ok(name.to_owned())
}

fn patient(handles: &Handles, handle: &str) -> Result<[u8; 16], CallError> {
    match handles.resolve(handle) {
        Some(Target::Patient(id)) => Ok(id),
        _ => Err(CallError::UnknownHandle),
    }
}

fn appointment(handles: &Handles, handle: &str) -> Result<[u8; 16], CallError> {
    match handles.resolve(handle) {
        Some(Target::Appointment(id)) => Ok(id),
        _ => Err(CallError::UnknownHandle),
    }
}

fn doctor(handles: &Handles, handle: &str) -> Result<[u8; 16], CallError> {
    match handles.resolve(handle) {
        Some(Target::Doctor(id)) => Ok(id),
        _ => Err(CallError::UnknownHandle),
    }
}

fn doctor_choice(handles: &Handles, handle: Option<&str>, no_doctor: bool) -> Result<Option<DoctorChoice>, CallError> {
    match (handle, no_doctor) {
        (Some(_), true) => Err(CallError::InvalidArguments),
        (Some(handle), false) => Ok(Some(DoctorChoice::Doctor(doctor(handles, handle)?))),
        (None, true) => Ok(Some(DoctorChoice::NoDoctor)),
        (None, false) => Ok(None),
    }
}

/// Parses a call of `tool` strictly and resolves its handles (FR-41, AC-58, AC-66).
pub fn parse(tool: Tool, json: &str, handles: &Handles) -> Result<Call, CallError> {
    Ok(match tool {
        Tool::SearchPatients => {
            let a: SearchPatientsArgs = args(json)?;
            match (&a.name, a.file_number) {
                (Some(_), None) | (None, Some(1..=MAX_FILE_NUMBER)) => {}
                _ => return Err(CallError::InvalidArguments),
            }
            Call::SearchPatients {
                name: a.name.as_deref().map(check_name).transpose()?,
                file_number: a.file_number,
                honorific: a.honorific,
                father_name: a.father_name.as_deref().map(check_name).transpose()?,
            }
        }
        Tool::ChoosePatient => {
            let a: ChoosePatientArgs = args(json)?;
            if !(2..=MAX_CHOOSER_CANDIDATES).contains(&a.candidates.len()) {
                return Err(CallError::InvalidArguments);
            }
            let candidates = a.candidates.iter().map(|h| patient(handles, h)).collect::<Result<Vec<_>, _>>()?;
            let mut unique = candidates.clone();
            unique.sort();
            unique.dedup();
            if unique.len() != candidates.len() {
                return Err(CallError::InvalidArguments);
            }
            let doctor = doctor_choice(handles, a.doctor.as_deref(), a.no_doctor)?;
            let booking = match (a.date, a.time) {
                (Some(date), Some(time)) => {
                    Some((When { date, time, day_part_missing: a.day_part_missing }, doctor.unwrap_or(DoctorChoice::Unstated)))
                }
                (None, None) if doctor.is_none() && !a.day_part_missing => None,
                _ => return Err(CallError::InvalidArguments),
            };
            Call::ChoosePatient { candidates, booking }
        }
        Tool::GetPatientDetails => Call::GetPatientDetails { patient: patient(handles, &args::<PatientArgs>(json)?.patient)? },
        Tool::ListDoctors => Call::ListDoctors { name: args::<ListDoctorsArgs>(json)?.name.as_deref().map(check_name).transpose()? },
        Tool::ListPatientAppointments => {
            let a: PatientAppointmentsArgs = args(json)?;
            let days = a.days.unwrap_or(MAX_PATIENT_LIST_DAYS);
            if !(1..=MAX_PATIENT_LIST_DAYS).contains(&days) {
                return Err(CallError::InvalidArguments);
            }
            Call::ListPatientAppointments { patient: patient(handles, &a.patient)?, from: a.from, days }
        }
        Tool::ListDayAppointments => {
            let a: DayAppointmentsArgs = args(json)?;
            Call::ListDayAppointments { date: a.date, doctor: a.doctor.as_deref().map(|h| doctor(handles, h)).transpose()? }
        }
        Tool::CheckTime => {
            let a: CheckTimeArgs = args(json)?;
            Call::CheckTime {
                when: When { date: a.date, time: a.time, day_part_missing: a.day_part_missing },
                doctor: a.doctor.as_deref().map(|h| doctor(handles, h)).transpose()?,
                patient: a.patient.as_deref().map(|h| patient(handles, h)).transpose()?,
            }
        }
        Tool::CreateAppointment => {
            let a: CreateArgs = args(json)?;
            Call::CreateAppointment {
                patient: patient(handles, &a.patient)?,
                when: When { date: a.date, time: a.time, day_part_missing: a.day_part_missing },
                doctor: doctor_choice(handles, a.doctor.as_deref(), a.no_doctor)?.unwrap_or(DoctorChoice::Unstated),
            }
        }
        Tool::UpdateAppointment => {
            let a: UpdateArgs = args(json)?;
            let doctor = doctor_choice(handles, a.doctor.as_deref(), a.no_doctor)?;
            if a.date.is_none() && a.time.is_none() && doctor.is_none() {
                return Err(CallError::InvalidArguments);
            }
            Call::UpdateAppointment {
                appointment: appointment(handles, &a.appointment)?,
                date: a.date,
                time: a.time,
                day_part_missing: a.day_part_missing,
                doctor,
            }
        }
        Tool::CancelAppointment => Call::CancelAppointment { appointment: appointment(handles, &args::<AppointmentArgs>(json)?.appointment)? },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};
    use crate::roles::{RoleInput, PERMISSIONS};

    fn strings(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn every_tool_needs_its_ai_and_app_permission() {
        assert_eq!(TOOLS.len(), 10);
        for spec in TOOLS {
            assert!(PERMISSIONS.iter().any(|p| p.key == spec.ai_permission && p.paired == Some(spec.app_permission)), "{}", spec.name);
            let full = strings(&[roles::AI_USE, spec.ai_permission, spec.app_permission]);
            assert_eq!(missing_permission(&full, spec), None);
            assert_eq!(missing_permission(&strings(&[roles::AI_USE, spec.app_permission]), spec), Some(spec.ai_permission), "{}", spec.name);
            assert_eq!(missing_permission(&strings(&[roles::AI_USE, spec.ai_permission]), spec), Some(spec.app_permission), "{}", spec.name);
            assert_eq!(missing_permission(&strings(&[spec.ai_permission, spec.app_permission]), spec), Some(roles::AI_USE));
            assert_eq!(find(spec.name).map(|s| s.tool), Some(spec.tool));
            assert!(spec.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
        assert!(allowed_tools(&roles::all()).len() == TOOLS.len());
        assert!(allowed_tools(&strings(&[roles::PATIENTS_VIEW, roles::APPOINTMENTS_VIEW])).is_empty(), "no AI key, no tool");
    }

    fn manager() -> crate::auth::SessionInfo {
        crate::auth::SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: String::new(),
            full_name: String::new(),
            role: ROLE_MANAGER.into(),
            permissions: roles::all(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-assistant-tools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[15u8; 32]).unwrap()
    }

    /// SEC-AS-3 / AC-7: the permissions come from the stored role, read again each time.
    #[test]
    fn permissions_are_read_fresh_from_the_role() {
        let db = database("fresh");
        let boss = manager();
        let role = roles::save(
            &db,
            &boss,
            None,
            &RoleInput { name: "Front".into(), description: String::new(), permissions: strings(&[roles::PATIENTS_VIEW]) },
            1,
        )
        .unwrap();
        localdb::record_login(&db, &[2; 16], "front", "", ROLE_STAFF, 1).unwrap();
        localdb::set_role(&db, &[2; 16], &role.id).unwrap();
        let user = hex::encode([2u8; 16]);
        let search = spec_of(Tool::SearchPatients);
        assert_eq!(missing_permission(&fresh_permissions(&db, &user).unwrap(), search), Some(roles::AI_USE));

        let granted = strings(&[roles::PATIENTS_VIEW, roles::AI_USE, roles::AI_PATIENTS_SEARCH]);
        let input = RoleInput { name: "Front".into(), description: String::new(), permissions: granted };
        roles::save(&db, &boss, Some(&role.id), &input, 2).unwrap();
        assert_eq!(missing_permission(&fresh_permissions(&db, &user).unwrap(), search), None, "added without a new login");

        let input = RoleInput { name: "Front".into(), description: String::new(), permissions: strings(&[roles::AI_USE, roles::AI_PATIENTS_SEARCH]) };
        roles::save(&db, &boss, Some(&role.id), &input, 3).unwrap();
        assert_eq!(missing_permission(&fresh_permissions(&db, &user).unwrap(), search), Some(roles::PATIENTS_VIEW), "removed at once");
        assert!(fresh_permissions(&db, &hex::encode([9u8; 16])).unwrap().is_empty(), "unknown user");
    }

    #[test]
    fn handles_are_random_stable_and_limited() {
        let mut handles = Handles::default();
        let first = handles.handle(Target::Patient([1; 16])).unwrap();
        assert!(first.starts_with("p_") && looks_like_handle(&first), "{first}");
        assert_eq!(handles.handle(Target::Patient([1; 16])).unwrap(), first, "same patient, same handle");
        assert!(handles.handle(Target::Appointment([1; 16])).unwrap().starts_with("a_"));
        assert!(handles.handle(Target::Doctor([1; 16])).unwrap().starts_with("d_"));
        for i in 2..=HANDLE_LIMIT as u8 {
            let handle = handles.handle(Target::Patient([i; 16])).unwrap();
            let body = &handle[2..];
            assert!(body.bytes().any(|b| b.is_ascii_digit()) && body.bytes().any(|b| b.is_ascii_lowercase()));
        }
        assert_eq!(handles.patient_count(), HANDLE_LIMIT);
        assert_eq!(handles.handle(Target::Patient([200; 16])), Err(HandleLimit), "AC-85");
        assert!(handles.handle(Target::Appointment([200; 16])).is_ok(), "only patients count");
        assert!(!handles.has_room_for(&[Target::Patient([201; 16])]));
        assert!(handles.has_room_for(&[Target::Patient([1; 16])]), "a known patient takes no room");

        // Another conversation knows none of them (AC-84).
        let other = Handles::default();
        assert_eq!(other.resolve(&first), None);
    }

    #[test]
    fn handles_are_replaced_by_names_for_display_only() {
        let mut handles = Handles::default();
        let reza = handles.handle(Target::Patient([1; 16])).unwrap();
        let doctor = handles.handle(Target::Doctor([2; 16])).unwrap();
        let name = |target| match target {
            Target::Patient(_) => Some("رضا احمدی".to_owned()),
            Target::Doctor(_) => Some("دکتر الف".to_owned()),
            Target::Appointment(_) => None,
        };
        let text = format!("نوبت {reza} با {doctor} ثبت شد. p_unknown123 و snake_case می‌مانند.");
        assert_eq!(
            handles.substitute(&text, name),
            "نوبت رضا احمدی با دکتر الف ثبت شد. p_unknown123 و snake_case می‌مانند."
        );
        assert_eq!(handles.substitute(&format!("({reza})"), name), "(رضا احمدی)");
    }

    fn parse_json(tool: Tool, json: &str, handles: &Handles) -> Result<Call, CallError> {
        parse(tool, json, handles)
    }

    #[test]
    fn arguments_are_parsed_strictly() {
        let mut handles = Handles::default();
        let patient = handles.handle(Target::Patient([1; 16])).unwrap();
        let appointment = handles.handle(Target::Appointment([3; 16])).unwrap();
        let invalid = Err(CallError::InvalidArguments);

        assert!(parse_json(Tool::SearchPatients, r#"{"name":"رضا احمدی","honorific":"mr"}"#, &handles).is_ok());
        assert!(parse_json(Tool::SearchPatients, r#"{"fileNumber":1234}"#, &handles).is_ok());
        // Never by national code or phone (AC-29), never both or neither.
        for json in [
            r#"{"name":"0012345679"}"#,
            r#"{"name":"۰۹۱۲۱۲۳۴۵۶۷"}"#,
            r#"{"name":"رضا","fileNumber":12}"#,
            r#"{}"#,
            r#"{"name":"رضا","phone":"0912"}"#,
            r#"{"fileNumber":0}"#,
            r#"{"name":"ر"}"#,
            r#"{"name":5}"#,
            "not json",
        ] {
            assert_eq!(parse_json(Tool::SearchPatients, json, &handles), invalid, "{json}");
        }
        let long = format!(r#"{{"name":"{}"}}"#, "ر".repeat(20_000));
        assert_eq!(parse_json(Tool::SearchPatients, &long, &handles), invalid);

        let create = format!(r#"{{"patient":"{patient}","date":{{"relativeDays":1}},"time":"10:00"}}"#);
        assert!(matches!(
            parse_json(Tool::CreateAppointment, &create, &handles),
            Ok(Call::CreateAppointment { doctor: DoctorChoice::Unstated, .. })
        ));
        // A raw timestamp or a free-text date (AC-58).
        let stamp = format!(r#"{{"patient":"{patient}","date":1767000000000,"time":"10:00"}}"#);
        assert_eq!(parse_json(Tool::CreateAppointment, &stamp, &handles), invalid);
        let text = format!(r#"{{"patient":"{patient}","date":"فردا","time":"10:00"}}"#);
        assert_eq!(parse_json(Tool::CreateAppointment, &text, &handles), invalid);
        // A handle of the wrong kind, or from another conversation (AC-66, AC-84).
        let wrong = format!(r#"{{"patient":"{appointment}","date":{{"relativeDays":1}},"time":"10:00"}}"#);
        assert_eq!(parse_json(Tool::CreateAppointment, &wrong, &handles), Err(CallError::UnknownHandle));
        let foreign = r#"{"appointment":"a_x7q2mk9a4b"}"#;
        assert_eq!(parse_json(Tool::CancelAppointment, foreign, &handles), Err(CallError::UnknownHandle));
        // An update must change something, and never the patient (AC-40).
        let nothing = format!(r#"{{"appointment":"{appointment}"}}"#);
        assert_eq!(parse_json(Tool::UpdateAppointment, &nothing, &handles), invalid);
        let other_patient = format!(r#"{{"appointment":"{appointment}","patient":"{patient}","time":"11:00"}}"#);
        assert_eq!(parse_json(Tool::UpdateAppointment, &other_patient, &handles), invalid);
        let both = format!(r#"{{"appointment":"{appointment}","noDoctor":true,"doctor":"d_x7q2mk9a4b"}}"#);
        assert_eq!(parse_json(Tool::UpdateAppointment, &both, &handles), invalid);
        let choose = format!(r#"{{"candidates":["{patient}","{patient}"]}}"#);
        assert_eq!(parse_json(Tool::ChoosePatient, &choose, &handles), invalid);
    }

    /// TC-79: a patient's list covers 1 to 60 days.
    #[test]
    fn a_patient_list_covers_at_most_60_days() {
        let mut handles = Handles::default();
        let patient = handles.handle(Target::Patient([1; 16])).unwrap();
        let list = |days: u32| format!(r#"{{"patient":"{patient}","days":{days}}}"#);
        assert!(matches!(
            parse_json(Tool::ListPatientAppointments, &list(MAX_PATIENT_LIST_DAYS), &handles),
            Ok(Call::ListPatientAppointments { days: 60, .. })
        ));
        for days in [0, MAX_PATIENT_LIST_DAYS + 1] {
            assert_eq!(parse_json(Tool::ListPatientAppointments, &list(days), &handles), Err(CallError::InvalidArguments), "{days}");
        }
    }
}

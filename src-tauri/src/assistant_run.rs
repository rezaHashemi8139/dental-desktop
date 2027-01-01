//! Runs one tool call of «دندان هوشمند» against the local database, under the colleague's
//! fresh permissions, and builds what the colleague sees (cards) and what the AI turn gets
//! (a result with handles, counts and times only, never a patient field: SEC-AS-18).

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::json;

use crate::assistant_booking::{self as booking, Checks, Flags, Stored, Write};
use crate::assistant_dates::{self as dates, Calendar, DateParts, DateProblem, LocalZone, TimeProblem};
use crate::assistant_history::{self as history, ActionRow};
use crate::assistant_member_form as member_form;
use crate::assistant_payment::{self as payment, Currency, PaymentCard};
use crate::assistant_server::{ResultStatus, ToolResult};
use crate::assistant_tools::{self as tools, Call, DoctorChoice, Handles, Honorific, Kind, SearchedName, Target, Tool, ToolSpec, When};
use crate::auth::SessionInfo;
use crate::calendar_events;
use crate::medical_alerts::{self, AlertRecord};
use crate::message::Message;
use crate::name_match;
use crate::person::{compact, search_key};
use crate::roles;

/// Candidates one search may return (FR-20).
const MAX_CANDIDATES: usize = 5;
const MAX_DOCTORS: usize = 10;
/// Rows of one day's list (T1); one more tells "too many".
const MAX_DAY_ROWS: usize = 30;
/// The largest count a result may hold (contract 1.5); more than that is "too many" all the same.
const MAX_COUNT: usize = 1000;
/// The medical alerts a patient card shows (FR-23).
const SHOWN_ALERTS: &[&str] = &["critical", "warning"];
/// Automatic bookings one conversation may make (FR-26.9, SEC-AS-13).
pub const MAX_AUTO_BOOKINGS: u32 = 3;
const DAY_MS: i64 = 86_400_000;
const FRIDAY_FROM_SATURDAY: i64 = 6;
/// Titles left out of a searched name (FR-17): kept as hints only.
const TITLES: &[&str] = &["اقای", "اقا", "خانم", "دکتر", "سید", "سیده"];

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// What the run needs from outside: the database, who asks, and the clock.
pub struct Env<'a> {
    pub db: &'a Connection,
    pub user_id: &'a str,
    /// The open session, of `user_id`: for writes that ask who does it. Its permissions may be old:
    /// they are read fresh (`tools::fresh_permissions`).
    pub session: &'a SessionInfo,
    pub zone: &'a dyn LocalZone,
    pub calendar: Calendar,
    /// Unix milliseconds (this computer's clock).
    pub now: i64,
    /// The server's clock minus this computer's, in milliseconds (0 when unknown): for the
    /// turn's `expires_at`, which is server time.
    pub server_offset: i64,
    /// Where the turn comes from: one of `history::ORIGINS` (mobile db-design.md).
    pub origin: &'static str,
    /// What the page shows amounts in, if a payment can be read in it: a turn keeps the one it started with.
    pub currency: Option<Currency>,
}

impl Env<'_> {
    /// Now by the server's clock, for the action log, which is purged by it: a wrong clock here cannot
    /// make a row look old (SEC-F-027).
    pub fn log_time(&self) -> i64 {
        self.now + self.server_offset
    }
}

/// Whether the other computers' appointments were fetched just before (FR-24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    /// Offline, the sync failed or took longer than its budget: the card shows the last sync.
    NotChecked { last_synced_at: i64 },
}

/// A patient as the colleague's cards show them; never sent to the AI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatientView {
    pub id: String,
    pub first_name: String,
    pub last_name: String,
    pub father_name: String,
    pub file_number: Option<i64>,
    /// Gregorian "YYYY-MM-DD" or empty: the card shows the age.
    pub birth_date: String,
    /// The last four digits only.
    pub masked_phone: String,
    /// Unix milliseconds of the next appointment, if any.
    pub next_appointment: Option<i64>,
}

/// A time and doctor on a card.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotView {
    pub at: i64,
    pub doctor_id: Option<String>,
    pub doctor_name: String,
}

/// An appointment on a list card.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppointmentView {
    pub id: String,
    pub patient: PatientView,
    pub slot: SlotView,
}

/// The clash a card names, from local rows (FR-24).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum ClashView {
    /// The same doctor has another patient at that minute.
    Doctor {
        slot: SlotView,
        patient_name: String,
        file_number: Option<i64>,
        /// Every time the doctor is booked that day, earliest first (design: taken times).
        taken: Vec<i64>,
    },
    /// This patient is booked at that minute already.
    Patient { slot: SlotView },
}

/// Why a booking waits for the colleague's click: the first FR-26 condition that failed,
/// and every warning (locale keys under `assistant.reasons`).
pub type Reason = &'static str;

/// What the chooser asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Asks {
    /// Several patients have the name.
    WhichPatient,
    /// Nobody has the name as written: did the colleague mean one of these?
    MeantPatient,
    MeantDoctor,
}

/// One row of the chooser (FR-21).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChooserRow {
    pub token: String,
    /// For `Asks::MeantDoctor` the doctor, with a name alone.
    pub patient: PatientView,
    /// With a booking request: the row's booking preview, booked in one click (T6).
    pub booking: Option<SlotView>,
    /// The row's local warnings only: booked that day, Friday (T6.3).
    pub warnings: Vec<Reason>,
}

/// What the action on a confirmation card is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Create,
    Move,
    Cancel,
    Undo,
}

/// What the colleague sees, built by Rust from local data (SEC-AS-7). Plain values only:
/// the page formats dates in the colleague's calendar.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "type")]
pub enum Card {
    /// FR-23: with the critical and warning medical alerts, as on the patient page.
    Patient { patient: PatientView, alerts: Vec<AlertRecord> },
    Appointments { rows: Vec<AppointmentView>, too_many: bool },
    NotFound { first_name: String, last_name: String },
    TooMany,
    Chooser { asks: Asks, rows: Vec<ChooserRow>, none_token: String },
    Confirm {
        token: String,
        action: Action,
        patient: PatientView,
        current: Option<SlotView>,
        proposed: Option<SlotView>,
        reasons: Vec<Reason>,
        clash: Option<ClashView>,
        /// Set when the other computers could not be checked (unix seconds of the last sync).
        last_synced_at: Option<i64>,
        /// The card replaced one whose data changed (AC-35, AC-17).
        changed: bool,
    },
    Done {
        action: Action,
        patient: PatientView,
        slot: SlotView,
        undo_token: Option<String>,
        /// Unix milliseconds after which the undo is refused.
        undo_until: Option<i64>,
        /// Booked without a card (FR-26).
        automatic: bool,
        already: bool,
    },
    Cancelled { action: Action },
    Denied { permission: String },
    Failed { key: String },
    DateChoice { options: Vec<String> },
    TimeChoice { options: Vec<String> },
    Payment(PaymentCard),
    /// Opens the "add colleague" form; empty where the colleague's message says nothing (FR-115).
    MemberForm { doctor: bool, full_name: String, mobile: String, medical_code: String },
}

/// A card waiting for a click, and what the click does. Bound to everything it was built
/// from (FR-38): React sends back only the token.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingAction {
    /// `chooser`: the booking of a chooser row, whose result names the chosen patient too.
    Create { patient: [u8; 16], doctor: Option<[u8; 16]>, at: i64, checks: Checks, chooser: bool },
    Move { appointment: Stored, doctor: Option<[u8; 16]>, at: i64, checks: Checks },
    Cancel { appointment: Stored },
    /// A chooser row: this patient.
    Choose { patient: [u8; 16] },
    /// A chooser row of a booking: picks this patient and books in one click (T6). `checks`
    /// holds only the local warnings the row shows.
    ChooseBook { patient: [u8; 16], doctor: Option<[u8; 16]>, at: i64, checks: Checks },
    /// «هیچ‌کدام».
    ChooseNone,
    /// An answer to "did you mean": the search's result, and what to show with it.
    Found { result: serde_json::Value, card: Option<Card> },
    Payment(payment::Pending),
}

/// The outcome of running one call.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Ran (or was refused): its result, and what to show.
    Result { result: ToolResult, cards: Vec<Card>, stops_step: bool },
    /// The booking or move needs a fresh sync first; nothing happened yet.
    NeedsSync,
    /// Waits for a click on `card`; each token in it maps to an action.
    Hold { card: Card, actions: Vec<(String, PendingAction)> },
    /// The conversation reached its handle limit (FR-16.5).
    HandleLimit,
}

pub fn result(call_id: &str, status: ResultStatus, body: Option<serde_json::Value>, code: &str) -> ToolResult {
    ToolResult {
        call_id: call_id.to_owned(),
        status: status.into(),
        result_json: body.map(|b| b.to_string()).unwrap_or_default(),
        error_code: code.to_owned(),
    }
}

pub fn succeeded(call_id: &str, body: serde_json::Value, cards: Vec<Card>) -> Outcome {
    Outcome::Result { result: result(call_id, ResultStatus::Succeeded, Some(body), ""), cards, stops_step: false }
}

pub fn stopped(call_id: &str, status: ResultStatus, code: &str, cards: Vec<Card>) -> Outcome {
    Outcome::Result { result: result(call_id, status, None, code), cards, stops_step: true }
}

pub fn token() -> String {
    hex::encode(*crate::secure::random_bytes::<16>())
}

fn id16(bytes: Vec<u8>) -> rusqlite::Result<[u8; 16]> {
    bytes.try_into().map_err(|_| rusqlite::Error::InvalidQuery)
}

// ---------------------------------------------------------------------------
// Views

/// A patient as a card shows them. Every tool's app permission requires `patients.view` (the
/// catalog adds it on every read), so no card shows more than the role may see (SEC-F-025).
pub fn patient_view(env: &Env, id: &[u8; 16]) -> Result<Option<PatientView>, Message> {
    env.db.query_row(
        "SELECT first_name, last_name, father_name, file_number, birth_date, phone,
            (SELECT min(scheduled_at) FROM appointments WHERE patient_id = p.id AND deleted_at IS NULL AND scheduled_at >= ?2)
         FROM patients p WHERE id = ?1",
        params![id, env.now],
        |row| {
            let phone: String = row.get(5)?;
            let digits: Vec<char> = phone.chars().filter(char::is_ascii_digit).collect();
            let last = digits.len().saturating_sub(4);
            Ok(PatientView {
                id: hex::encode(id),
                first_name: row.get(0)?,
                last_name: row.get(1)?,
                father_name: row.get(2)?,
                file_number: row.get(3)?,
                birth_date: row.get(4)?,
                masked_phone: if digits.is_empty() { String::new() } else { format!("…{}", digits[last..].iter().collect::<String>()) },
                next_appointment: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(internal)
}

/// A doctor as a chooser row shows them.
fn doctor_view(id: &[u8; 16], name: String) -> PatientView {
    PatientView {
        id: hex::encode(id),
        first_name: name,
        last_name: String::new(),
        father_name: String::new(),
        file_number: None,
        birth_date: String::new(),
        masked_phone: String::new(),
        next_appointment: None,
    }
}

fn doctor_name(db: &Connection, id: Option<&[u8; 16]>) -> Result<String, Message> {
    let Some(id) = id else {
        return Ok(String::new());
    };
    db.query_row("SELECT CASE WHEN full_name <> '' THEN full_name ELSE username END FROM users WHERE id = ?1", [id], |row| row.get(0))
        .optional()
        .map(Option::unwrap_or_default)
        .map_err(internal)
}

fn slot(db: &Connection, at: i64, doctor: Option<&[u8; 16]>) -> Result<SlotView, Message> {
    Ok(SlotView { at, doctor_id: doctor.map(hex::encode), doctor_name: doctor_name(db, doctor)? })
}

fn clash_view(env: &Env, checks: &Checks) -> Result<Option<ClashView>, Message> {
    if let Some(other) = &checks.doctor_clash {
        let patient = patient_view(env, &other.patient)?;
        let (day, _) = local_day(env, other.scheduled_at)?;
        let taken = booking::in_range(env.db, day.0, day.1, None, other.doctor.as_ref(), MAX_DAY_ROWS as i64)?;
        return Ok(Some(ClashView::Doctor {
            slot: slot(env.db, other.scheduled_at, other.doctor.as_ref())?,
            patient_name: patient.as_ref().map(|p| format!("{} {}", p.first_name, p.last_name)).unwrap_or_default(),
            file_number: patient.and_then(|p| p.file_number),
            taken: taken.iter().map(|a| a.scheduled_at).collect(),
        }));
    }
    match &checks.patient_clash {
        Some(other) => Ok(Some(ClashView::Patient { slot: slot(env.db, other.scheduled_at, other.doctor.as_ref())? })),
        None => Ok(None),
    }
}

/// The display name of a handle's record, for the assistant's text on screen (FR-22).
pub fn display_name(db: &Connection, target: Target, zone: &dyn LocalZone) -> Option<String> {
    match target {
        Target::Patient(id) => db
            .query_row("SELECT first_name || ' ' || last_name FROM patients WHERE id = ?1", [id], |row| row.get(0))
            .optional()
            .ok()
            .flatten(),
        Target::Doctor(id) => doctor_name(db, Some(&id)).ok().filter(|name| !name.is_empty()),
        Target::Appointment(id) => booking::find(db, &id).ok().flatten().map(|stored| {
            let local = zone.to_local(stored.scheduled_at);
            format!("{} {:02}:{:02}", dates::iso_date(local.date), local.hour, local.minute)
        }),
    }
}

// ---------------------------------------------------------------------------
// The run of one call

/// The state of the turn a call runs in.
pub struct TurnFacts<'a> {
    pub turn_id: [u8; 16],
    /// Typed, or recorded in the app, with no image, file or uploaded audio (FR-26.2).
    pub plain_input: bool,
    /// Patients found as the one strong match of a search in this turn (FR-26.3).
    pub strong: &'a mut HashSet<[u8; 16]>,
    /// Doctors of the conversation found only by a similar name (name_match.rs).
    pub guessed_doctors: &'a mut HashSet<[u8; 16]>,
    /// A write already ran in this turn.
    pub wrote: bool,
    pub auto_bookings: u32,
    /// The colleague's own text of this turn: the new-patient form takes names from it only (FR-30).
    pub user_text: &'a str,
    /// The message had a photo: its amount is checked in the form (FR-113).
    pub photo: bool,
    /// `Env::currency` when the turn started.
    pub currency: Option<Currency>,
}

/// Records a refusal for a missing permission and builds its result (FR-29, FR-37).
pub fn denied(env: &Env, turn_id: [u8; 16], call_id: &str, spec: &ToolSpec, missing: &'static str) -> Result<Outcome, Message> {
    history::record_action(
        env.db,
        &ActionRow {
            turn: Some((turn_id, call_id)),
            user_id: env.user_id,
            tool: spec.name,
            outcome: "denied",
            confirmed: false,
            patient_id: None,
            appointment_id: None,
            scheduled_at: None,
            payment: None,
            clash_warning: false,
            check_not_run: false,
            missing_permission: missing,
            origin: env.origin,
        },
        env.log_time(),
    )
    .or_else(|e| if spec.kind == Kind::Write { Err(e) } else { Ok(()) })?;
    Ok(stopped(call_id, ResultStatus::Denied, missing, vec![Card::Denied { permission: missing.to_owned() }]))
}

fn date_problem(call_id: &str, problem: DateProblem) -> Outcome {
    match &problem {
        DateProblem::Ambiguous(options) => stopped(
            call_id,
            ResultStatus::ConfirmationRequired,
            problem.code(),
            vec![Card::DateChoice { options: options.iter().map(|d| dates::iso_date(*d)).collect() }],
        ),
        DateProblem::WeekdayMismatch => stopped(call_id, ResultStatus::ConfirmationRequired, problem.code(), Vec::new()),
        DateProblem::InPast => stopped(call_id, ResultStatus::Failed, problem.code(), vec![Card::Failed { key: "appointments.errors.inPast".into() }]),
        DateProblem::BeyondHorizon => stopped(
            call_id,
            ResultStatus::Failed,
            problem.code(),
            vec![Card::Failed { key: "assistant.errors.beyondHorizon".into() }],
        ),
        DateProblem::Invalid | DateProblem::CalendarUnsupported => stopped(call_id, ResultStatus::Failed, problem.code(), Vec::new()),
    }
}

/// The minute `when` means, or the outcome that asks or refuses.
fn resolve_when(env: &Env, call_id: &str, when: &When) -> Result<dates::Resolved, Outcome> {
    let (hour, minute) = match dates::resolve_time(&when.time, when.day_part_missing) {
        Ok(time) => time,
        Err(TimeProblem::Ambiguous(options)) => {
            return Err(stopped(
                call_id,
                ResultStatus::ConfirmationRequired,
                "time_ambiguous",
                vec![Card::TimeChoice { options: options.to_vec() }],
            ))
        }
        Err(TimeProblem::Invalid) => return Err(stopped(call_id, ResultStatus::Failed, "invalid_arguments", Vec::new())),
    };
    dates::resolve(&when.date, hour, minute, env.calendar, env.now, env.zone).map_err(|problem| date_problem(call_id, problem))
}

/// The local day of `at` [start, end), and whether it is closed: a Friday, or a public holiday
/// the app already knows (FR-36; unknown holidays are not claimed either way).
pub fn local_day(env: &Env, at: i64) -> Result<((i64, i64), bool), Message> {
    let date = env.zone.to_local(at).date;
    let range = dates::day_range(date, env.zone).ok_or_else(|| internal("day without a midnight"))?;
    let friday = dates::weekday_from_saturday(dates::days_from_date(date)) == FRIDAY_FROM_SATURDAY;
    let (year, month, day) = dates::to_persian(date);
    let holiday = match (u16::try_from(year), u8::try_from(month), u8::try_from(day)) {
        (Ok(year), Ok(month), Ok(day)) => calendar_events::known_holiday(year, month, day) == Some(true),
        _ => false,
    };
    Ok((range, friday || holiday))
}

fn checks_at(env: &Env, db: &Connection, patient: &[u8; 16], doctor: Option<&[u8; 16]>, at: i64, moving: Option<&[u8; 16]>) -> Result<Checks, Message> {
    let (day, closed) = local_day(env, at)?;
    booking::check(db, patient, doctor, at, moving, day, closed)
}

/// The doctor of a booking (FR-25): named, none, the only doctor, or the colleague if a doctor.
fn doctor_for(env: &Env, choice: DoctorChoice) -> Result<Result<Option<[u8; 16]>, ()>, Message> {
    match choice {
        DoctorChoice::Doctor(id) => Ok(Ok(Some(id))),
        DoctorChoice::NoDoctor => Ok(Ok(None)),
        DoctorChoice::Unstated => {
            let doctors = booking::doctors(env.db)?;
            if let [(only, _)] = doctors.as_slice() {
                return Ok(Ok(Some(*only)));
            }
            let me: Option<[u8; 16]> = hex::decode(env.user_id).ok().and_then(|b| b.try_into().ok());
            Ok(match me.filter(|me| doctors.iter().any(|(id, _)| id == me)) {
                Some(me) => Ok(Some(me)),
                None => Err(()),
            })
        }
    }
}

fn result_when(env: &Env, at: i64) -> (String, String) {
    let local = env.zone.to_local(at);
    (dates::iso_date(local.date), format!("{:02}:{:02}", local.hour, local.minute))
}

/// Runs `call` of `spec`. The colleague's permissions are read again first (FR-37); the
/// caller has already checked the caps and that the tool was offered.
pub fn run(
    env: &Env,
    handles: &mut Handles,
    turn: &mut TurnFacts,
    call_id: &str,
    spec: &ToolSpec,
    call: &Call,
    freshness: Option<Freshness>,
) -> Result<Outcome, Message> {
    let permissions = tools::fresh_permissions(env.db, env.user_id)?;
    if let Some(missing) = tools::missing_permission(&permissions, spec) {
        return denied(env, turn.turn_id, call_id, spec, missing);
    }
    match call {
        Call::SearchPatients { name, file_number, honorific, father_name } => {
            search_patients(env, handles, turn, call_id, name.as_ref(), *file_number, *honorific, father_name.as_deref())
        }
        Call::ChoosePatient { candidates, booking } => choose_patient(env, call_id, candidates, booking.as_ref()),
        Call::GetPatientDetails { patient } => match patient_view(env, patient)? {
            Some(view) => {
                let alerts = medical_alerts::list(env.db, &view.id)?
                    .into_iter()
                    .filter(|alert| SHOWN_ALERTS.contains(&alert.severity.as_str()))
                    .collect();
                Ok(succeeded(call_id, json!({ "shown": true }), vec![Card::Patient { patient: view, alerts }]))
            }
            None => Ok(stopped(call_id, ResultStatus::Failed, "not_found", Vec::new())),
        },
        Call::ListDoctors { name } => list_doctors(env, handles, turn, call_id, name.as_ref()),
        Call::ListPatientAppointments { patient, from, days } => {
            list_patient_appointments(env, handles, call_id, patient, from.as_ref(), *days)
        }
        Call::ListDayAppointments { date, doctor } => list_day(env, handles, call_id, date, doctor.as_ref()),
        Call::CheckTime { when, doctor, patient } => check_time(env, call_id, when, doctor.as_ref(), patient.as_ref()),
        Call::CreateAppointment { patient, when, doctor } => create(env, handles, turn, call_id, patient, when, *doctor, freshness),
        Call::UpdateAppointment { appointment, date, time, day_part_missing, doctor } => {
            update(env, call_id, appointment, date.as_ref(), time.as_deref(), *day_part_missing, *doctor, freshness)
        }
        Call::CancelAppointment { appointment } => cancel(env, call_id, appointment),
        Call::RecordPayment(asked) => payment::start(env, turn, call_id, asked),
        Call::OpenMemberForm { doctor, full_name, mobile, medical_code } => {
            let card = member_form::card(turn.user_text, *doctor, full_name.as_deref(), mobile.as_deref(), medical_code.as_deref());
            Ok(succeeded(call_id, json!({ "status": "shown" }), vec![card]))
        }
    }
}

/// Whether the call is a booking or a move, which needs a fresh sync before its check (FR-24).
pub fn needs_sync(call: &Call) -> bool {
    matches!(call, Call::CreateAppointment { .. } | Call::UpdateAppointment { .. })
}

/// `name` as a `search_key` without the titles before it; a title alone stays.
fn untitled_key(name: &str) -> String {
    let key = search_key(name);
    let mut words: Vec<&str> = key.split(' ').collect();
    while words.len() > 1 && TITLES.contains(&words[0]) {
        words.remove(0);
    }
    words.join(" ")
}

/// What a search for a patient found.
struct Matches {
    /// In the order they match, exact ones (true) first (FR-20).
    patients: Vec<([u8; 16], bool)>,
    /// Nobody has the name as written, only as a part of a word or a similar one.
    guessed: bool,
}

/// The keys of the other spellings of `name`.
fn spelling_keys(name: &SearchedName) -> Vec<String> {
    name.spellings.iter().map(|spelling| untitled_key(spelling)).filter(|key| !key.is_empty()).collect()
}

/// How near `full_key` comes to a name nobody has as `written`, the nearest first; None if it is not similar.
/// Before what merely looks like the name come the model's spellings of it that are whole words here.
fn likeness(written: &str, spellings: &[String], full_key: &str) -> Option<usize> {
    let spelled = spellings.iter().position(|key| name_match::has_words(full_key, &compact(key)));
    let mut keys = std::iter::once(written).chain(spellings.iter().map(String::as_str));
    spelled.or_else(|| keys.position(|key| name_match::similar(key, full_key)).map(|at| spellings.len() + at))
}

/// The patients with `name`. Similar names only if there are no others, at most `MAX_CANDIDATES`.
fn matching_patients(
    db: &Connection,
    name: &SearchedName,
    honorific: Option<Honorific>,
    father: Option<&str>,
) -> Result<Matches, Message> {
    let key = untitled_key(&name.written);
    let query = compact(&key);
    if query.is_empty() {
        return Ok(Matches { patients: Vec::new(), guessed: false });
    }
    let spellings = spelling_keys(name);
    let father = father.map(|f| compact(&search_key(f)));
    let mut statement = db.prepare("SELECT id, first_name, last_name, father_name, gender FROM patients ORDER BY last_name, first_name, id").map_err(internal)?;
    let rows = statement
        .query_map([], |row| Ok((id16(row.get(0)?)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?)))
        .map_err(internal)?;
    let mut exact = Vec::new();
    let mut partial = Vec::new();
    let mut similar = Vec::new();
    let mut guessed = true;
    for row in rows {
        let (id, first, last, father_name, gender) = row.map_err(internal)?;
        let wrong_gender = match honorific {
            Some(Honorific::Mr) => gender == "female",
            Some(Honorific::Mrs) => gender == "male",
            None => false,
        };
        if wrong_gender || father.as_ref().is_some_and(|f| compact(&search_key(&father_name)) != *f) {
            continue;
        }
        let full_key = search_key(&format!("{first} {last}"));
        let (first, last) = (compact(&search_key(&first)), compact(&search_key(&last)));
        if format!("{first}{last}") == query || format!("{last}{first}") == query {
            exact.push((id, true));
            guessed = false;
        } else if format!("{first}{last}").contains(&query) || format!("{last}{first}").contains(&query) {
            partial.push((id, false));
            guessed &= !name_match::has_words(&full_key, &query);
        } else if let Some(rank) = likeness(&key, &spellings, &full_key) {
            similar.push((rank, id));
        }
    }
    exact.extend(partial);
    if exact.is_empty() {
        similar.sort_by_key(|(rank, _)| *rank);
        exact.extend(similar.into_iter().take(MAX_CANDIDATES).map(|(_, id)| (id, false)));
    }
    Ok(Matches { patients: exact, guessed })
}

/// `name` without the titles before it.
pub fn without_titles(name: &str) -> String {
    name.split_whitespace().skip_while(|word| TITLES.contains(&search_key(word).as_str())).collect::<Vec<_>>().join(" ")
}

/// The colleague's own words for the new-patient form: the searched name if the colleague
/// typed it (folded), split into first and last name; otherwise empty (FR-30).
fn own_names(user_text: &str, name: &str) -> (String, String) {
    let typed = compact(&search_key(user_text));
    let words: Vec<&str> = name.split_whitespace().filter(|w| !TITLES.contains(&search_key(w).as_str())).collect();
    if words.is_empty() || !typed.contains(&compact(&search_key(&words.join(" ")))) {
        return (String::new(), String::new());
    }
    match words.split_first() {
        Some((first, rest)) if !rest.is_empty() => ((*first).to_owned(), rest.join(" ")),
        _ => (String::new(), words.join(" ")),
    }
}

#[allow(clippy::too_many_arguments)]
fn search_patients(
    env: &Env,
    handles: &mut Handles,
    turn: &mut TurnFacts,
    call_id: &str,
    name: Option<&SearchedName>,
    file_number: Option<i64>,
    honorific: Option<Honorific>,
    father: Option<&str>,
) -> Result<Outcome, Message> {
    let Matches { patients: found, guessed } = match (name, file_number) {
        (_, Some(number)) => {
            let id = env
                .db
                .query_row("SELECT id FROM patients WHERE file_number = ?1", [number], |row| id16(row.get(0)?))
                .optional()
                .map_err(internal)?;
            Matches { patients: id.map(|id| (id, true)).into_iter().collect(), guessed: false }
        }
        (Some(name), None) => matching_patients(env.db, name, honorific, father)?,
        (None, None) => Matches { patients: Vec::new(), guessed: false },
    };
    let user_text = turn.user_text;
    let not_found = || {
        let (first_name, last_name) = name.map(|n| own_names(user_text, &n.written)).unwrap_or_default();
        (json!({ "matches": 0, "candidates": [], "tooMany": false }), Card::NotFound { first_name, last_name })
    };
    if found.is_empty() {
        let (result, card) = not_found();
        return Ok(succeeded(call_id, result, vec![card]));
    }
    if found.len() > MAX_CANDIDATES {
        return Ok(succeeded(call_id, json!({ "matches": found.len().min(MAX_COUNT), "candidates": [], "tooMany": true }), vec![Card::TooMany]));
    }
    let targets: Vec<Target> = found.iter().map(|(id, _)| Target::Patient(*id)).collect();
    if !handles.has_room_for(&targets) {
        return Ok(Outcome::HandleLimit);
    }
    if guessed {
        let mut people = Vec::new();
        for (id, _) in &found {
            let handle = handles.handle(Target::Patient(*id)).map_err(|_| internal("handle limit checked above"))?;
            let view = patient_view(env, id)?.ok_or_else(|| internal("the patient was just found"))?;
            people.push((view, json!({ "matches": 1, "candidates": [{ "handle": handle, "match": "exact" }], "tooMany": false })));
        }
        let (result, card) = not_found();
        return Ok(did_you_mean(Asks::MeantPatient, people, PendingAction::Found { result, card: Some(card) }));
    }
    let mut candidates = Vec::new();
    for (id, exact) in &found {
        let handle = handles.handle(Target::Patient(*id)).map_err(|_| internal("handle limit checked above"))?;
        candidates.push(json!({ "handle": handle, "match": if *exact { "exact" } else { "partial" } }));
    }
    if let [(only, true)] = found.as_slice() {
        turn.strong.insert(*only);
    }
    Ok(succeeded(call_id, json!({ "matches": found.len(), "candidates": candidates, "tooMany": false }), Vec::new()))
}

/// Asks whom the colleague meant: each person with the search's result for them, and what "none of
/// them" does. A pick is never a strong match, so a booking with it still waits on its own card.
fn did_you_mean(asks: Asks, people: Vec<(PatientView, serde_json::Value)>, none: PendingAction) -> Outcome {
    let none_token = token();
    let mut actions = vec![(none_token.clone(), none)];
    let mut rows = Vec::new();
    for (person, result) in people {
        let token = token();
        actions.push((token.clone(), PendingAction::Found { result, card: None }));
        rows.push(ChooserRow { token, patient: person, booking: None, warnings: Vec::new() });
    }
    Outcome::Hold { card: Card::Chooser { asks, rows, none_token }, actions }
}

/// The chooser (FR-21). With a booking (T6) each row also carries its preview, its local
/// warnings and its own token; nothing else is checked before a click.
fn choose_patient(env: &Env, call_id: &str, candidates: &[[u8; 16]], booking: Option<&(When, DoctorChoice)>) -> Result<Outcome, Message> {
    let may_book = tools::missing_permission(&tools::fresh_permissions(env.db, env.user_id)?, tools::spec_of(Tool::CreateAppointment)).is_none();
    let booking = match booking.filter(|_| may_book) {
        None => None,
        Some((when, doctor_choice)) => {
            let resolved = match resolve_when(env, call_id, when) {
                Ok(resolved) => resolved,
                Err(outcome) => return Ok(outcome),
            };
            let Ok(doctor) = doctor_for(env, *doctor_choice)? else {
                return Ok(stopped(call_id, ResultStatus::ConfirmationRequired, "doctor_needed", Vec::new()));
            };
            Some((doctor, resolved.millis))
        }
    };
    let mut rows = Vec::new();
    let mut actions = Vec::new();
    for patient in candidates {
        let Some(view) = patient_view(env, patient)? else {
            return Ok(stopped(call_id, ResultStatus::Failed, "not_found", Vec::new()));
        };
        let token = token();
        let (action, preview, warnings) = match booking {
            None => (PendingAction::Choose { patient: *patient }, None, Vec::new()),
            Some((doctor, at)) => {
                let found = checks_at(env, env.db, patient, doctor.as_ref(), at, None)?;
                let local = Checks { same_day: found.same_day, closed_day: found.closed_day, ..Checks::default() };
                let action = PendingAction::ChooseBook { patient: *patient, doctor, at, checks: local };
                (action, Some(slot(env.db, at, doctor.as_ref())?), check_reasons(&local, Freshness::Fresh))
            }
        };
        actions.push((token.clone(), action));
        rows.push(ChooserRow { token, patient: view, booking: preview, warnings });
    }
    let none_token = token();
    actions.push((none_token.clone(), PendingAction::ChooseNone));
    Ok(Outcome::Hold { card: Card::Chooser { asks: Asks::WhichPatient, rows, none_token }, actions })
}

/// The doctors of the clinic, or those with `name`. If nobody has it as written, the colleague is asked
/// whether they meant one with a similar name; those are remembered as guesses, so that a booking with
/// one asks first.
fn list_doctors(env: &Env, handles: &mut Handles, turn: &mut TurnFacts, call_id: &str, name: Option<&SearchedName>) -> Result<Outcome, Message> {
    let query = name.map(|name| (untitled_key(&name.written), spelling_keys(name)));
    let mut found = Vec::new();
    let mut similar = Vec::new();
    let mut guessed = query.is_some();
    for (id, doctor) in booking::doctors(env.db)? {
        let key = untitled_key(&doctor);
        match &query {
            None => found.push((id, doctor, "exact")),
            Some((q, _)) if compact(&key).contains(&compact(q)) => {
                if name_match::has_words(&key, &compact(q)) {
                    guessed = false;
                    turn.guessed_doctors.remove(&id);
                }
                found.push((id, doctor, if compact(&key) == compact(q) { "exact" } else { "partial" }));
            }
            Some((q, spellings)) => similar.extend(likeness(q, spellings, &key).map(|rank| (rank, id, doctor))),
        }
    }
    if found.is_empty() {
        similar.sort_by_key(|(rank, ..)| *rank);
        found.extend(similar.into_iter().take(MAX_CANDIDATES).map(|(_, id, doctor)| (id, doctor, "partial")));
    }
    found.truncate(MAX_DOCTORS);
    let mut matches = Vec::new();
    let mut people = Vec::new();
    for (id, name, strength) in found {
        let handle = handles.handle(Target::Doctor(id)).map_err(|_| internal("doctor handles are unlimited"))?;
        if guessed {
            turn.guessed_doctors.insert(id);
            people.push((doctor_view(&id, name), json!({ "matches": 1, "doctors": [{ "handle": handle, "match": "exact" }] })));
        } else {
            matches.push(json!({ "handle": handle, "match": strength }));
        }
    }
    if !people.is_empty() {
        let none = PendingAction::Found { result: json!({ "matches": 0, "doctors": [] }), card: None };
        return Ok(did_you_mean(Asks::MeantDoctor, people, none));
    }
    Ok(succeeded(call_id, json!({ "matches": matches.len(), "doctors": matches }), Vec::new()))
}

fn appointment_rows(env: &Env, stored: &[Stored]) -> Result<Vec<AppointmentView>, Message> {
    let mut rows = Vec::new();
    for appointment in stored {
        if let Some(patient) = patient_view(env, &appointment.patient)? {
            rows.push(AppointmentView {
                id: hex::encode(appointment.id),
                patient,
                slot: slot(env.db, appointment.scheduled_at, appointment.doctor.as_ref())?,
            });
        }
    }
    Ok(rows)
}

fn list_patient_appointments(
    env: &Env,
    handles: &mut Handles,
    call_id: &str,
    patient: &[u8; 16],
    from: Option<&DateParts>,
    days: u32,
) -> Result<Outcome, Message> {
    let today = env.zone.to_local(env.now).date;
    let start = match from {
        Some(parts) => match dates::resolve_date(parts, today, env.calendar) {
            Ok(date) => date,
            Err(problem) => return Ok(date_problem(call_id, problem)),
        },
        None => today,
    };
    let (from_ms, _) = dates::day_range(start, env.zone).ok_or_else(|| internal("day without a midnight"))?;
    let from_ms = from_ms.max(if start == today { env.now } else { from_ms });
    let stored = booking::in_range(env.db, from_ms, from_ms + i64::from(days) * DAY_MS, Some(patient), None, i64::from(days) * 10)?;
    let mut listed = Vec::new();
    for appointment in &stored {
        let (date, time) = result_when(env, appointment.scheduled_at);
        let doctor = appointment.doctor.map(|d| handles.handle(Target::Doctor(d))).transpose().map_err(|_| internal("doctor handle"))?;
        listed.push(json!({
            "appointment": handles.handle(Target::Appointment(appointment.id)).map_err(|_| internal("appointment handle"))?,
            "date": date,
            "time": time,
            "doctor": doctor,
            "status": "scheduled",
        }));
    }
    let rows = appointment_rows(env, &stored)?;
    Ok(succeeded(call_id, json!({ "appointments": listed }), vec![Card::Appointments { rows, too_many: false }]))
}

fn list_day(env: &Env, handles: &mut Handles, call_id: &str, date: &DateParts, doctor: Option<&[u8; 16]>) -> Result<Outcome, Message> {
    let today = env.zone.to_local(env.now).date;
    let day = match dates::resolve_date(date, today, env.calendar) {
        Ok(day) => day,
        Err(problem) => return Ok(date_problem(call_id, problem)),
    };
    let (from, to) = dates::day_range(day, env.zone).ok_or_else(|| internal("day without a midnight"))?;
    let stored = booking::in_range(env.db, from, to, None, doctor, MAX_DAY_ROWS as i64 + 1)?;
    if stored.len() > MAX_DAY_ROWS {
        return Ok(succeeded(call_id, json!({ "appointments": [], "tooMany": true }), vec![Card::TooMany]));
    }
    let patients: Vec<Target> = stored.iter().map(|a| Target::Patient(a.patient)).collect();
    if !handles.has_room_for(&patients) {
        return Ok(Outcome::HandleLimit);
    }
    let mut listed = Vec::new();
    for appointment in &stored {
        let (_, time) = result_when(env, appointment.scheduled_at);
        let doctor = appointment.doctor.map(|d| handles.handle(Target::Doctor(d))).transpose().map_err(|_| internal("doctor handle"))?;
        listed.push(json!({
            "appointment": handles.handle(Target::Appointment(appointment.id)).map_err(|_| internal("appointment handle"))?,
            "time": time,
            "doctor": doctor,
            "patient": handles.handle(Target::Patient(appointment.patient)).map_err(|_| internal("room checked above"))?,
        }));
    }
    let rows = appointment_rows(env, &stored)?;
    Ok(succeeded(call_id, json!({ "appointments": listed, "tooMany": false }), vec![Card::Appointments { rows, too_many: false }]))
}

fn check_time(env: &Env, call_id: &str, when: &When, doctor: Option<&[u8; 16]>, patient: Option<&[u8; 16]>) -> Result<Outcome, Message> {
    let resolved = match resolve_when(env, call_id, when) {
        Ok(resolved) => resolved,
        Err(outcome) => return Ok(outcome),
    };
    // Never says who holds a time, and never asks other clinics (AC-93).
    let checks = checks_at(env, env.db, patient.unwrap_or(&[0; 16]), doctor, resolved.millis, None)?;
    let doctor_busy = checks.doctor_clash.is_some();
    let patient_busy = patient.is_some() && checks.patient_clash.is_some();
    let (date, time) = result_when(env, resolved.millis);
    Ok(succeeded(
        call_id,
        json!({
            "status": if doctor_busy || patient_busy { "busy" } else { "free" },
            "date": date,
            "time": time,
            "doctorBusy": doctor_busy,
            "patientBusy": patient_busy,
            "patientBookedThatDay": patient.is_some() && checks.same_day,
            "closedDay": checks.closed_day,
        }),
        Vec::new(),
    ))
}

/// The reasons a booking cannot skip its card, in FR-26 order; empty when it may.
fn auto_reasons(
    permissions: &[String],
    turn: &TurnFacts,
    patient: &[u8; 16],
    doctor: Option<&[u8; 16]>,
    checks: &Checks,
    freshness: Freshness,
) -> Vec<Reason> {
    let mut reasons = Vec::new();
    if !permissions.iter().any(|p| p == roles::AI_APPOINTMENTS_AUTO_CREATE) {
        reasons.push("noAutoPermission");
    }
    if !turn.plain_input {
        reasons.push("attachment");
    }
    if !turn.strong.contains(patient) {
        reasons.push("patientNotCertain");
    }
    if doctor.is_some_and(|doctor| turn.guessed_doctors.contains(doctor)) {
        reasons.push("doctorNotCertain");
    }
    reasons.extend(check_reasons(checks, freshness));
    if turn.wrote || turn.auto_bookings >= MAX_AUTO_BOOKINGS {
        reasons.push("autoLimit");
    }
    reasons
}

fn last_synced(freshness: Freshness) -> Option<i64> {
    match freshness {
        Freshness::NotChecked { last_synced_at } => Some(last_synced_at),
        Freshness::Fresh => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn create(
    env: &Env,
    handles: &mut Handles,
    turn: &mut TurnFacts,
    call_id: &str,
    patient: &[u8; 16],
    when: &When,
    doctor_choice: DoctorChoice,
    freshness: Option<Freshness>,
) -> Result<Outcome, Message> {
    let resolved = match resolve_when(env, call_id, when) {
        Ok(resolved) => resolved,
        Err(outcome) => return Ok(outcome),
    };
    let Ok(doctor) = doctor_for(env, doctor_choice)? else {
        return Ok(stopped(call_id, ResultStatus::ConfirmationRequired, "doctor_needed", Vec::new()));
    };
    let Some(view) = patient_view(env, patient)? else {
        return Ok(stopped(call_id, ResultStatus::Failed, "not_found", Vec::new()));
    };
    let Some(freshness) = freshness else {
        return Ok(Outcome::NeedsSync);
    };
    let at = resolved.millis;
    let spec = tools::spec_of(Tool::CreateAppointment);
    // FR-26: the checks and the insert in one transaction, permissions read again inside it.
    let outcome = booking::run(
        env.db,
        env.user_id,
        Some((turn.turn_id, call_id)),
        Write::Create { patient: *patient, doctor, at },
        Flags { confirmed: false, clash_warning: false, check_not_run: false, origin: env.origin, logged_at: env.log_time() },
        env.now,
        |tx| {
            let fresh = tools::fresh_permissions(tx, env.user_id)?;
            if tools::missing_permission(&fresh, spec).is_some() {
                return Ok(Err(None));
            }
            let checks = checks_at(env, tx, patient, doctor.as_ref(), at, None)?;
            let reasons = auto_reasons(&fresh, turn, patient, doctor.as_ref(), &checks, freshness);
            Ok(if reasons.is_empty() { Ok(()) } else { Err(Some(reasons)) })
        },
    )?;
    match outcome {
        Ok(done) => {
            turn.wrote = true;
            turn.auto_bookings += u32::from(!done.already);
            let appointment = done.appointment.ok_or_else(|| internal("booked without an id"))?;
            let handle = handles.handle(Target::Appointment(appointment)).map_err(|_| internal("appointment handle"))?;
            let (date, time) = result_when(env, at);
            let card = Card::Done {
                action: Action::Create,
                patient: view,
                slot: slot(env.db, at, doctor.as_ref())?,
                undo_token: None,
                undo_until: None,
                automatic: true,
                already: done.already,
            };
            Ok(Outcome::Result {
                result: result(
                    call_id,
                    ResultStatus::Succeeded,
                    Some(json!({ "status": "booked", "appointment": handle, "date": date, "time": time, "conflict": false })),
                    "",
                ),
                cards: vec![card],
                stops_step: false,
            })
        }
        Err(None) => {
            let fresh = tools::fresh_permissions(env.db, env.user_id)?;
            let missing = tools::missing_permission(&fresh, spec).unwrap_or(roles::AI_USE);
            denied(env, turn.turn_id, call_id, spec, missing)
        }
        Err(Some(reasons)) => {
            let action = PendingAction::Create { patient: *patient, doctor, at, checks: Checks::default(), chooser: false };
            hold(confirmation(env, action, freshness, Some(reasons), false)?)
        }
    }
}

fn hold((card, action, token): (Card, PendingAction, String)) -> Result<Outcome, Message> {
    Ok(Outcome::Hold { card, actions: vec![(token, action)] })
}

#[allow(clippy::too_many_arguments)]
fn update(
    env: &Env,
    call_id: &str,
    appointment: &[u8; 16],
    date: Option<&DateParts>,
    time: Option<&str>,
    day_part_missing: bool,
    doctor_choice: Option<DoctorChoice>,
    freshness: Option<Freshness>,
) -> Result<Outcome, Message> {
    let Some(stored) = booking::find(env.db, appointment)? else {
        return Ok(stopped(call_id, ResultStatus::Failed, "not_found", Vec::new()));
    };
    if booking::is_done(env.db, appointment)? {
        return Ok(stopped(call_id, ResultStatus::Failed, "appointment_done", Vec::new()));
    }
    let current = env.zone.to_local(stored.scheduled_at);
    let at = if date.is_none() && time.is_none() {
        stored.scheduled_at
    } else {
        let current_time = format!("{:02}:{:02}", current.hour, current.minute);
        let when = When {
            date: date.cloned().unwrap_or(DateParts::Calendar {
                calendar: Some(Calendar::Gregory),
                year: Some(current.date.year),
                month: current.date.month,
                day: current.date.day,
                weekday: None,
            }),
            time: time.map(str::to_owned).unwrap_or(current_time),
            day_part_missing: time.is_some() && day_part_missing,
        };
        match resolve_when(env, call_id, &when) {
            Ok(resolved) => resolved.millis,
            Err(outcome) => return Ok(outcome),
        }
    };
    let doctor = match doctor_choice {
        None | Some(DoctorChoice::Unstated) => stored.doctor,
        Some(DoctorChoice::NoDoctor) => None,
        Some(DoctorChoice::Doctor(id)) => Some(id),
    };
    if at == stored.scheduled_at && doctor == stored.doctor {
        return Ok(stopped(call_id, ResultStatus::Failed, "no_change", Vec::new()));
    }
    let Some(freshness) = freshness else {
        return Ok(Outcome::NeedsSync);
    };
    let action = PendingAction::Move { appointment: stored, doctor, at, checks: Checks::default() };
    hold(confirmation(env, action, freshness, None, false)?)
}

fn cancel(env: &Env, call_id: &str, appointment: &[u8; 16]) -> Result<Outcome, Message> {
    let Some(stored) = booking::find(env.db, appointment)? else {
        return Ok(stopped(call_id, ResultStatus::Failed, "not_found", Vec::new()));
    };
    if booking::is_done(env.db, appointment)? {
        return Ok(stopped(call_id, ResultStatus::Failed, "appointment_done", Vec::new()));
    }
    hold(confirmation(env, PendingAction::Cancel { appointment: stored }, Freshness::Fresh, None, false)?)
}

/// A confirmation card for a create, move or cancel (a chooser row becomes a create), with
/// the local checks read now and a new token bound to the action (FR-38). `reasons` replaces
/// the reasons the checks give (a booking that could not skip its card says why).
pub fn confirmation(
    env: &Env,
    action: PendingAction,
    freshness: Freshness,
    reasons: Option<Vec<Reason>>,
    changed: bool,
) -> Result<(Card, PendingAction, String), Message> {
    let (kind, patient, current, doctor, at) = match action {
        PendingAction::Create { patient, doctor, at, .. } | PendingAction::ChooseBook { patient, doctor, at, .. } => {
            (Action::Create, patient, None, doctor, at)
        }
        PendingAction::Move { appointment, doctor, at, .. } => (Action::Move, appointment.patient, Some(appointment), doctor, at),
        PendingAction::Cancel { appointment } => {
            (Action::Cancel, appointment.patient, Some(appointment), appointment.doctor, appointment.scheduled_at)
        }
        PendingAction::Choose { .. } | PendingAction::ChooseNone | PendingAction::Found { .. } | PendingAction::Payment(_) => return Err(internal("not a booking")),
    };
    let checks = match kind {
        Action::Cancel => Checks::default(),
        _ => checks_at(env, env.db, &patient, doctor.as_ref(), at, current.map(|c| c.id).as_ref())?,
    };
    let action = match action {
        PendingAction::Create { chooser, .. } => PendingAction::Create { patient, doctor, at, checks, chooser },
        PendingAction::ChooseBook { .. } => PendingAction::Create { patient, doctor, at, checks, chooser: true },
        PendingAction::Move { appointment, .. } => PendingAction::Move { appointment, doctor, at, checks },
        other => other,
    };
    let view = patient_view(env, &patient)?.ok_or_else(|| internal("patient gone"))?;
    let token = token();
    let writes_a_time = kind != Action::Cancel;
    let card = Card::Confirm {
        token: token.clone(),
        action: kind,
        patient: view,
        current: current.map(|c| slot(env.db, c.scheduled_at, c.doctor.as_ref())).transpose()?,
        proposed: writes_a_time.then(|| slot(env.db, at, doctor.as_ref())).transpose()?,
        reasons: match reasons {
            Some(reasons) => reasons,
            None if writes_a_time => check_reasons(&checks, freshness),
            None => Vec::new(),
        },
        clash: clash_view(env, &checks)?,
        last_synced_at: if writes_a_time { last_synced(freshness) } else { None },
        changed,
    };
    Ok((card, action, token))
}

// ---------------------------------------------------------------------------
// A click on a card

/// What a confirmed card did.
#[derive(Debug, Clone, PartialEq)]
pub enum Decided {
    /// Written (or written before), refused or failed: the result for the AI turn and the card.
    Ended { result: ToolResult, card: Card },
    /// The target or the checks changed since the card: a new card with a new token (AC-35).
    Changed { card: Card, action: PendingAction, token: String },
    NeedsSync,
}

fn denied_decision(env: &Env, turn_id: [u8; 16], call_id: &str, spec: &ToolSpec, missing: &'static str) -> Result<Decided, Message> {
    let (result, card) = denied_card(env, turn_id, call_id, spec, missing)?;
    Ok(Decided::Ended { result, card })
}

/// `denied` for a click: the result and the card.
pub fn denied_card(env: &Env, turn_id: [u8; 16], call_id: &str, spec: &ToolSpec, missing: &'static str) -> Result<(ToolResult, Card), Message> {
    match denied(env, turn_id, call_id, spec, missing)? {
        Outcome::Result { result, mut cards, .. } => Ok((result, cards.pop().unwrap_or(Card::Denied { permission: missing.to_owned() }))),
        _ => Err(internal("a refusal gives a result")),
    }
}

/// The tool whose permissions a confirmed action needs: a chooser row books like `create_appointment`.
pub fn write_spec(action: &PendingAction, spec: &'static ToolSpec) -> &'static ToolSpec {
    match action {
        PendingAction::ChooseBook { .. } | PendingAction::Create { chooser: true, .. } => tools::spec_of(Tool::CreateAppointment),
        _ => spec,
    }
}

/// Runs a confirmed card's action: a create, move, cancel or a chooser row's booking. `spec`
/// is the tool the card was for.
pub fn confirm(
    env: &Env,
    handles: &mut Handles,
    turn_id: [u8; 16],
    call_id: &str,
    spec: &'static ToolSpec,
    action: &PendingAction,
    freshness: Option<Freshness>,
) -> Result<Decided, Message> {
    let spec = write_spec(action, spec);
    if let Some(missing) = tools::missing_permission(&tools::fresh_permissions(env.db, env.user_id)?, spec) {
        return denied_decision(env, turn_id, call_id, spec, missing);
    }
    let (write, kind, shown, chooser) = match *action {
        PendingAction::Create { patient, doctor, at, checks, chooser } => (Write::Create { patient, doctor, at }, Action::Create, checks, chooser),
        PendingAction::ChooseBook { patient, doctor, at, checks } => (Write::Create { patient, doctor, at }, Action::Create, checks, true),
        PendingAction::Move { appointment, doctor, at, checks } => (Write::Move { appointment, doctor, at }, Action::Move, checks, false),
        PendingAction::Cancel { appointment } => (Write::Cancel { appointment }, Action::Cancel, Checks::default(), false),
        PendingAction::Choose { .. } | PendingAction::ChooseNone | PendingAction::Found { .. } | PendingAction::Payment(_) => return Err(internal("not a booking")),
    };
    let freshness = match (kind, freshness) {
        (Action::Cancel, _) => Freshness::Fresh,
        (_, Some(freshness)) => freshness,
        (_, None) => return Ok(Decided::NeedsSync),
    };
    let row = matches!(action, PendingAction::ChooseBook { .. });
    if row && freshness != Freshness::Fresh {
        // T6.4: a check that could not run turns a row's click into the card.
        let (card, action, token) = confirmation(env, action.clone(), freshness, None, false)?;
        return Ok(Decided::Changed { card, action, token });
    }
    let check_not_run = matches!(freshness, Freshness::NotChecked { .. });
    let (patient, doctor, at, target) = match write {
        Write::Create { patient, doctor, at } => (patient, doctor, at, None),
        Write::Move { appointment, doctor, at } => (appointment.patient, doctor, at, Some(appointment)),
        Write::Cancel { appointment } | Write::Undo { appointment } => {
            (appointment.patient, appointment.doctor, appointment.scheduled_at, Some(appointment))
        }
    };
    let moving = target.map(|t| t.id);
    let outcome = booking::run(
        env.db,
        env.user_id,
        Some((turn_id, call_id)),
        write,
        Flags { confirmed: true, clash_warning: shown.clash(), check_not_run, origin: env.origin, logged_at: env.log_time() },
        env.now,
        |tx| {
            if let Some(missing) = tools::missing_permission(&tools::fresh_permissions(tx, env.user_id)?, spec) {
                return Ok(Err(Refused::Permission(missing)));
            }
            if let Some(target) = target {
                if booking::is_done(tx, &target.id)? {
                    return Ok(Err(Refused::Done));
                }
                // Any change to the appointment since the card voids its click (FR-38).
                match booking::find(tx, &target.id)? {
                    Some(now) if now == target => {}
                    Some(now) => return Ok(Err(Refused::Changed(Some(now)))),
                    None => return Ok(Err(Refused::Gone)),
                }
            }
            if kind == Action::Cancel {
                return Ok(Ok(()));
            }
            let checks = checks_at(env, tx, &patient, doctor.as_ref(), at, moving.as_ref())?;
            Ok(if checks == shown { Ok(()) } else { Err(Refused::Changed(target)) })
        },
    )?;
    match outcome {
        Ok(done) => {
            let view = patient_view(env, &patient)?.ok_or_else(|| internal("patient gone"))?;
            let mut body = if kind == Action::Cancel {
                json!({ "status": "cancelled" })
            } else {
                let appointment = done.appointment.ok_or_else(|| internal("written without an id"))?;
                let handle = handles.handle(Target::Appointment(appointment)).map_err(|_| internal("appointment handle"))?;
                let (date, time) = result_when(env, at);
                let status = if kind == Action::Create { "booked" } else { "moved" };
                json!({ "status": status, "appointment": handle, "date": date, "time": time, "conflict": shown.clash() })
            };
            if chooser {
                let handle = handles.handle(Target::Patient(patient)).map_err(|_| internal("chosen patients have handles"))?;
                body = json!({ "handle": handle, "booking": body });
            }
            Ok(Decided::Ended {
                result: result(call_id, ResultStatus::Succeeded, Some(body), ""),
                card: Card::Done {
                    action: kind,
                    patient: view,
                    slot: slot(env.db, at, doctor.as_ref())?,
                    undo_token: None,
                    undo_until: None,
                    automatic: false,
                    already: done.already,
                },
            })
        }
        Err(Refused::Permission(missing)) => denied_decision(env, turn_id, call_id, spec, missing),
        Err(Refused::Gone) => Ok(Decided::Ended {
            result: result(call_id, ResultStatus::Failed, None, "not_found"),
            card: Card::Failed { key: "assistant.errors.appointmentGone".into() },
        }),
        Err(Refused::Done) => Ok(Decided::Ended {
            result: result(call_id, ResultStatus::Failed, None, "appointment_done"),
            card: Card::Failed { key: "assistant.errors.changed".into() },
        }),
        Err(Refused::Changed(now)) => {
            // Nothing written; a new card shows the state as it is now.
            let action = match (action.clone(), now) {
                (PendingAction::Move { doctor, at, checks, .. }, Some(appointment)) => PendingAction::Move { appointment, doctor, at, checks },
                (PendingAction::Cancel { .. }, Some(appointment)) => PendingAction::Cancel { appointment },
                (other, _) => other,
            };
            let (card, action, token) = confirmation(env, action, freshness, None, !row)?;
            Ok(Decided::Changed { card, action, token })
        }
    }
}

/// Why a confirmed write did not run.
enum Refused {
    Permission(&'static str),
    /// The appointment was cancelled meanwhile.
    Gone,
    /// The appointment was marked done meanwhile (FR-27).
    Done,
    /// The appointment (as it is now, if it was the target) or the checks changed.
    Changed(Option<Stored>),
}

/// Reasons a card shows for its checks.
fn check_reasons(checks: &Checks, freshness: Freshness) -> Vec<Reason> {
    let mut reasons = Vec::new();
    if matches!(freshness, Freshness::NotChecked { .. }) {
        reasons.push("notChecked");
    }
    if checks.clash() {
        reasons.push("clash");
    }
    if checks.same_day {
        reasons.push("sameDay");
    }
    if checks.closed_day {
        reasons.push("closedDay");
    }
    reasons
}

/// Records «انصراف» on a write card (db-design step 4).
pub fn record_cancelled(env: &Env, turn_id: [u8; 16], call_id: &str, spec: &'static ToolSpec, action: &PendingAction) -> Result<(), Message> {
    let spec = write_spec(action, spec);
    let (patient, appointment, at, clash_warning) = match action {
        PendingAction::Create { patient, at, checks, .. } => (Some(*patient), None, Some(*at), checks.clash()),
        PendingAction::Move { appointment, at, checks, .. } => (Some(appointment.patient), Some(appointment.id), Some(*at), checks.clash()),
        PendingAction::Cancel { appointment } => (Some(appointment.patient), Some(appointment.id), Some(appointment.scheduled_at), false),
        PendingAction::Payment(payment::Pending::Record { asked, .. }) => (Some(asked.patient), None, None, false),
        PendingAction::Choose { .. } | PendingAction::ChooseBook { .. } | PendingAction::ChooseNone | PendingAction::Found { .. } | PendingAction::Payment(_) => return Ok(()),
    };
    history::record_action(
        env.db,
        &ActionRow {
            turn: Some((turn_id, call_id)),
            user_id: env.user_id,
            tool: spec.name,
            outcome: "cancelled",
            confirmed: false,
            patient_id: patient,
            appointment_id: appointment,
            scheduled_at: at,
            payment: None,
            clash_warning,
            check_not_run: false,
            missing_permission: "",
            origin: env.origin,
        },
        env.log_time(),
    )
}

/// Undoes the colleague's own assistant booking (FR-28): `ai.use` only, the appointment
/// unchanged since the booking.
pub fn undo(env: &Env, booked: &Stored) -> Result<Result<Card, Card>, Message> {
    let outcome = booking::run(
        env.db,
        env.user_id,
        None,
        Write::Undo { appointment: *booked },
        Flags { confirmed: true, clash_warning: false, check_not_run: false, origin: env.origin, logged_at: env.log_time() },
        env.now,
        |tx| {
            if !tools::fresh_permissions(tx, env.user_id)?.iter().any(|p| p == roles::AI_USE) {
                return Ok(Err(Card::Denied { permission: roles::AI_USE.to_owned() }));
            }
            if booking::find(tx, &booked.id)? != Some(*booked) {
                return Ok(Err(Card::Failed { key: "assistant.errors.changed".into() }));
            }
            Ok(Ok(()))
        },
    )?;
    Ok(outcome.map(|_| Card::Cancelled { action: Action::Undo }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_patient_names_come_from_the_colleagues_text() {
        assert_eq!(own_names("آقای رضا احمدی رو فردا نوبت بده", "رضا احمدی"), ("رضا".into(), "احمدی".into()));
        assert_eq!(own_names("احمدي فردا", "احمدی"), (String::new(), "احمدی".into()), "folded match, last name only");
        assert_eq!(own_names("یه نوبت برای فردا", "رضا احمدی"), (String::new(), String::new()), "not typed: nothing");
    }

    #[test]
    fn page_events_name_their_fields_in_camel_case() {
        let slot = SlotView { at: 1, doctor_id: None, doctor_name: String::new() };
        let patient = PatientView {
            id: String::new(),
            first_name: String::new(),
            last_name: String::new(),
            father_name: String::new(),
            file_number: None,
            birth_date: String::new(),
            masked_phone: String::new(),
            next_appointment: None,
        };
        let clash = ClashView::Doctor { slot: slot.clone(), patient_name: "x".into(), file_number: Some(7), taken: vec![] };
        let done = Card::Done {
            action: Action::Create,
            patient,
            slot,
            undo_token: Some("t".into()),
            undo_until: Some(2),
            automatic: true,
            already: false,
        };
        let event = crate::assistant::Event::Card { call_id: "c".into(), card: done };
        let clash = serde_json::to_value(clash).unwrap();
        let event = serde_json::to_value(event).unwrap();
        assert_eq!((clash["kind"].as_str(), clash["patientName"].as_str(), clash["fileNumber"].as_i64()), (Some("doctor"), Some("x"), Some(7)));
        assert_eq!((event["kind"].as_str(), event["callId"].as_str()), (Some("card"), Some("c")));
        let card = &event["card"];
        assert_eq!((card["type"].as_str(), card["undoToken"].as_str(), card["undoUntil"].as_i64()), (Some("done"), Some("t"), Some(2)));
    }
}

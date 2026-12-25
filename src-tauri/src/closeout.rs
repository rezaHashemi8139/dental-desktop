//! Closing a patient's visit in one save (the close-visit page): the treatments done, each with
//! its fee, the payment taken now, the next appointment, and the visit's appointment marked done.
//! Everything is written in one transaction, or nothing is.
//!
//! The page first asks for a one-time token (`begin`), which binds the patient and the visit's
//! appointment; the save names no existing record, only new ones. Each part needs the permission
//! it needs anywhere else, and a part the session may not record refuses the whole save (never
//! dropped). A token that was used returns the first result again and writes nothing, so a double
//! click or a retry saves once. Fees and the payment stay on this computer like every financial
//! record; the treatments, the new appointment and the done mark sync.

use std::cell::RefCell;
use std::collections::VecDeque;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::appointments::{self, AppointmentInput};
use crate::auth::SessionInfo;
use crate::invoices::round_money;
use crate::message::Message;
use crate::patients::{self, Recorder, TreatmentInput};
use crate::payments::{self, PaymentInput, KIND_PAYMENT};
use crate::roles::{self, APPOINTMENTS_CREATE, APPOINTMENTS_EDIT, APPOINTMENTS_VIEW, FINANCE_RECORD, FINANCE_VIEW, TREATMENTS_CREATE};
use crate::secure;
use crate::treatment_fees::{self, FeeInput};

/// The most treatments one close-out may record.
pub const MAX_CLOSEOUT_TREATMENTS: usize = 20;
/// Tokens kept per session; issuing one more forgets the oldest.
const MAX_TOKENS: usize = 16;

/// Parts of the page an error belongs to (the `section` value of a refusal).
pub const SECTION_TREATMENTS: &str = "treatments";
pub const SECTION_PAYMENT: &str = "payment";
pub const SECTION_NEXT_APPOINTMENT: &str = "nextAppointment";
/// The visit's appointment and its done mark.
pub const SECTION_APPOINTMENT: &str = "appointment";

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn in_section(section: &'static str) -> impl Fn(Message) -> Message {
    move |message| message.with("section", section)
}

fn in_row(index: usize) -> impl Fn(Message) -> Message {
    move |message| message.with("section", SECTION_TREATMENTS).with("row", index)
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| Message::new(not_found))
}

/// Refuses a part of the close-out the session may not record, naming the permission and the part.
fn require(session: &SessionInfo, permission: &'static str, section: &'static str) -> Result<(), Message> {
    if roles::can(session, permission) {
        return Ok(());
    }
    Err(Message::new("closeout.errors.denied").with("permission", permission).with("section", section))
}

/// Whether `id` is a user of this computer who is a doctor.
fn is_local_doctor(db: &Connection, id: &[u8; 16]) -> Result<bool, Message> {
    db.query_row("SELECT EXISTS (SELECT 1 FROM users WHERE id = ?1 AND is_doctor = 1)", [id], |row| row.get(0))
        .map_err(internal)
}

fn check_doctor(db: &Connection, id: Option<&str>, invalid: &str) -> Result<(), Message> {
    let Some(hex_id) = id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let doctor = parse_id(hex_id, invalid)?;
    if !is_local_doctor(db, &doctor)? {
        return Err(Message::new(invalid));
    }
    Ok(())
}

/// A treatment's fee as typed on the page.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseoutFee {
    pub amount: f64,
    #[serde(default)]
    pub discount: f64,
}

/// One new treatment. Its fee is one of three: `fee`, `no_charge`, or neither ("not recorded",
/// only for a session that may not record fees).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseoutTreatment {
    #[serde(default)]
    pub performed_by: Option<String>,
    pub performed_at: i64,
    #[serde(default)]
    pub treatment_type_id: Option<String>,
    #[serde(default)]
    pub tooth: String,
    #[serde(default)]
    pub procedure: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub fee: Option<CloseoutFee>,
    #[serde(default)]
    pub no_charge: bool,
}

/// The payment taken now: always a payment (no refund, no discount).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseoutPayment {
    pub amount: f64,
    pub method: String,
    pub paid_at: i64,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub notes: String,
    /// The user confirmed that an amount above the debt is an advance payment.
    #[serde(default)]
    pub advance: bool,
}

/// The next appointment, new.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseoutAppointment {
    #[serde(default)]
    pub doctor_id: Option<String>,
    pub scheduled_at: i64,
}

/// What the page saves. The patient and the visit's appointment come from the token.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseoutInput {
    pub token: String,
    #[serde(default)]
    pub treatments: Vec<CloseoutTreatment>,
    #[serde(default)]
    pub payment: Option<CloseoutPayment>,
    #[serde(default)]
    pub next_appointment: Option<CloseoutAppointment>,
    #[serde(default)]
    pub mark_appointment_done: bool,
}

/// What a close-out saved.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseoutResult {
    pub treatment_ids: Vec<String>,
    pub payment_id: Option<String>,
    pub appointment_id: Option<String>,
    /// The visit's appointment was marked done by this close-out.
    pub marked_done: bool,
    /// The token had been used: nothing was written this time.
    pub already_saved: bool,
    /// What the patient owes now; only for a session that may see finances.
    pub debt_after: Option<f64>,
}

#[derive(Debug, Clone)]
enum TokenState {
    Pending,
    Saved(CloseoutResult),
}

#[derive(Debug, Clone)]
struct Token {
    id: [u8; 16],
    patient: [u8; 16],
    visit_appointment: Option<[u8; 16]>,
    data_epoch: u64,
    state: TokenState,
}

/// A session's close-out tokens, in memory only: never stored, logged or sent anywhere else.
/// Cleared when the session locks, dropped with it at logout.
#[derive(Debug, Default)]
pub struct Tokens(RefCell<VecDeque<Token>>);

impl Tokens {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn issue(&self, token: Token) {
        let mut tokens = self.0.borrow_mut();
        if tokens.len() >= MAX_TOKENS {
            tokens.pop_front();
        }
        tokens.push_back(token);
    }

    /// The token, if this session issued it for the same data (no restore or clearing since).
    fn find(&self, id: &[u8; 16], data_epoch: u64) -> Option<Token> {
        self.0.borrow().iter().find(|t| &t.id == id && t.data_epoch == data_epoch).cloned()
    }

    fn saved(&self, id: &[u8; 16], result: &CloseoutResult) {
        if let Some(token) = self.0.borrow_mut().iter_mut().find(|t| &t.id == id) {
            token.state = TokenState::Saved(result.clone());
        }
    }
}

/// Starts closing the visit of `patient_id`, from its appointment `visit_appointment_id` if given,
/// and returns the token the save needs. The appointment must be the patient's, not cancelled and
/// not after today; it is bound only for a session that may see appointments.
pub fn begin(
    db: &Connection,
    session: &SessionInfo,
    tokens: &Tokens,
    data_epoch: u64,
    patient_id: &str,
    visit_appointment_id: Option<&str>,
    now: i64,
) -> Result<String, Message> {
    if ![TREATMENTS_CREATE, FINANCE_RECORD, APPOINTMENTS_CREATE].iter().any(|p| roles::can(session, p)) {
        return Err(Message::new("roles.errors.denied"));
    }
    let patient = parse_id(patient_id, "patients.errors.notFound")?;
    if patients::get_patient(db, &patient)?.is_none() {
        return Err(Message::new("patients.errors.notFound"));
    }
    let visit_appointment = match visit_appointment_id {
        Some(id) if roles::can(session, APPOINTMENTS_VIEW) => {
            let id = parse_id(id, "appointments.errors.notFound")?;
            appointments::check_visit(db, &id, &patient, now)?;
            Some(id)
        }
        _ => None,
    };
    let id = *secure::random_bytes::<16>();
    tokens.issue(Token { id, patient, visit_appointment, data_epoch, state: TokenState::Pending });
    Ok(hex::encode(id))
}

/// What the patient owes now, for a session that may see it.
fn debt_for(db: &Connection, session: &SessionInfo, patient: &[u8]) -> Result<Option<f64>, Message> {
    if !roles::can(session, FINANCE_VIEW) {
        return Ok(None);
    }
    payments::debt(db, patient, None).map(Some)
}

/// Checks every part the session asks to save against its permissions, before anything is read or written.
fn check_permissions(session: &SessionInfo, input: &CloseoutInput) -> Result<(), Message> {
    if !input.treatments.is_empty() {
        require(session, TREATMENTS_CREATE, SECTION_TREATMENTS)?;
    }
    if input.treatments.iter().any(|t| t.fee.is_some() || t.no_charge) {
        require(session, FINANCE_RECORD, SECTION_TREATMENTS)?;
    }
    if input.payment.is_some() {
        require(session, FINANCE_RECORD, SECTION_PAYMENT)?;
    }
    if input.next_appointment.is_some() {
        require(session, APPOINTMENTS_CREATE, SECTION_NEXT_APPOINTMENT)?;
    }
    if input.mark_appointment_done {
        require(session, APPOINTMENTS_EDIT, SECTION_APPOINTMENT)?;
    }
    Ok(())
}

/// Checks the new treatments' doctors and fees, and the payment and appointment fields that need
/// no transaction; the rest of their rules run when they are written.
fn check_parts(db: &Connection, session: &SessionInfo, input: &CloseoutInput) -> Result<(), Message> {
    if input.treatments.len() > MAX_CLOSEOUT_TREATMENTS {
        return Err(Message::new("closeout.errors.tooManyTreatments")
            .with("max", MAX_CLOSEOUT_TREATMENTS)
            .with("section", SECTION_TREATMENTS));
    }
    let records_fees = roles::can(session, FINANCE_RECORD);
    for (index, treatment) in input.treatments.iter().enumerate() {
        check_doctor(db, treatment.performed_by.as_deref(), "treatments.errors.invalidPerformer").map_err(in_row(index))?;
        match (treatment.fee, treatment.no_charge) {
            (Some(_), true) => return Err(in_row(index)(Message::new("closeout.errors.feeOrNoCharge"))),
            (None, false) if records_fees => return Err(in_row(index)(Message::new("closeout.errors.feeOrNoCharge"))),
            (Some(fee), false) => treatment_fees::check(db, session, None, Some(fee_input(fee))).map_err(in_row(index))?,
            _ => {}
        }
    }
    if let Some(payment) = &input.payment {
        if !payments::is_valid_amount(payment.amount) {
            return Err(Message::new("payments.errors.invalidAmount").with("section", SECTION_PAYMENT));
        }
    }
    if let Some(appointment) = &input.next_appointment {
        check_doctor(db, appointment.doctor_id.as_deref(), "appointments.errors.invalidDoctor")
            .map_err(in_section(SECTION_NEXT_APPOINTMENT))?;
    }
    Ok(())
}

fn fee_input(fee: CloseoutFee) -> FeeInput {
    FeeInput { amount: fee.amount, discount: fee.discount }
}

/// Saves the close-out `input` in one transaction (see the module). Refused, with nothing written
/// and the token still usable, if any part fails.
pub fn save(
    db: &Connection,
    session: &SessionInfo,
    tokens: &Tokens,
    data_epoch: u64,
    input: &CloseoutInput,
    computer_name: &str,
    now: i64,
) -> Result<CloseoutResult, Message> {
    if session.locked {
        return Err(Message::new("auth.errors.locked"));
    }
    let token_id = parse_id(&input.token, "closeout.errors.expired")?;
    let token = tokens.find(&token_id, data_epoch).ok_or_else(|| Message::new("closeout.errors.expired"))?;
    if let TokenState::Saved(result) = token.state {
        return Ok(CloseoutResult { already_saved: true, debt_after: debt_for(db, session, &token.patient)?, ..result });
    }

    check_permissions(session, input)?;
    if patients::get_patient(db, &token.patient)?.is_none() {
        return Err(Message::new("closeout.errors.patientGone"));
    }
    check_parts(db, session, input)?;
    let marks_done = match (input.mark_appointment_done, token.visit_appointment) {
        (false, _) => false,
        (true, None) => {
            return Err(Message::new("closeout.errors.noVisitAppointment").with("section", SECTION_APPOINTMENT));
        }
        (true, Some(id)) => {
            !appointments::check_visit(db, &id, &token.patient, now).map_err(in_section(SECTION_APPOINTMENT))?
        }
    };
    let has_records = !input.treatments.is_empty() || input.payment.is_some() || input.next_appointment.is_some();
    if !has_records && !marks_done {
        let key = if input.mark_appointment_done { "closeout.errors.alreadyDone" } else { "closeout.errors.empty" };
        return Err(Message::new(key));
    }

    let tx = db.unchecked_transaction().map_err(internal)?;
    let result = write(&tx, session, &token, input, marks_done, computer_name, now)?;
    tx.commit().map_err(internal)?;
    tokens.saved(&token_id, &result);
    Ok(result)
}

/// The writes of `save`, in order: treatments with their fees, the payment (against the debt
/// they make), the next appointment, then the done mark, last.
fn write(
    db: &Connection,
    session: &SessionInfo,
    token: &Token,
    input: &CloseoutInput,
    marks_done: bool,
    computer_name: &str,
    now: i64,
) -> Result<CloseoutResult, Message> {
    let patient_id = hex::encode(token.patient);
    let recorder = Recorder { user_id: &session.user_id, computer_name };
    let mut treatment_ids = Vec::with_capacity(input.treatments.len());
    for (index, treatment) in input.treatments.iter().enumerate() {
        let saved = patients::write_treatment(
            db,
            None,
            &TreatmentInput {
                patient_id: patient_id.clone(),
                performed_by: treatment.performed_by.clone(),
                performed_at: treatment.performed_at,
                treatment_type_id: treatment.treatment_type_id.clone(),
                tooth: treatment.tooth.clone(),
                procedure: treatment.procedure.clone(),
                notes: treatment.notes.clone(),
            },
            &recorder,
            now,
        )
        .map_err(in_row(index))?;
        if let Some(fee) = treatment.fee {
            treatment_fees::set(db, session, &saved.id, Some(fee_input(fee)), now).map_err(in_row(index))?;
        }
        treatment_ids.push(saved.id);
    }

    let payment_id = match &input.payment {
        None => None,
        Some(payment) => {
            let owed = payments::debt(db, &token.patient, None)?;
            if round_money(payment.amount) > owed && !payment.advance {
                return Err(Message::new("closeout.errors.advanceRequired").with("section", SECTION_PAYMENT));
            }
            let payment = PaymentInput {
                patient_id: patient_id.clone(),
                kind: KIND_PAYMENT.into(),
                amount: payment.amount,
                discount: 0.0,
                method: payment.method.clone(),
                paid_at: payment.paid_at,
                reference: payment.reference.clone(),
                notes: payment.notes.clone(),
            };
            Some(payments::write(db, session, None, &payment, now).map_err(in_section(SECTION_PAYMENT))?.id)
        }
    };

    let appointment_id = match &input.next_appointment {
        None => None,
        Some(next) => {
            let appointment =
                AppointmentInput { patient_id: patient_id.clone(), doctor_id: next.doctor_id.clone(), scheduled_at: next.scheduled_at };
            let saved = appointments::save(db, None, &appointment, &session.user_id, now).map_err(in_section(SECTION_NEXT_APPOINTMENT))?;
            Some(saved.id)
        }
    };

    if marks_done {
        let visit = token.visit_appointment.ok_or_else(|| internal("no visit appointment"))?;
        // Checked again here, as the last guard: nothing else changes the row under the session's lock.
        appointments::check_visit(db, &visit, &token.patient, now).map_err(in_section(SECTION_APPOINTMENT))?;
        if !appointments::mark_done(db, &visit, &token.patient, now)? {
            return Err(internal("visit appointment not marked done"));
        }
    }

    Ok(CloseoutResult {
        treatment_ids,
        payment_id,
        appointment_id,
        marked_done: marks_done,
        already_saved: false,
        debt_after: debt_for(db, session, &token.patient)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;
    use crate::patients::PatientInput;
    use crate::roles::{
        APPOINTMENTS_CANCEL, FINANCE_MANAGE_ALL, PATIENTS_VIEW, TREATMENTS_VIEW,
    };
    use crate::{sync, treatment_types};

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    /// A fixed "now"; the tests move whole days away from it, so the time zone does not matter.
    const NOW: i64 = 1_766_000_000_000;
    const EPOCH: u64 = 1;
    const USER: [u8; 16] = [7; 16];
    const DOCTOR: [u8; 16] = [1; 16];
    const NOT_A_DOCTOR: [u8; 16] = [2; 16];
    /// Every table a close-out writes to.
    const TABLES: &[&str] = &["treatments", "treatment_fees", "patient_payments", "appointments"];

    struct Clinic {
        db: Connection,
        tokens: Tokens,
        patient: String,
        type_id: String,
    }

    fn clinic(name: &str) -> Clinic {
        let dir = std::env::temp_dir().join(format!("dental-closeout-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[21u8; 32]).unwrap();
        localdb::add_user(&db, &DOCTOR, "drreza", "Reza", true, 1).unwrap();
        localdb::add_user(&db, &NOT_A_DOCTOR, "mina", "Mina", false, 1).unwrap();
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
        let patient = patients::save_patient(&db, None, &input, 1000).unwrap().id;
        db.execute("UPDATE patients SET sync_state = 'synced'", []).unwrap();
        let type_id = treatment_types::test_type(&db);
        Clinic { db, tokens: Tokens::default(), patient, type_id }
    }

    fn session_with(permissions: &[&str]) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode(USER),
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

    /// Everything the page can save.
    fn everyone() -> SessionInfo {
        session_with(&[
            PATIENTS_VIEW,
            TREATMENTS_VIEW,
            TREATMENTS_CREATE,
            APPOINTMENTS_VIEW,
            APPOINTMENTS_CREATE,
            APPOINTMENTS_EDIT,
            APPOINTMENTS_CANCEL,
            FINANCE_VIEW,
            FINANCE_RECORD,
            FINANCE_MANAGE_ALL,
        ])
    }

    fn without(permission: &str) -> SessionInfo {
        let mut session = everyone();
        session.permissions.retain(|p| p != permission);
        session
    }

    fn treatment(clinic: &Clinic, fee: Option<f64>) -> CloseoutTreatment {
        CloseoutTreatment {
            performed_by: Some(hex::encode(DOCTOR)),
            performed_at: NOW,
            treatment_type_id: Some(clinic.type_id.clone()),
            tooth: "36".into(),
            procedure: String::new(),
            notes: String::new(),
            fee: fee.map(|amount| CloseoutFee { amount, discount: 0.0 }),
            no_charge: fee.is_none(),
        }
    }

    fn payment(amount: f64) -> CloseoutPayment {
        CloseoutPayment {
            amount,
            method: "pos".into(),
            paid_at: NOW,
            reference: String::new(),
            notes: String::new(),
            advance: false,
        }
    }

    fn next_appointment() -> CloseoutAppointment {
        CloseoutAppointment { doctor_id: Some(hex::encode(DOCTOR)), scheduled_at: NOW + 14 * DAY_MS }
    }

    fn input(token: &str) -> CloseoutInput {
        CloseoutInput {
            token: token.into(),
            treatments: vec![],
            payment: None,
            next_appointment: None,
            mark_appointment_done: false,
        }
    }

    /// Today's appointment of the clinic's patient.
    fn todays_appointment(clinic: &Clinic, at: i64) -> String {
        let input = AppointmentInput { patient_id: clinic.patient.clone(), doctor_id: None, scheduled_at: at };
        let booked = appointments::save(&clinic.db, None, &input, &hex::encode(USER), at - DAY_MS).unwrap();
        clinic.db.execute("UPDATE appointments SET sync_state = 'synced'", []).unwrap();
        booked.id
    }

    fn begin_for(clinic: &Clinic, session: &SessionInfo, appointment: Option<&str>) -> Result<String, Message> {
        begin(&clinic.db, session, &clinic.tokens, EPOCH, &clinic.patient, appointment, NOW)
    }

    fn save_as(clinic: &Clinic, session: &SessionInfo, input: &CloseoutInput) -> Result<CloseoutResult, Message> {
        save(&clinic.db, session, &clinic.tokens, EPOCH, input, "FRONT-DESK", NOW)
    }

    fn rows(db: &Connection, table: &str) -> i64 {
        db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).unwrap()
    }

    /// Rows of the tables a close-out writes, and the appointments waiting to sync.
    fn snapshot(clinic: &Clinic) -> Vec<i64> {
        let mut counts: Vec<i64> = TABLES.iter().map(|t| rows(&clinic.db, t)).collect();
        counts.push(
            clinic.db.query_row("SELECT count(*) FROM appointments WHERE sync_state <> 'synced'", [], |row| row.get(0)).unwrap(),
        );
        counts
    }

    fn appointment_row(db: &Connection, id: &str) -> (String, i64) {
        db.query_row("SELECT status, updated_at FROM appointments WHERE id = ?1", [hex::decode(id).unwrap()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap()
    }

    fn param<'a>(message: &'a Message, name: &str) -> Option<&'a str> {
        message.params.get(name).and_then(|v| v.as_str())
    }

    #[test]
    fn saves_a_whole_visit_in_one_go() {
        let clinic = clinic("whole");
        let visit = todays_appointment(&clinic, NOW);
        let session = everyone();
        let token = begin_for(&clinic, &session, Some(&visit)).unwrap();
        let mut request = input(&token);
        request.treatments = vec![treatment(&clinic, Some(4_000_000.0)), treatment(&clinic, None)];
        request.payment = Some(payment(4_000_000.0));
        request.next_appointment = Some(next_appointment());
        request.mark_appointment_done = true;

        let saved = save_as(&clinic, &session, &request).unwrap();
        assert_eq!(saved.treatment_ids.len(), 2);
        assert!(saved.payment_id.is_some() && saved.appointment_id.is_some() && saved.marked_done);
        assert_eq!(saved.debt_after, Some(0.0));
        assert_eq!(rows(&clinic.db, "treatment_fees"), 1, "no fee for the free treatment");
        assert_eq!(appointment_row(&clinic.db, &visit).0, appointments::STATUS_DONE);

        // Every new row is recorded by the session's user.
        let recorders: Vec<Vec<u8>> = clinic
            .db
            .prepare(
                "SELECT recorded_by FROM treatments UNION ALL SELECT recorded_by FROM treatment_fees
                 UNION ALL SELECT recorded_by FROM patient_payments UNION ALL SELECT recorded_by FROM appointments",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(recorders.iter().all(|r| r == &USER.to_vec()), "{recorders:?}");

        // The treatments, the new appointment and the done mark wait to sync; fees and payments never do.
        let waiting: i64 = clinic
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM treatments WHERE sync_state = 'new')
                      + (SELECT count(*) FROM appointments WHERE sync_state IN ('new', 'changed'))",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(waiting, 4);
        assert!(localdb::LOCAL_ONLY_TABLES.contains(&"treatment_fees") && localdb::LOCAL_ONLY_TABLES.contains(&"patient_payments"));
    }

    #[test]
    fn a_used_token_returns_the_first_result_and_writes_nothing() {
        let clinic = clinic("token");
        let session = everyone();
        let token = begin_for(&clinic, &session, None).unwrap();
        let mut request = input(&token);
        request.treatments = vec![treatment(&clinic, Some(100.0))];
        let first = save_as(&clinic, &session, &request).unwrap();
        let before = snapshot(&clinic);

        let again = save_as(&clinic, &session, &request).unwrap();
        assert!(again.already_saved);
        assert_eq!(again.treatment_ids, first.treatment_ids);
        assert_eq!(snapshot(&clinic), before);

        // Unknown, from another data epoch, or cleared at lock: refused.
        let unknown = save_as(&clinic, &session, &input(&"ab".repeat(16))).unwrap_err();
        assert_eq!(unknown.key, "closeout.errors.expired");
        let other_epoch = save(&clinic.db, &session, &clinic.tokens, EPOCH + 1, &request, "PC", NOW).unwrap_err();
        assert_eq!(other_epoch.key, "closeout.errors.expired");
        clinic.tokens.clear();
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "closeout.errors.expired");
        assert_eq!(snapshot(&clinic), before);
    }

    #[test]
    fn keeps_sixteen_tokens() {
        let clinic = clinic("tokens");
        let session = everyone();
        let first = begin_for(&clinic, &session, None).unwrap();
        for _ in 0..MAX_TOKENS {
            begin_for(&clinic, &session, None).unwrap();
        }
        let mut request = input(&first);
        request.next_appointment = Some(next_appointment());
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "closeout.errors.expired");
    }

    #[test]
    fn a_failed_save_writes_nothing_and_the_token_works_once_corrected() {
        let clinic = clinic("rollback");
        let visit = todays_appointment(&clinic, NOW);
        let session = everyone();
        let token = begin_for(&clinic, &session, Some(&visit)).unwrap();
        let before = snapshot(&clinic);
        let (_, visit_updated) = appointment_row(&clinic.db, &visit);

        // The payment is above the debt the new fee makes, without the advance tick.
        let mut request = input(&token);
        request.treatments = vec![treatment(&clinic, Some(1000.0))];
        request.payment = Some(payment(1500.0));
        request.next_appointment = Some(next_appointment());
        request.mark_appointment_done = true;
        let refused = save_as(&clinic, &session, &request).unwrap_err();
        assert_eq!((refused.key.as_str(), param(&refused, "section")), ("closeout.errors.advanceRequired", Some(SECTION_PAYMENT)));
        assert_eq!(snapshot(&clinic), before);
        assert_eq!(appointment_row(&clinic.db, &visit), (appointments::STATUS_SCHEDULED.into(), visit_updated));
        assert!(sync::outbox(&clinic.db).unwrap().is_empty());

        // A next appointment in the past rolls everything back too.
        let mut past = request.clone();
        past.payment = None;
        past.next_appointment = Some(CloseoutAppointment { doctor_id: None, scheduled_at: NOW - DAY_MS });
        let refused = save_as(&clinic, &session, &past).unwrap_err();
        assert_eq!((refused.key.as_str(), param(&refused, "section")), ("appointments.errors.inPast", Some(SECTION_NEXT_APPOINTMENT)));
        assert_eq!(snapshot(&clinic), before);

        // With the tick: saved as a credit, once.
        request.payment.as_mut().unwrap().advance = true;
        let saved = save_as(&clinic, &session, &request).unwrap();
        assert_eq!(saved.debt_after, Some(-500.0));
        assert!(save_as(&clinic, &session, &request).unwrap().already_saved);
        assert_eq!(rows(&clinic.db, "patient_payments"), 1);
    }

    #[test]
    fn refuses_each_part_without_its_permission() {
        let clinic = clinic("permissions");
        let visit = todays_appointment(&clinic, NOW);
        let before = snapshot(&clinic);
        let token = begin_for(&clinic, &everyone(), Some(&visit)).unwrap();
        let cases: Vec<(&str, &str, Box<dyn Fn(&mut CloseoutInput)>)> = vec![
            (TREATMENTS_CREATE, SECTION_TREATMENTS, Box::new(|r| r.treatments = vec![treatment(&clinic, Some(10.0))])),
            (FINANCE_RECORD, SECTION_TREATMENTS, Box::new(|r| r.treatments = vec![treatment(&clinic, Some(10.0))])),
            (FINANCE_RECORD, SECTION_TREATMENTS, Box::new(|r| r.treatments = vec![treatment(&clinic, None)])),
            (FINANCE_RECORD, SECTION_PAYMENT, Box::new(|r| r.payment = Some(payment(10.0)))),
            (APPOINTMENTS_CREATE, SECTION_NEXT_APPOINTMENT, Box::new(|r| r.next_appointment = Some(next_appointment()))),
            (APPOINTMENTS_EDIT, SECTION_APPOINTMENT, Box::new(|r| r.mark_appointment_done = true)),
        ];
        for (permission, section, fill) in cases {
            let mut request = input(&token);
            request.next_appointment = Some(next_appointment());
            fill(&mut request);
            let mut session = without(permission);
            if permission == APPOINTMENTS_CREATE {
                session.permissions.retain(|p| p != APPOINTMENTS_EDIT);
                request.mark_appointment_done = false;
            }
            let refused = save_as(&clinic, &session, &request).unwrap_err();
            assert_eq!(refused.key, "closeout.errors.denied", "{permission}");
            assert_eq!((param(&refused, "permission"), param(&refused, "section")), (Some(permission), Some(section)));
            assert_eq!(snapshot(&clinic), before, "{permission}");
        }

        // A locked session is refused.
        let mut locked = everyone();
        locked.locked = true;
        let mut request = input(&token);
        request.next_appointment = Some(next_appointment());
        assert_eq!(save_as(&clinic, &locked, &request).unwrap_err().key, "auth.errors.locked");
        // Opening the page needs one of the three entry permissions.
        assert_eq!(begin_for(&clinic, &session_with(&[PATIENTS_VIEW, FINANCE_VIEW]), None).unwrap_err().key, "roles.errors.denied");
    }

    #[test]
    fn the_fee_is_given_or_free_or_left_to_finance() {
        let clinic = clinic("fees");
        let finance = everyone();
        let token = begin_for(&clinic, &finance, None).unwrap();
        let mut request = input(&token);
        let mut neither = treatment(&clinic, None);
        neither.no_charge = false;
        request.treatments = vec![treatment(&clinic, Some(10.0)), neither.clone()];
        let refused = save_as(&clinic, &finance, &request).unwrap_err();
        assert_eq!((refused.key.as_str(), refused.params.get("row").and_then(|v| v.as_u64())), ("closeout.errors.feeOrNoCharge", Some(1)));
        let mut both = treatment(&clinic, Some(10.0));
        both.no_charge = true;
        request.treatments = vec![both];
        assert_eq!(save_as(&clinic, &finance, &request).unwrap_err().key, "closeout.errors.feeOrNoCharge");
        let mut over = treatment(&clinic, Some(10.0));
        over.fee.as_mut().unwrap().discount = 11.0;
        request.treatments = vec![over];
        assert_eq!(save_as(&clinic, &finance, &request).unwrap_err().key, "treatments.errors.invalidDiscount");

        // Without finance.record, "not recorded" is the only state.
        let doctor = without(FINANCE_RECORD);
        request.treatments = vec![neither];
        let saved = save_as(&clinic, &doctor, &request).unwrap();
        assert_eq!((saved.treatment_ids.len(), rows(&clinic.db, "treatment_fees")), (1, 0));
    }

    #[test]
    fn checks_doctors_count_and_shape() {
        let clinic = clinic("shape");
        let session = everyone();
        let token = begin_for(&clinic, &session, None).unwrap();
        let mut request = input(&token);
        let mut by_staff = treatment(&clinic, Some(10.0));
        by_staff.performed_by = Some(hex::encode(NOT_A_DOCTOR));
        request.treatments = vec![treatment(&clinic, Some(10.0)), by_staff];
        let refused = save_as(&clinic, &session, &request).unwrap_err();
        assert_eq!((refused.key.as_str(), param(&refused, "section")), ("treatments.errors.invalidPerformer", Some(SECTION_TREATMENTS)));

        request.treatments = vec![];
        request.next_appointment = Some(CloseoutAppointment { doctor_id: Some(hex::encode(NOT_A_DOCTOR)), ..next_appointment() });
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "appointments.errors.invalidDoctor");

        request.next_appointment = None;
        request.treatments = vec![treatment(&clinic, Some(10.0)); MAX_CLOSEOUT_TREATMENTS + 1];
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "closeout.errors.tooManyTreatments");

        request.treatments = vec![];
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "closeout.errors.empty");
        assert_eq!(rows(&clinic.db, "treatments"), 0);

        // The input names no record and no recorder: anything unknown is refused.
        let token_json = serde_json::json!(token);
        for extra in [
            serde_json::json!({ "token": token_json, "patientId": clinic.patient }),
            serde_json::json!({ "token": token_json, "payment": { "amount": 10, "method": "cash", "paidAt": NOW, "kind": "refund" } }),
            serde_json::json!({ "token": token_json, "payment": { "amount": 10, "method": "cash", "paidAt": NOW, "discount": 5 } }),
            serde_json::json!({ "token": token_json, "nextAppointment": { "scheduledAt": NOW, "id": "00" } }),
            serde_json::json!({ "token": token_json, "treatments": [{ "performedAt": NOW, "recordedBy": "00" }] }),
            serde_json::json!({ "token": token_json, "markAppointmentDone": true, "appointmentId": "00" }),
        ] {
            assert!(serde_json::from_value::<CloseoutInput>(extra.clone()).is_err(), "{extra}");
        }
    }

    #[test]
    fn marks_only_the_bound_appointment_done() {
        let clinic = clinic("done");
        let session = everyone();
        let visit = todays_appointment(&clinic, NOW);
        let tomorrow = todays_appointment(&clinic, NOW + 2 * DAY_MS);
        let before = snapshot(&clinic);

        // Bound at opening: another patient's, cancelled or later than today refuses the token.
        assert_eq!(begin_for(&clinic, &session, Some(&tomorrow)).unwrap_err().key, appointments::AFTER_TODAY_ERROR);
        let stranger = begin(&clinic.db, &session, &clinic.tokens, EPOCH, &hex::encode([9u8; 16]), Some(&visit), NOW);
        assert_eq!(stranger.unwrap_err().key, "patients.errors.notFound");

        // The flag with no appointment bound is refused, never ignored.
        let unbound = begin_for(&clinic, &session, None).unwrap();
        let mut request = input(&unbound);
        request.mark_appointment_done = true;
        let refused = save_as(&clinic, &session, &request).unwrap_err();
        assert_eq!((refused.key.as_str(), param(&refused, "section")), ("closeout.errors.noVisitAppointment", Some(SECTION_APPOINTMENT)));
        // Nor bound without appointments.view.
        let blind = session_with(&[PATIENTS_VIEW, TREATMENTS_VIEW, TREATMENTS_CREATE, APPOINTMENTS_EDIT]);
        let blind_token = begin_for(&clinic, &blind, Some(&visit)).unwrap();
        let mut request = input(&blind_token);
        request.mark_appointment_done = true;
        assert_eq!(save_as(&clinic, &blind, &request).unwrap_err().key, "closeout.errors.noVisitAppointment");
        assert_eq!(snapshot(&clinic), before);

        // Only the done mark: valid, writes nothing else.
        let token = begin_for(&clinic, &session, Some(&visit)).unwrap();
        let mut only_done = input(&token);
        only_done.mark_appointment_done = true;
        let saved = save_as(&clinic, &session, &only_done).unwrap();
        assert!(saved.marked_done && saved.treatment_ids.is_empty());
        assert_eq!(rows(&clinic.db, "treatments") + rows(&clinic.db, "patient_payments"), 0);
        let (status, updated_at) = appointment_row(&clinic.db, &visit);
        assert_eq!(status, appointments::STATUS_DONE);

        // Already done: the flag alone writes nothing; with other parts, they save and it stays done.
        clinic.db.execute("UPDATE appointments SET sync_state = 'synced'", []).unwrap();
        let again = begin_for(&clinic, &session, Some(&visit)).unwrap();
        let mut flag_only = input(&again);
        flag_only.mark_appointment_done = true;
        assert_eq!(save_as(&clinic, &session, &flag_only).unwrap_err().key, "closeout.errors.alreadyDone");
        assert!(sync::outbox(&clinic.db).unwrap().is_empty());
        flag_only.treatments = vec![treatment(&clinic, Some(10.0))];
        let forgotten = save_as(&clinic, &session, &flag_only).unwrap();
        assert!(!forgotten.marked_done);
        assert_eq!(appointment_row(&clinic.db, &visit), (appointments::STATUS_DONE.into(), updated_at));
    }

    #[test]
    fn refuses_when_the_bound_appointment_changed_and_keeps_the_token() {
        let clinic = clinic("moved");
        let session = everyone();
        let visit = todays_appointment(&clinic, NOW);
        let token = begin_for(&clinic, &session, Some(&visit)).unwrap();
        let mut request = input(&token);
        request.treatments = vec![treatment(&clinic, Some(10.0))];
        request.mark_appointment_done = true;
        let before = snapshot(&clinic);

        // Moved past today (an edit here, or a pull).
        let id = hex::decode(&visit).unwrap();
        clinic.db.execute("UPDATE appointments SET scheduled_at = ?2 WHERE id = ?1", rusqlite::params![id, NOW + 2 * DAY_MS]).unwrap();
        let refused = save_as(&clinic, &session, &request).unwrap_err();
        assert_eq!((refused.key.as_str(), param(&refused, "section")), (appointments::AFTER_TODAY_ERROR, Some(SECTION_APPOINTMENT)));
        // Moved to another patient, then cancelled.
        clinic.db.execute("UPDATE appointments SET scheduled_at = ?2, patient_id = ?3 WHERE id = ?1", rusqlite::params![id, NOW, [9u8; 16]]).unwrap();
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "appointments.errors.notFound");
        clinic.db.execute("UPDATE appointments SET patient_id = ?2, deleted_at = ?3 WHERE id = ?1", rusqlite::params![id, hex::decode(&clinic.patient).unwrap(), NOW]).unwrap();
        assert_eq!(save_as(&clinic, &session, &request).unwrap_err().key, "appointments.errors.notFound");
        assert_eq!(snapshot(&clinic), before);

        // The token is still pending: without the tick, the rest saves once.
        request.mark_appointment_done = false;
        assert!(!save_as(&clinic, &session, &request).unwrap().already_saved);
        assert_eq!(rows(&clinic.db, "treatments"), 1);
    }

    #[test]
    fn shows_the_debt_only_to_who_may_see_finances() {
        let clinic = clinic("debt");
        let nurse = session_with(&[PATIENTS_VIEW, TREATMENTS_VIEW, TREATMENTS_CREATE]);
        let token = begin_for(&clinic, &nurse, None).unwrap();
        let mut request = input(&token);
        let mut unpriced = treatment(&clinic, None);
        unpriced.no_charge = false;
        request.treatments = vec![unpriced];
        assert_eq!(save_as(&clinic, &nurse, &request).unwrap().debt_after, None);
        assert_eq!(save_as(&clinic, &nurse, &request).unwrap().debt_after, None);
    }
}

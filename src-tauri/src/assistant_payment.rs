//! A patient's payment through «دندان هوشمند» (spec-payment-doctor.md, db-design-payment.md). The model
//! only passes on what the colleague said; here the amount is read, the card is built from this
//! computer's records, and one click records the payment, its log row and its history line together.
//! Nothing about debts, warnings or the picked method goes back to the AI turn (FR-112).

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::assistant_history::{self as history, ActionRow, CardRow, NewMessage};
use crate::assistant_run::{self as run, Card, Env, Outcome, PatientView, PendingAction, TurnFacts};
use crate::assistant_server::{ResultStatus, ToolResult};
use crate::assistant_tools::{self as tools, FormOnly, PaymentCall, ToolSpec, Unit};
use crate::invoices::round_money;
use crate::message::Message;
use crate::payments::{self, PaymentInput, PaymentRecord, KIND_PAYMENT, METHODS};
use crate::roles;

/// Below this an amount is more likely short for thousands or millions: «۵۰۰ تومن», «دو تومن» (FR-104).
const SMALL_AMOUNT_TOMAN: i64 = 10_000;
/// Amounts are stored in rials.
const RIALS_PER_TOMAN: i64 = 10;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// The currency the page shows amounts in, as far as payments by the assistant know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Currency {
    #[serde(rename = "IRT")]
    Toman,
    #[serde(rename = "IRR")]
    Rial,
}

impl Currency {
    /// By the page's id (src/i18n/currency.ts); None for any other currency.
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "IRT" => Some(Self::Toman),
            "IRR" => Some(Self::Rial),
            _ => None,
        }
    }
}

/// One way to read an unclear amount: `amount` in rials, offered in `unit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Offer {
    amount: i64,
    unit: Currency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Reading {
    /// In rials.
    Clear(i64),
    Ask(Vec<Offer>),
    Refused(&'static str),
}

/// What `amount`, as the colleague said it, means (FR-103, FR-104). `amount` is at least 1 and at most
/// `payments::MAX_AMOUNT` (assistant_tools.rs), so nothing here overflows.
fn read_amount(amount: i64, unit: Unit, currency: Currency) -> Reading {
    let whole = amount % RIALS_PER_TOMAN == 0;
    if unit == Unit::Rial && !whole {
        return Reading::Refused("amount_not_whole");
    }
    let toman = if unit == Unit::Rial { amount / RIALS_PER_TOMAN } else { amount };
    let in_toman = |toman: i64| Offer { amount: toman * RIALS_PER_TOMAN, unit: Currency::Toman };
    let mut offers: Vec<Offer> = if toman < SMALL_AMOUNT_TOMAN {
        let larger = [toman * 1_000, toman * 1_000_000];
        larger.into_iter().filter(|toman| *toman >= SMALL_AMOUNT_TOMAN).map(in_toman).collect()
    } else if unit == Unit::Unstated && currency == Currency::Rial {
        let rial = whole.then_some(Offer { amount, unit: Currency::Rial });
        std::iter::once(in_toman(toman)).chain(rial).collect()
    } else {
        let amount = toman * RIALS_PER_TOMAN;
        return if payments::is_valid_amount(amount as f64) { Reading::Clear(amount) } else { Reading::Refused("invalid_arguments") };
    };
    offers.retain(|offer| payments::is_valid_amount(offer.amount as f64));
    if offers.is_empty() { Reading::Refused("invalid_arguments") } else { Reading::Ask(offers) }
}

/// Why a payment can only be recorded in the form (FR-113).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FormReason {
    Refund,
    Discount,
    OtherDay,
    /// The message had a photo.
    Photo,
    /// «هیچ‌کدام» in the amount question.
    Amount,
    /// «تغییر در فرم».
    Edit,
}

impl From<FormOnly> for FormReason {
    fn from(reason: FormOnly) -> Self {
        match reason {
            FormOnly::Refund => Self::Refund,
            FormOnly::Discount => Self::Discount,
            FormOnly::OtherDay => Self::OtherDay,
        }
    }
}

/// An amount to pick, shown in full in `unit`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AmountOption {
    pub token: String,
    pub amount: f64,
    pub unit: Currency,
}

/// The same amount from the same patient, recorded today already.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Repeated {
    pub at: i64,
    pub recorded_by: String,
}

/// What the colleague sees of a payment. Amounts are stored amounts (rials).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "step")]
pub enum PaymentCard {
    /// «کدام مبلغ؟»
    Amount { patient: PatientView, options: Vec<AmountOption>, none_token: String },
    Confirm {
        token: String,
        patient: PatientView,
        amount: f64,
        method: Option<&'static str>,
        /// What the patient owes now; below 0 for a credit.
        debt: f64,
        /// The part above the debt: recorded only with the advance tick.
        excess: f64,
        repeated: Option<Repeated>,
        /// The card replaced one whose patient's account changed (AC-211).
        changed: bool,
    },
    /// Only the payment form can record it; what is not clear is left empty.
    Form { patient: PatientView, reason: FormReason, amount: Option<f64>, method: Option<&'static str> },
    Recorded {
        patient: PatientView,
        amount: f64,
        method: String,
        paid_at: i64,
        debt: f64,
        undo_token: Option<String>,
        /// Unix milliseconds after which the undo is refused.
        undo_until: Option<i64>,
    },
    Undone { patient: PatientView, amount: f64, debt: f64 },
    Cancelled { patient: PatientView, amount: f64 },
}

impl PaymentCard {
    /// The history's outcome and patient of the card; never an amount (FR-114).
    pub fn outcome(&self) -> (&'static str, &PatientView) {
        match self {
            Self::Amount { patient, .. } | Self::Confirm { patient, .. } | Self::Form { patient, .. } => ("shown", patient),
            Self::Recorded { patient, .. } | Self::Undone { patient, .. } => ("succeeded", patient),
            Self::Cancelled { patient, .. } => ("cancelled", patient),
        }
    }
}

/// The payment a card is about. `amount` in rials.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Asked {
    pub patient: [u8; 16],
    pub amount: i64,
    pub method: Option<&'static str>,
}

/// What a click on a payment card does; bound to the card's token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pending {
    /// `account`: what the card showed is based on; anything else now voids its click (AC-211).
    Record { asked: Asked, account: Account },
    /// One reading of an unclear amount: leads to the confirmation card.
    PickAmount(Asked),
    /// «هیچ‌کدام».
    NoAmount { patient: [u8; 16], method: Option<&'static str> },
}

/// The only two things a click may add (FR-108): the method and the tick for an amount above the debt.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PaymentClick {
    pub method: Option<String>,
    #[serde(default)]
    pub advance: bool,
}

/// The patient's account on this computer. The debt alone is not enough: a new fee and a new payment
/// of the same amount cancel out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Account {
    debt: f64,
    /// How many, and the sum of their `updated_at`.
    payments: (i64, i64),
    fees: (i64, i64),
    /// When the same amount was received today already.
    repeated_at: Option<i64>,
}

impl Account {
    fn excess(&self, amount: i64) -> f64 {
        round_money(amount as f64 - self.debt.max(0.0)).max(0.0)
    }
}

/// The account now, and the repeated payment it knows the time of (FR-107).
fn read_account(env: &Env, asked: &Asked) -> Result<(Account, Option<Repeated>), Message> {
    let sums = |sql: &str| env.db.query_row(sql, [asked.patient], |row| Ok((row.get(0)?, row.get(1)?))).map_err(internal);
    let ((from, to), _) = run::local_day(env, env.now)?;
    let repeated = env
        .db
        .query_row(
            "SELECT p.paid_at, coalesce(nullif(u.full_name, ''), u.username, '')
             FROM patient_payments p LEFT JOIN users u ON u.id = p.recorded_by
             WHERE p.patient_id = ?1 AND p.paid_at >= ?2 AND p.paid_at < ?3 AND p.kind = ?4 AND p.amount = ?5
             ORDER BY p.paid_at DESC LIMIT 1",
            params![asked.patient, from, to, KIND_PAYMENT, asked.amount as f64],
            |row| Ok(Repeated { at: row.get(0)?, recorded_by: row.get(1)? }),
        )
        .optional()
        .map_err(internal)?;
    let account = Account {
        debt: payments::debt(env.db, &asked.patient, None)?,
        payments: sums("SELECT count(*), coalesce(sum(updated_at), 0) FROM patient_payments WHERE patient_id = ?1")?,
        fees: sums(
            "SELECT count(*), coalesce(sum(f.updated_at), 0) FROM treatment_fees f JOIN treatments t ON t.id = f.treatment_id
             WHERE t.patient_id = ?1 AND t.deleted_at IS NULL",
        )?,
        repeated_at: repeated.as_ref().map(|repeated| repeated.at),
    };
    Ok((account, repeated))
}

/// The confirmation card from the records as they are now, its action and its new token.
fn confirmation(env: &Env, asked: Asked, patient: PatientView, changed: bool) -> Result<(Card, PendingAction, String), Message> {
    let (account, repeated) = read_account(env, &asked)?;
    let token = run::token();
    let card = PaymentCard::Confirm {
        token: token.clone(),
        patient,
        amount: asked.amount as f64,
        method: asked.method,
        debt: account.debt,
        excess: account.excess(asked.amount),
        repeated,
        changed,
    };
    Ok((Card::Payment(card), PendingAction::Payment(Pending::Record { asked, account }), token))
}

/// Runs `record_payment`: the card to confirm, a question about the amount, or the form's card. It saves
/// nothing. `currency` is the one the turn started with.
pub fn start(env: &Env, turn: &TurnFacts, call_id: &str, call: &PaymentCall) -> Result<Outcome, Message> {
    let Some(currency) = turn.currency else {
        return Ok(run::stopped(call_id, ResultStatus::Failed, "not_offered", Vec::new()));
    };
    let Some(patient) = run::patient_view(env, &call.patient)? else {
        return Ok(run::stopped(call_id, ResultStatus::Failed, "not_found", Vec::new()));
    };
    let reading = call.amount.map(|amount| read_amount(amount, call.unit, currency));
    let reason = call.form_only.map(FormReason::from).or(turn.photo.then_some(FormReason::Photo));
    if let Some(reason) = reason {
        let amount = match reading {
            Some(Reading::Clear(amount)) => Some(amount as f64),
            _ => None,
        };
        let card = Card::Payment(PaymentCard::Form { patient, reason, amount, method: call.method });
        return Ok(run::succeeded(call_id, json!({ "status": "shown" }), vec![card]));
    }
    let asked = |amount| Asked { patient: call.patient, amount, method: call.method };
    match reading {
        Some(Reading::Clear(amount)) => {
            let (card, action, token) = confirmation(env, asked(amount), patient, false)?;
            Ok(Outcome::Hold { card, actions: vec![(token, action)] })
        }
        Some(Reading::Ask(offers)) => {
            let mut actions = Vec::new();
            let options = offers
                .into_iter()
                .map(|offer| {
                    let token = run::token();
                    actions.push((token.clone(), PendingAction::Payment(Pending::PickAmount(asked(offer.amount)))));
                    AmountOption { token, amount: offer.amount as f64, unit: offer.unit }
                })
                .collect();
            let none_token = run::token();
            actions.push((none_token.clone(), PendingAction::Payment(Pending::NoAmount { patient: call.patient, method: call.method })));
            Ok(Outcome::Hold { card: Card::Payment(PaymentCard::Amount { patient, options, none_token }), actions })
        }
        Some(Reading::Refused(code)) => Ok(run::stopped(call_id, ResultStatus::Failed, code, Vec::new())),
        None => Ok(run::stopped(call_id, ResultStatus::Failed, "invalid_arguments", Vec::new())),
    }
}

/// What a click on a payment card did.
pub enum Clicked {
    /// Saved, together with its history line: nothing that can fail is left to do.
    Recorded { result: ToolResult, card: PaymentCard, payment: PaymentRecord },
    /// This call was decided before: nothing is saved, and it already has its history line.
    Already { result: ToolResult, card: Card },
    /// Nothing saved by this click: the card says why, and still needs its history line.
    Ended { result: ToolResult, card: Card },
    /// Nothing saved: another card waits now.
    Replaced { card: Card, action: PendingAction, token: String },
}

fn gone(call_id: &str) -> Clicked {
    Clicked::Ended {
        result: run::result(call_id, ResultStatus::Failed, None, "not_found"),
        card: Card::Failed { key: "assistant.errors.patientGone".into() },
    }
}

/// What a payment card needs at every click, first what is missing (FR-108).
fn missing(db: &Connection, env: &Env, spec: &ToolSpec) -> Result<Option<&'static str>, Message> {
    refused(db, env, &[roles::AI_USE, spec.ai_permission, spec.app_permission])
}

/// A picked amount: its confirmation card. That shows the debt, so the permissions are read again.
pub fn pick(env: &Env, turn_id: [u8; 16], call_id: &str, spec: &'static ToolSpec, asked: Asked) -> Result<Clicked, Message> {
    if let Some(missing) = missing(env.db, env, spec)? {
        let (result, card) = run::denied_card(env, turn_id, call_id, spec, missing)?;
        return Ok(Clicked::Ended { result, card });
    }
    let Some(patient) = run::patient_view(env, &asked.patient)? else {
        return Ok(gone(call_id));
    };
    let (card, action, token) = confirmation(env, asked, patient, false)?;
    Ok(Clicked::Replaced { card, action, token })
}

/// The card that only offers the form.
pub fn form_card(env: &Env, patient: &[u8; 16], reason: FormReason, amount: Option<i64>, method: Option<&'static str>) -> Result<Card, Message> {
    Ok(match run::patient_view(env, patient)? {
        Some(patient) => Card::Payment(PaymentCard::Form { patient, reason, amount: amount.map(|amount| amount as f64), method }),
        None => Card::Failed { key: "assistant.errors.patientGone".into() },
    })
}

pub fn cancelled_card(env: &Env, asked: &Asked) -> Result<Card, Message> {
    Ok(match run::patient_view(env, &asked.patient)? {
        Some(patient) => Card::Payment(PaymentCard::Cancelled { patient, amount: asked.amount as f64 }),
        None => Card::Failed { key: "assistant.errors.patientGone".into() },
    })
}

/// `method` as the app knows it, or a refusal (AC-207).
pub fn known_method(method: &str) -> Result<&'static str, Message> {
    METHODS.iter().find(|known| **known == method).copied().ok_or_else(|| Message::new("payments.errors.invalidMethod"))
}

/// `missing_permission`, with `mobile.use` for what comes from the phone (FR-120).
fn refused(db: &Connection, env: &Env, needed: &[&'static str]) -> Result<Option<&'static str>, Message> {
    let permissions = tools::fresh_permissions(db, env.user_id)?;
    let phone = (env.origin == history::ORIGIN_PHONE).then_some(roles::MOBILE_USE);
    Ok(needed.iter().copied().chain(phone).find(|needed| !permissions.iter().any(|p| p == needed)))
}

fn row<'a>(env: &Env<'a>, tool: &'static str, turn: Option<([u8; 16], &'a str)>, patient: [u8; 16]) -> ActionRow<'a> {
    ActionRow {
        turn,
        user_id: env.user_id,
        tool,
        outcome: "succeeded",
        confirmed: true,
        patient_id: Some(patient),
        appointment_id: None,
        scheduled_at: None,
        payment: None,
        clash_warning: false,
        check_not_run: false,
        missing_permission: "",
        origin: env.origin,
    }
}

fn payment_id(payment: &PaymentRecord) -> Result<[u8; 16], Message> {
    hex::decode(&payment.id).ok().and_then(|id| id.try_into().ok()).ok_or_else(|| internal("bad payment id"))
}

fn recorded_card(env: &Env, patient: &[u8; 16], payment: &PaymentRecord) -> Result<PaymentCard, Message> {
    Ok(PaymentCard::Recorded {
        patient: run::patient_view(env, patient)?.ok_or_else(|| internal("patient gone"))?,
        amount: payment.amount,
        method: payment.method.clone(),
        paid_at: payment.paid_at,
        debt: payments::debt(env.db, patient, None)?,
        undo_token: None,
        undo_until: None,
    })
}

/// The result of a call that was already decided: nothing is written again (FR-109).
/// Without the permissions (`allowed`) the card shows neither the amount nor the debt.
fn already(env: &Env, call_id: &str, patient: &[u8; 16], earlier: &history::Recorded, allowed: bool) -> Result<Clicked, Message> {
    let expired = Card::Failed { key: "assistant.errors.cardExpired".into() };
    if earlier.outcome != "succeeded" {
        return Ok(Clicked::Already { result: run::result(call_id, ResultStatus::Cancelled, None, ""), card: expired });
    }
    let payment = earlier.payment.map(|id| payments::get(env.db, &id)).transpose()?.flatten();
    let card = match payment {
        Some(payment) if allowed => Card::Payment(recorded_card(env, patient, &payment)?),
        _ => expired,
    };
    Ok(Clicked::Already { result: recorded_result(call_id), card })
}

fn recorded_result(call_id: &str) -> ToolResult {
    run::result(call_id, ResultStatus::Succeeded, Some(json!({ "status": "recorded" })), "")
}

/// The confirmed click (db-design-payment.md section 2): the payment, its log row and its history line in
/// one transaction. An error leaves nothing behind, so the same click may be tried again.
#[allow(clippy::too_many_arguments)]
pub fn record(
    env: &Env,
    conversation: &[u8; 16],
    turn_id: [u8; 16],
    call_id: &str,
    spec: &'static ToolSpec,
    asked: &Asked,
    shown: &Account,
    click: &PaymentClick,
) -> Result<Clicked, Message> {
    // Every read below goes through this one connection, so it is part of the transaction.
    let tx = env.db.unchecked_transaction().map_err(internal)?;
    if let Some(earlier) = history::recorded(&tx, &turn_id, call_id)? {
        let allowed = missing(&tx, env, spec)?.is_none();
        return already(env, call_id, &asked.patient, &earlier, allowed);
    }
    if let Some(missing) = missing(&tx, env, spec)? {
        drop(tx);
        let (result, card) = run::denied_card(env, turn_id, call_id, spec, missing)?;
        return Ok(Clicked::Ended { result, card });
    }
    let Some(patient) = run::patient_view(env, &asked.patient)? else {
        return Ok(gone(call_id));
    };
    let method = match &click.method {
        Some(method) => Some(known_method(method)?),
        None => asked.method,
    };
    let (account, _) = read_account(env, asked)?;
    if account != *shown {
        // The new card keeps the picked method; the tick was for the old excess and is asked for again.
        let (card, action, token) = confirmation(env, Asked { method, ..*asked }, patient, true)?;
        return Ok(Clicked::Replaced { card, action, token });
    }
    if account.excess(asked.amount) > 0.0 && !click.advance {
        return Err(Message::new("closeout.errors.advanceRequired"));
    }
    let method = method.ok_or_else(|| Message::new("assistant.payment.methodMissing"))?;
    let input = PaymentInput {
        patient_id: hex::encode(asked.patient),
        kind: KIND_PAYMENT.to_owned(),
        amount: asked.amount as f64,
        discount: 0.0,
        method: method.to_owned(),
        paid_at: env.now,
        reference: String::new(),
        notes: String::new(),
    };
    let payment = payments::write(&tx, env.session, None, &input, env.now)?;
    let logged = ActionRow {
        payment: Some((payment_id(&payment)?, payment.amount)),
        ..row(env, spec.name, Some((turn_id, call_id)), asked.patient)
    };
    history::record_action(&tx, &logged, env.log_time())?;
    let card = recorded_card(env, &asked.patient, &payment)?;
    write_line(&tx, env, conversation, spec.name, asked.patient)?;
    tx.commit().map_err(internal)?;
    Ok(Clicked::Recorded { result: recorded_result(call_id), card, payment })
}

fn write_line(db: &Connection, env: &Env, conversation: &[u8; 16], tool: &'static str, patient: [u8; 16]) -> Result<(), Message> {
    let line = CardRow { tool, outcome: "succeeded", patient_id: Some(patient), ..CardRow::default() };
    history::add_message(db, conversation, env.user_id, &NewMessage::Card(&line), env.now)
}

/// Takes back `kept`, a payment this colleague recorded a moment ago, if nobody changed it since (FR-110).
/// Ok(Err(..)) is a refusal, whose card still needs its history line; an error leaves everything as it was.
pub fn undo(env: &Env, conversation: &[u8; 16], kept: &PaymentRecord) -> Result<Result<Card, Card>, Message> {
    let patient: [u8; 16] = hex::decode(&kept.patient_id).ok().and_then(|id| id.try_into().ok()).ok_or_else(|| internal("bad patient id"))?;
    let id = payment_id(kept)?;
    let tx = env.db.unchecked_transaction().map_err(internal)?;
    if let Some(missing) = refused(&tx, env, &[roles::AI_USE, roles::FINANCE_RECORD])? {
        let denied = ActionRow { outcome: "denied", confirmed: false, missing_permission: missing, ..row(env, history::UNDO_PAYMENT, None, patient) };
        history::record_action(&tx, &denied, env.log_time())?;
        tx.commit().map_err(internal)?;
        return Ok(Err(Card::Denied { permission: missing.to_owned() }));
    }
    if payments::get(&tx, &id)?.as_ref() != Some(kept) || kept.recorded_by != env.user_id {
        return Ok(Err(Card::Failed { key: "assistant.payment.undoChanged".into() }));
    }
    payments::delete(&tx, env.session, &kept.id)?;
    history::record_action(
        &tx,
        &ActionRow { payment: Some((id, kept.amount)), ..row(env, history::UNDO_PAYMENT, None, patient) },
        env.log_time(),
    )?;
    write_line(&tx, env, conversation, history::UNDO_PAYMENT, patient)?;
    let card = PaymentCard::Undone {
        patient: run::patient_view(env, &patient)?.ok_or_else(|| internal("patient gone"))?,
        amount: kept.amount,
        debt: payments::debt(&tx, &patient, None)?,
    };
    tx.commit().map_err(internal)?;
    Ok(Ok(Card::Payment(card)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AC-206: what each amount means, in toman; offers are in the unit they are shown in.
    #[test]
    fn amounts_are_read_by_the_app() {
        use Currency::{Rial, Toman};
        let toman = |amount: i64| Reading::Clear(amount * 10);
        let ask = |offers: &[(i64, Currency)]| {
            Reading::Ask(offers.iter().map(|&(shown, unit)| Offer { amount: if unit == Toman { shown * 10 } else { shown }, unit }).collect())
        };
        for setting in [Toman, Rial] {
            assert_eq!(read_amount(2_000_000, Unit::Toman, setting), toman(2_000_000));
            assert_eq!(read_amount(20_000_000, Unit::Rial, setting), toman(2_000_000));
            assert_eq!(read_amount(500, Unit::Toman, setting), ask(&[(500_000, Toman), (500_000_000, Toman)]));
            assert_eq!(read_amount(2, Unit::Unstated, setting), ask(&[(2_000_000, Toman)]), "2,000 is still too small");
            assert_eq!(read_amount(50_000, Unit::Rial, setting), ask(&[(5_000_000, Toman), (5_000_000_000, Toman)]), "5,000 toman");
            assert_eq!(read_amount(1_000_005, Unit::Rial, setting), Reading::Refused("amount_not_whole"));
            assert_eq!(read_amount(9_999, Unit::Toman, setting), ask(&[(9_999_000, Toman), (9_999_000_000, Toman)]));
            assert_eq!(read_amount(10_000, Unit::Toman, setting), toman(10_000));
            // The app's maximum is in rials.
            assert_eq!(read_amount(100_000_000_000_000, Unit::Toman, setting), toman(100_000_000_000_000));
            assert_eq!(read_amount(100_000_000_000_001, Unit::Toman, setting), Reading::Refused("invalid_arguments"));
        }
        assert_eq!(read_amount(2_000_000, Unit::Unstated, Toman), toman(2_000_000));
        assert_eq!(read_amount(2_000_000, Unit::Unstated, Rial), ask(&[(2_000_000, Toman), (2_000_000, Rial)]));
        assert_eq!(read_amount(1_000_005, Unit::Unstated, Rial), ask(&[(1_000_005, Toman)]), "the rial reading is no whole toman");
        assert_eq!(read_amount(1_000_000_000_000_000, Unit::Unstated, Rial), ask(&[(1_000_000_000_000_000, Rial)]), "too much in toman");
    }

    #[test]
    fn only_toman_and_rial_are_known() {
        assert_eq!(["IRT", "IRR", "USD", "auto", ""].map(Currency::from_id), [Some(Currency::Toman), Some(Currency::Rial), None, None, None]);
    }
}

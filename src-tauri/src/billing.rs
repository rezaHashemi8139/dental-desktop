//! The clinic owner's subscription (dental-server BillingService): plans, the
//! subscription in force, and buying one; and topping up the assistant's prepaid balance.
//!
//! Payments are manual for now: the owner transfers the amount to one of the
//! server's accounts and reports it here; an administrator checks it and approves
//! it, which adds the subscription or the amount. Works with a full owner session (renewing
//! early) and with a restricted one (`auth::BillingSession`), whose owner logs in
//! again once a payment is approved.
//!
//! Amounts are Iranian rials; times are unix seconds (0 = none).

use serde::{Deserialize, Serialize};

use crate::api::ApiError;
use crate::auth::{server_error, Context};
use crate::message::Message;
use crate::proto;

fn api_error(error: ApiError) -> Message {
    match error {
        ApiError::Network(_) => Message::new("auth.errors.serverUnreachable"),
        // Only the owner buys; in this context the generic wording would be about computers.
        ApiError::Server { reason, .. } if reason == "not_clinic_owner" => Message::new("billing.errors.ownerOnly"),
        ApiError::Server { code, reason } => server_error(&code, &reason),
    }
}

fn seconds(timestamp: &Option<prost_types::Timestamp>) -> i64 {
    timestamp.as_ref().map(|t| t.seconds).unwrap_or(0)
}

fn id_bytes(id: &str) -> Result<Vec<u8>, Message> {
    hex::decode(id).ok().filter(|bytes| bytes.len() == 16).ok_or_else(|| Message::new("auth.errors.invalidInput"))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// Hex.
    pub id: String,
    pub name: String,
    pub max_clinics: u32,
    pub max_devices_per_clinic: u32,
    pub duration_days: u32,
    /// 0 is free: activated at once, without a transfer.
    pub price_rials: i64,
    /// How many times each owner may buy it; 0 = no limit (e.g. 1 for a free trial).
    pub max_purchases_per_owner: u32,
    /// How many times this owner already has (subscriptions not canceled, plus a
    /// payment waiting for review). Only counted for plans with a limit.
    pub purchased: u32,
}

impl Plan {
    fn from_proto(plan: proto::Plan, purchases: &[proto::PlanPurchases]) -> Self {
        let purchased = purchases.iter().find(|p| p.plan_id == plan.id).map_or(0, |p| p.count);
        Self {
            id: hex::encode(plan.id),
            name: plan.name,
            max_clinics: plan.max_clinics,
            max_devices_per_clinic: plan.max_devices_per_clinic,
            duration_days: plan.duration_days,
            price_rials: plan.price_rials,
            max_purchases_per_owner: plan.max_purchases_per_owner,
            purchased,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    /// Hex.
    pub plan_id: String,
    pub plan_name: String,
    /// As sold, whatever the plan says now.
    pub max_clinics: u32,
    pub max_devices_per_clinic: u32,
    pub starts_at: i64,
    pub ends_at: i64,
}

impl From<proto::Subscription> for Subscription {
    fn from(subscription: proto::Subscription) -> Self {
        Self {
            plan_id: hex::encode(subscription.plan_id),
            plan_name: subscription.plan_name,
            max_clinics: subscription.max_clinics,
            max_devices_per_clinic: subscription.max_devices_per_clinic,
            starts_at: seconds(&subscription.starts_at),
            ends_at: seconds(&subscription.ends_at),
        }
    }
}

/// One of the owner's clinics, and whether the subscription in force covers it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClinicUsage {
    pub name: String,
    pub license_number: String,
    pub city: String,
    pub installation_count: u32,
    pub covered: bool,
}

/// Where to transfer the money.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentAccount {
    /// Hex.
    pub id: String,
    pub bank_name: String,
    pub holder_name: String,
    /// 16 digits, or empty.
    pub card_number: String,
    /// "IR" and 24 digits, or empty.
    pub iban: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PurchaseMode {
    /// From the end of the paid time, at full price (renewing, or a bigger plan next period).
    Extend,
    /// At approval, replacing the subscription in force; its unused time is credited.
    UpgradeNow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PaymentMethod {
    CardToCard,
    BankTransfer,
    /// Nothing to pay (a free plan, or an upgrade the credit covers): approved at once.
    Free,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PaymentStatus {
    Pending,
    Approved,
    Rejected,
    Canceled,
}

impl PurchaseMode {
    fn to_proto(self) -> i32 {
        match self {
            PurchaseMode::Extend => proto::PurchaseMode::Extend as i32,
            PurchaseMode::UpgradeNow => proto::PurchaseMode::UpgradeNow as i32,
        }
    }

    fn from_proto(value: i32) -> Self {
        match proto::PurchaseMode::try_from(value) {
            Ok(proto::PurchaseMode::UpgradeNow) => PurchaseMode::UpgradeNow,
            _ => PurchaseMode::Extend,
        }
    }
}

impl PaymentMethod {
    fn to_proto(self) -> i32 {
        match self {
            PaymentMethod::CardToCard => proto::PaymentMethod::CardToCard as i32,
            PaymentMethod::BankTransfer => proto::PaymentMethod::BankTransfer as i32,
            PaymentMethod::Free => proto::PaymentMethod::Free as i32,
        }
    }

    fn from_proto(value: i32) -> Self {
        match proto::PaymentMethod::try_from(value) {
            Ok(proto::PaymentMethod::BankTransfer) => PaymentMethod::BankTransfer,
            Ok(proto::PaymentMethod::Free) => PaymentMethod::Free,
            _ => PaymentMethod::CardToCard,
        }
    }
}

impl PaymentStatus {
    fn from_proto(value: i32) -> Self {
        match proto::PaymentStatus::try_from(value) {
            Ok(proto::PaymentStatus::Approved) => PaymentStatus::Approved,
            Ok(proto::PaymentStatus::Rejected) => PaymentStatus::Rejected,
            Ok(proto::PaymentStatus::Canceled) => PaymentStatus::Canceled,
            _ => PaymentStatus::Pending,
        }
    }
}

/// A reported payment and what it buys.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Payment {
    /// Hex.
    pub id: String,
    pub plan_name: String,
    /// What it buys, as fixed when it was reported.
    pub max_clinics: u32,
    pub max_devices_per_clinic: u32,
    pub duration_days: u32,
    pub mode: PurchaseMode,
    pub method: PaymentMethod,
    pub status: PaymentStatus,
    pub price_rials: i64,
    pub credit_rials: i64,
    pub amount_rials: i64,
    pub reference: String,
    pub paid_at: i64,
    pub payer_card_last4: String,
    /// The administrator's own words, shown as they are.
    pub rejection_reason: String,
    pub created_at: i64,
    pub reviewed_at: i64,
    /// Set for a top-up of the assistant's balance: then what a plan buys is empty.
    pub ai_top_up: Option<AiTopUp>,
}

/// Which balance a payment tops up.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiTopUp {
    /// Empty: the shared balance, for all clinics.
    pub clinic_name: String,
}

impl From<proto::Payment> for Payment {
    fn from(payment: proto::Payment) -> Self {
        let transfer = match payment.details {
            Some(proto::payment::Details::Transfer(transfer)) => transfer,
            None => proto::ManualTransfer::default(),
        };
        Self {
            id: hex::encode(payment.id),
            plan_name: payment.plan_name,
            max_clinics: payment.max_clinics,
            max_devices_per_clinic: payment.max_devices_per_clinic,
            duration_days: payment.duration_days,
            mode: PurchaseMode::from_proto(payment.mode),
            method: PaymentMethod::from_proto(payment.method),
            status: PaymentStatus::from_proto(payment.status),
            price_rials: payment.price_rials,
            credit_rials: payment.credit_rials,
            amount_rials: payment.amount_rials,
            reference: transfer.reference,
            paid_at: seconds(&transfer.paid_at),
            payer_card_last4: transfer.payer_card_last4,
            rejection_reason: payment.rejection_reason,
            created_at: seconds(&payment.created_at),
            reviewed_at: seconds(&payment.reviewed_at),
            ai_top_up: payment.ai_top_up.map(|top_up| AiTopUp { clinic_name: top_up.clinic_name }),
        }
    }
}

/// Everything the subscription page shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingStatus {
    /// In force now.
    pub current: Option<Subscription>,
    /// Already bought, starting later.
    pub upcoming: Vec<Subscription>,
    /// End of the paid time, renewals included; 0 if none.
    pub paid_until: i64,
    pub clinics: Vec<ClinicUsage>,
    pub pay_to: Vec<PaymentAccount>,
    /// The reported payment for a subscription waiting for an administrator, if any (at most one).
    pub pending_payment: Option<Payment>,
    /// The same for a top-up of the assistant's balance.
    pub pending_ai_top_up: Option<Payment>,
}

pub async fn status(ctx: &Context, token: &str) -> Result<BillingStatus, Message> {
    let response = ctx.api.billing_status(token).await.map_err(api_error)?;
    Ok(BillingStatus {
        current: response.current.map(Subscription::from),
        upcoming: response.upcoming.into_iter().map(Subscription::from).collect(),
        paid_until: seconds(&response.paid_until),
        clinics: response
            .clinics
            .into_iter()
            .map(|clinic| ClinicUsage {
                name: clinic.name,
                license_number: clinic.license_number,
                city: clinic.city,
                installation_count: clinic.installation_count,
                covered: clinic.covered,
            })
            .collect(),
        pay_to: response
            .pay_to
            .into_iter()
            .map(|account| PaymentAccount {
                id: hex::encode(account.id),
                bank_name: account.bank_name,
                holder_name: account.holder_name,
                card_number: account.card_number,
                iban: account.iban,
            })
            .collect(),
        pending_payment: response.pending_payment.map(Payment::from),
        pending_ai_top_up: response.pending_ai_top_up.map(Payment::from),
    })
}

/// Plans for sale, cheapest first.
pub async fn plans(ctx: &Context, token: &str) -> Result<Vec<Plan>, Message> {
    let response = ctx.api.list_plans(token).await.map_err(api_error)?;
    let purchases = response.purchases;
    Ok(response.plans.into_iter().map(|plan| Plan::from_proto(plan, &purchases)).collect())
}

/// What buying `plan_id` costs and the period it buys, if approved now.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    pub price_rials: i64,
    /// The unused value of the subscription in force (upgrading now only).
    pub credit_rials: i64,
    /// What to transfer.
    pub amount_rials: i64,
    pub starts_at: i64,
    pub ends_at: i64,
}

pub async fn quote(ctx: &Context, token: &str, plan_id: &str, mode: PurchaseMode) -> Result<Quote, Message> {
    let request = proto::QuotePaymentRequest { plan_id: id_bytes(plan_id)?, mode: mode.to_proto() };
    let quote = ctx.api.quote_payment(token, &request).await.map_err(api_error)?.quote.unwrap_or_default();
    Ok(Quote {
        price_rials: quote.price_rials,
        credit_rials: quote.credit_rials,
        amount_rials: quote.amount_rials,
        starts_at: seconds(&quote.starts_at),
        ends_at: seconds(&quote.ends_at),
    })
}

/// A transfer the owner made, as typed in the form (src/lib/billing.ts).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferInput {
    pub method: PaymentMethod,
    #[serde(default)]
    pub payment_account_id: String,
    #[serde(default)]
    pub reference: String,
    /// When the money was sent (unix seconds).
    #[serde(default)]
    pub paid_at: i64,
    /// Card to card only.
    #[serde(default)]
    pub payer_card_last4: String,
}

impl TransferInput {
    fn to_proto(&self) -> Result<proto::ManualTransfer, Message> {
        let card_last4 = if self.method == PaymentMethod::CardToCard { self.payer_card_last4.trim() } else { "" };
        Ok(proto::ManualTransfer {
            payment_account_id: id_bytes(&self.payment_account_id)?,
            reference: self.reference.trim().to_owned(),
            paid_at: Some(prost_types::Timestamp { seconds: self.paid_at, nanos: 0 }),
            payer_card_last4: card_last4.to_owned(),
        })
    }
}

/// A purchase: a transfer, or nothing to pay (`PaymentMethod::Free`, transfer fields empty).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentInput {
    pub plan_id: String,
    pub mode: PurchaseMode,
    #[serde(flatten)]
    pub transfer: TransferInput,
}

/// Reports a transfer, which waits for an administrator; with nothing to pay
/// (`PaymentMethod::Free`) the subscription is added at once (status approved).
pub async fn create_payment(ctx: &Context, token: &str, input: &PaymentInput) -> Result<Payment, Message> {
    let details = match input.transfer.method {
        PaymentMethod::Free => None,
        _ => Some(proto::create_payment_request::Details::Transfer(input.transfer.to_proto()?)),
    };
    let request = proto::CreatePaymentRequest {
        plan_id: id_bytes(&input.plan_id)?,
        mode: input.mode.to_proto(),
        method: input.transfer.method.to_proto(),
        details,
    };
    let response = ctx.api.create_payment(token, &request).await.map_err(api_error)?;
    response.payment.map(Payment::from).ok_or_else(|| Message::error("errors.unknown", "payment missing"))
}

/// The owner's payments, newest first.
pub async fn payments(ctx: &Context, token: &str) -> Result<Vec<Payment>, Message> {
    let response = ctx.api.list_my_payments(token).await.map_err(api_error)?;
    Ok(response.payments.into_iter().map(Payment::from).collect())
}

/// Withdraws a payment still waiting for an administrator.
pub async fn cancel_payment(ctx: &Context, token: &str, id: &str) -> Result<Payment, Message> {
    let response = ctx.api.cancel_payment(token, id_bytes(id)?).await.map_err(api_error)?;
    response.payment.map(Payment::from).ok_or_else(|| Message::error("errors.unknown", "payment missing"))
}

/// What the owner paid in advance for the assistant and can still use, in whole rials; can be below 0.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiBalances {
    /// For all clinics, used once a clinic's own is used up.
    pub shared_rials: i64,
    /// Every clinic of the owner, the oldest first.
    pub clinics: Vec<AiClinicBalance>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiClinicBalance {
    /// Hex.
    pub clinic_id: String,
    pub clinic_name: String,
    /// The clinic's own, without the shared one.
    pub balance_rials: i64,
}

/// None from a server that keeps no balances yet.
pub async fn ai_balances(ctx: &Context, token: &str) -> Result<Option<AiBalances>, Message> {
    let response = ctx.api.my_ai_usage(token).await.map_err(api_error)?;
    Ok(response.balances.map(|balances| AiBalances {
        shared_rials: balances.shared_rials,
        clinics: balances
            .clinics
            .into_iter()
            .map(|clinic| AiClinicBalance {
                clinic_id: hex::encode(clinic.clinic_id),
                clinic_name: clinic.clinic_name,
                balance_rials: clinic.balance_rials,
            })
            .collect(),
    }))
}

/// A top-up of the assistant's balance, as typed in the form (src/lib/billing.ts).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiTopUpInput {
    /// The clinic whose own balance grows; none: the shared one.
    pub clinic_id: Option<String>,
    pub amount_rials: i64,
    #[serde(flatten)]
    pub transfer: TransferInput,
}

/// Reports a transfer for the assistant's balance, which grows once an administrator approves it.
pub async fn create_ai_top_up(ctx: &Context, token: &str, input: &AiTopUpInput) -> Result<Payment, Message> {
    let request = proto::CreateAiTopUpRequest {
        clinic_id: input.clinic_id.as_deref().map(id_bytes).transpose()?.unwrap_or_default(),
        amount_rials: input.amount_rials,
        method: input.transfer.method.to_proto(),
        transfer: Some(input.transfer.to_proto()?),
    };
    let response = ctx.api.create_ai_top_up(token, &request).await.map_err(api_error)?;
    response.payment.map(Payment::from).ok_or_else(|| Message::error("errors.unknown", "payment missing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant_server::loopback::{Answer, Loopback};
    use prost::Message as _;
    use serde_json::json;
    use tauri::async_runtime::block_on;

    const CLINIC: [u8; 16] = [7; 16];
    const ACCOUNT: [u8; 16] = [9; 16];

    fn context(fake: &Loopback) -> Context {
        Context::new(std::env::temp_dir().join("dental-billing"), fake.api.clone())
    }

    fn top_up(clinic_id: Option<String>, method: &str) -> AiTopUpInput {
        let input = json!({
            "clinicId": clinic_id, "amountRials": 5_000_000, "method": method,
            "paymentAccountId": hex::encode(ACCOUNT), "reference": " AB-1234 ", "paidAt": 1_700_000_000, "payerCardLast4": "4321",
        });
        serde_json::from_value(input).unwrap()
    }

    #[test]
    fn a_top_up_is_for_one_clinic_or_for_all() {
        let waiting = |clinic_name: &str| {
            let ai_top_up = Some(proto::AiTopUp { clinic_name: clinic_name.into(), ..Default::default() });
            let payment = proto::Payment { status: proto::PaymentStatus::Pending as i32, ai_top_up, ..Default::default() };
            Answer::Message(proto::CreateAiTopUpResponse { payment: Some(payment) }.encode_to_vec())
        };
        let fake = Loopback::new(vec![waiting("North"), waiting("")]);
        let ctx = context(&fake);

        let one = block_on(create_ai_top_up(&ctx, "token", &top_up(Some(hex::encode(CLINIC)), "cardToCard"))).unwrap();
        assert_eq!((one.status, one.ai_top_up), (PaymentStatus::Pending, Some(AiTopUp { clinic_name: "North".into() })));
        let all = block_on(create_ai_top_up(&ctx, "token", &top_up(None, "bankTransfer"))).unwrap();
        assert_eq!(all.ai_top_up, Some(AiTopUp { clinic_name: String::new() }));

        let sent: Vec<_> = fake.received().iter().map(|r| proto::CreateAiTopUpRequest::decode(r.body.as_slice()).unwrap()).collect();
        assert_eq!((sent[0].clinic_id.as_slice(), sent[0].amount_rials), (CLINIC.as_slice(), 5_000_000));
        let transfer = sent[0].transfer.as_ref().unwrap();
        assert_eq!((transfer.reference.as_str(), transfer.payer_card_last4.as_str()), ("AB-1234", "4321"));
        assert_eq!(transfer.payment_account_id, ACCOUNT);
        assert!(sent[1].clinic_id.is_empty());
        assert_eq!(sent[1].transfer.as_ref().unwrap().payer_card_last4, "", "only for card to card");
    }

    #[test]
    fn a_refused_top_up_says_why() {
        let cases = [
            ("failed_precondition", "payment_pending", "billing.errors.paymentPending"),
            ("not_found", "payment_account_not_found", "billing.errors.paymentAccountNotFound"),
            ("not_found", "clinic_not_found", "setup.errors.clinicNotFound"),
            ("permission_denied", "not_clinic_owner", "billing.errors.ownerOnly"),
        ];
        for (code, reason, key) in cases {
            let ctx = context(&Loopback::new(vec![Answer::Error(code, reason.into())]));
            let refused = block_on(create_ai_top_up(&ctx, "token", &top_up(None, "cardToCard"))).unwrap_err();
            assert_eq!(refused.key, key, "{reason}");
        }
    }

    #[test]
    fn balances_are_per_clinic_and_missing_from_an_older_server() {
        let clinic = proto::AiClinicBalance { clinic_id: CLINIC.to_vec(), clinic_name: "North".into(), balance_rials: -200 };
        let balances = Some(proto::AiBalances { shared_rials: 1_000, clinics: vec![clinic] });
        let answer = |balances| Answer::Message(proto::GetMyAiUsageResponse { balances, ..Default::default() }.encode_to_vec());
        let ctx = context(&Loopback::new(vec![answer(balances), answer(None)]));

        let clinic = AiClinicBalance { clinic_id: hex::encode(CLINIC), clinic_name: "North".into(), balance_rials: -200 };
        assert_eq!(block_on(ai_balances(&ctx, "token")).unwrap(), Some(AiBalances { shared_rials: 1_000, clinics: vec![clinic] }));
        assert_eq!(block_on(ai_balances(&ctx, "token")).unwrap(), None);
    }

    #[test]
    fn a_plan_is_bought_with_a_transfer_or_for_free() {
        let answer = || Answer::Message(proto::CreatePaymentResponse { payment: Some(proto::Payment::default()) }.encode_to_vec());
        let fake = Loopback::new(vec![answer(), answer()]);
        let ctx = context(&fake);
        let plan_id = hex::encode(CLINIC);
        let free = json!({ "planId": plan_id, "mode": "extend", "method": "free" });
        let paid = json!({
            "planId": plan_id, "mode": "extend", "method": "cardToCard",
            "paymentAccountId": hex::encode(ACCOUNT), "reference": "1234", "paidAt": 1_700_000_000, "payerCardLast4": "4321",
        });
        for input in [free, paid] {
            block_on(create_payment(&ctx, "token", &serde_json::from_value(input).unwrap())).unwrap();
        }
        let sent: Vec<_> = fake.received().iter().map(|r| proto::CreatePaymentRequest::decode(r.body.as_slice()).unwrap()).collect();
        assert!(sent[0].details.is_none());
        assert!(sent[1].details.is_some());
    }
}

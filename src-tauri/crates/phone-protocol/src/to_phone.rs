//! What the computer sends, as the phone reads it: the desktop's `phone_channel::ToPhone`,
//! `assistant::Event`, `assistant_run::Card` and `assistant_history::StoredMessage`. A frame of
//! another shape does not parse and ends the link. `Serialize` gives the phone's screens the same
//! shapes. No `Debug`: names, texts and patients never reach a log.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::channel::{PhoneKey, ResumeSecret};
use crate::files::OfferedFile;

/// A frame with its number in the phone session, if it has one: only those are sent again to a phone
/// that comes back (`FromPhone::Resume`).
#[derive(Deserialize)]
pub struct Numbered {
    pub seq: Option<u64>,
    #[serde(flatten)]
    pub frame: ToPhone,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ToPhone {
    Welcome(Welcome),
    QrShown,
    Refused { message: Message },
    Connected(Connected),
    Conversation(Conversation),
    Conversations { request: u64, items: Vec<Listed>, more: bool },
    Messages { request: u64, #[serde(flatten)] part: Part },
    /// What an empty conversation may suggest, for request `request`; a later one for it replaces this one.
    Suggestions { request: u64, items: Vec<Suggestion> },
    /// What was said in the recording of request `request`, which its `Done` ends (FR-27).
    Transcript { request: u64, text: String },
    Assistant { conversation: String, event: Event },
    Done { request: u64 },
    Failed { request: u64, message: Message },
    /// Something of it changed.
    Connectivity(Status),
    /// So many bytes of the attachment or file of request `request` arrived.
    Received { request: u64, bytes: usize },
    /// The colleague chose where to save the file of request `request`: its pieces may come (files.rs).
    FileAccepted { request: u64 },
    /// The computer wants to send a file.
    FileOffer(OfferedFile),
    /// The computer does not send file `file`, or not the rest of it.
    FileWithdrawn { file: u64, message: Message },
    Ended { message: Option<Message> },
    Pong,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    /// The Windows hostname, for display only.
    pub computer: String,
    pub mobile_allowed: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub computer: String,
    pub resume_secret: ResumeSecret,
    /// The phone keeps its screen, and the frames it missed follow. Otherwise it shows `conversation`.
    pub resumed: bool,
    /// The last numbered frame that `conversation` or the phone's screen has already.
    pub last_seq: u64,
    /// The last request the computer took from this phone, 0 for none, and those of them not ended yet.
    pub last_request: u64,
    pub running: Vec<u64>,
    #[serde(flatten)]
    pub status: Status,
    pub conversation: Option<Conversation>,
    /// The offer from an earlier link that still waits for its answer.
    pub file_offer: Option<OfferedFile>,
    /// After a login with the password: what this phone asks for a QR code with from now on.
    pub phone_key: Option<PhoneKey>,
    /// The computer answers `FromPhone::Suggestions`.
    #[serde(default)]
    pub suggestions: bool,
}

/// What the phone's screen needs to know of the session besides the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub offline: bool,
    pub can_create_patients: bool,
    /// How many photos a message may have now; 0: none.
    pub photos: usize,
    /// Whether the assistant takes recordings now.
    pub voice: bool,
    /// None: the computer's version does not know `FromPhone::InstallSpeechModel`.
    #[serde(default)]
    pub speech_model: Option<SpeechModel>,
}

/// The part of the computer that turns recordings into text there, without the internet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechModel {
    pub installed: bool,
    /// Another version to download, or the first one.
    pub offer: Option<SpeechOffer>,
    /// How much of the offer is there while the computer downloads it, in whole percent.
    pub downloading: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechOffer {
    pub version: String,
    /// In bytes.
    pub size: u64,
}

/// A locale key with its values.
#[derive(Clone, Serialize, Deserialize)]
pub struct Message {
    pub key: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

/// A conversation with its newest messages, then the events of the turns still live.
#[derive(Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub state: ConversationState,
    #[serde(flatten)]
    pub part: Part,
    pub live: Vec<Event>,
}

/// What the phone may do in a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConversationState {
    Open,
    /// It takes no more messages (desktop FR-16).
    Ended,
    /// A turn runs or a card waits on the computer: read-only until the computer sends it again.
    Busy,
    /// It is no longer on the computer.
    Gone,
}

/// Messages in a row, oldest first.
#[derive(Clone, Serialize, Deserialize)]
pub struct Part {
    pub messages: Vec<StoredMessage>,
    /// The number of the first one.
    pub from: i64,
    /// Whether there are earlier ones.
    pub more: bool,
}

/// A suggestion of an empty conversation: a fact the phone puts into words, or a finished sentence.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Suggestion {
    /// There are appointments today or tomorrow.
    Today,
    Tomorrow,
    /// The doctor has appointments today.
    DoctorToday { doctor: String },
    /// The patient has an appointment ahead.
    NextAppointment { patient: String },
    /// The patient has none.
    Book { patient: String, doctor: Option<String> },
    /// Written by the assistant.
    Text { text: String },
}

/// A row of the list of conversations.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub id: String,
    /// The start of the first message; empty if it had no text.
    pub title: String,
    /// Unix milliseconds.
    pub updated_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub kind: String,
    pub text: String,
    pub images: u32,
    pub voice_notes: u32,
    pub tool: String,
    pub outcome: String,
    /// Unix milliseconds.
    pub created_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    Sent {
        text: String,
        /// How many photos went with it.
        #[serde(default)]
        images: u32,
    },
    Working { tool: String },
    Card { call_id: String, card: Card },
    Text { text: String },
    Notice { key: String, retry: bool },
    Ended,
    /// Something a newer computer shows and this app does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Patient {
    pub id: String,
    pub first_name: String,
    pub last_name: String,
    pub father_name: String,
    pub file_number: Option<i64>,
    pub masked_phone: String,
    pub next_appointment: Option<i64>,
}

/// Unix milliseconds, and the doctor's name.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    pub at: i64,
    pub doctor_name: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Appointment {
    pub id: String,
    pub patient: Patient,
    pub slot: Slot,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Alert {
    pub severity: String,
    pub title: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Clash {
    Doctor { slot: Slot, patient_name: String, file_number: Option<i64>, taken: Vec<i64> },
    Patient { slot: Slot },
}

/// What a chooser asks (`assistant_run::Asks`).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Asks {
    WhichPatient,
    MeantPatient,
    MeantDoctor,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ChooserRow {
    pub token: String,
    /// For `Asks::MeantDoctor` the doctor, with a name alone.
    pub patient: Patient,
    pub booking: Option<Slot>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Create,
    Move,
    Cancel,
    Undo,
}

/// An amount as finished text in the computer's currency and language: the phone computes nothing (FR-117).
#[derive(Clone, Serialize, Deserialize)]
pub struct Amount {
    /// The figure with its unit.
    pub main: String,
    pub words: String,
    /// The figure in the other of toman and rial.
    pub other: Option<String>,
}

/// What a patient owes, or has as a credit.
#[derive(Clone, Serialize, Deserialize)]
pub struct Balance {
    pub amount: String,
    pub credit: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AmountOption {
    pub token: String,
    pub amount: Amount,
}

/// The same amount of the same patient, recorded today already (FR-107).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repeated {
    /// Unix milliseconds.
    pub at: i64,
    pub recorded_by: String,
}

/// Why a payment can only be recorded on the computer (FR-119).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FormReason {
    Refund,
    Discount,
    OtherDay,
    Photo,
    /// «هیچ‌کدام» in the amount question.
    Amount,
    /// The colleague chose the form on the computer.
    Edit,
}

/// A payment card of the desktop (`assistant_payment::PaymentCard`) with its amounts as text (FR-118).
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Payment {
    /// «کدام مبلغ؟»
    Amount { patient: Patient, options: Vec<AmountOption>, none_token: String },
    Confirm {
        token: String,
        patient: Patient,
        amount: Amount,
        /// Keys under `payments.methods`.
        method: Option<String>,
        debt: Balance,
        remainder: Balance,
        /// The part above the debt, recorded only with the tick (FR-106).
        excess: Option<String>,
        repeated: Option<Repeated>,
        changed: bool,
    },
    Form { patient: Patient, reason: FormReason, amount: Option<Amount> },
    Recorded {
        patient: Patient,
        amount: Amount,
        method: String,
        /// Unix milliseconds.
        paid_at: i64,
        undo_token: Option<String>,
        undo_until: Option<i64>,
    },
    Undone { patient: Patient, amount: Amount },
    Cancelled { patient: Patient, amount: Amount },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Card {
    Patient { patient: Patient, alerts: Vec<Alert> },
    Appointments { rows: Vec<Appointment>, too_many: bool },
    NotFound { first_name: String, last_name: String },
    TooMany,
    Chooser { asks: Asks, rows: Vec<ChooserRow>, none_token: String },
    Confirm {
        token: String,
        action: Action,
        patient: Patient,
        current: Option<Slot>,
        proposed: Option<Slot>,
        reasons: Vec<String>,
        clash: Option<Clash>,
        /// Unix seconds.
        last_synced_at: Option<i64>,
        changed: bool,
    },
    Done {
        action: Action,
        patient: Patient,
        slot: Slot,
        undo_token: Option<String>,
        /// Unix milliseconds.
        undo_until: Option<i64>,
        automatic: bool,
        already: bool,
    },
    Cancelled { action: Action },
    Denied { permission: String },
    Failed { key: String },
    DateChoice { options: Vec<String> },
    TimeChoice { options: Vec<String> },
    Payment(Payment),
    /// A card of a newer computer: the phone sends the colleague there (FR-38). Only for cards without a
    /// button; a new button needs a new bridge version.
    #[serde(other)]
    Unknown,
}

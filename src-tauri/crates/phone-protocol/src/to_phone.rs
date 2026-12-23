//! What the computer sends, as the phone reads it: the desktop's `phone_channel::ToPhone`,
//! `assistant::Event`, `assistant_run::Card` and `assistant_history::StoredMessage`. A frame of
//! another shape does not parse and ends the link. `Serialize` gives the phone's screens the same
//! shapes. No `Debug`: names, texts and patients never reach a log.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ToPhone {
    Welcome(Welcome),
    QrShown,
    Refused { message: Message },
    Connected(Connected),
    Conversation(Conversation),
    Assistant { conversation: String, event: Event },
    Done { request: u64 },
    Failed { request: u64, message: Message },
    Connectivity { offline: bool },
    Ended { message: Option<Message> },
    Pong,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    /// The Windows hostname, for display only.
    pub computer: String,
    pub mobile_allowed: bool,
    pub accepts_media: bool,
}

/// `resumeSecret` is left out until the phone resumes a dropped link.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub computer: String,
    pub offline: bool,
    pub can_create_patients: bool,
    pub conversation: Option<Conversation>,
}

/// A locale key with its values.
#[derive(Clone, Serialize, Deserialize)]
pub struct Message {
    pub key: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

#[derive(Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub messages: Vec<StoredMessage>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub kind: String,
    pub text: String,
    pub tool: String,
    pub outcome: String,
    /// Unix milliseconds.
    pub created_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Event {
    Sent { text: String },
    Working { tool: String },
    Card { call_id: String, card: Card },
    Text { text: String },
    Notice { key: String, retry: bool },
    Ended,
}

#[derive(Serialize, Deserialize)]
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
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    pub at: i64,
    pub doctor_name: String,
}

#[derive(Serialize, Deserialize)]
pub struct Appointment {
    pub id: String,
    pub patient: Patient,
    pub slot: Slot,
}

#[derive(Serialize, Deserialize)]
pub struct Alert {
    pub severity: String,
    pub title: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Clash {
    Doctor { slot: Slot, patient_name: String, file_number: Option<i64>, taken: Vec<i64> },
    Patient { slot: Slot },
}

#[derive(Serialize, Deserialize)]
pub struct ChooserRow {
    pub token: String,
    pub patient: Patient,
    pub booking: Option<Slot>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Create,
    Move,
    Cancel,
    Undo,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Card {
    Patient { patient: Patient, alerts: Vec<Alert> },
    Appointments { rows: Vec<Appointment>, too_many: bool },
    NotFound { first_name: String, last_name: String },
    TooMany,
    Chooser { rows: Vec<ChooserRow>, none_token: String },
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
}

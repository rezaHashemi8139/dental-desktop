//! «دندان هوشمند»: one colleague's live conversations and their turns, in memory only
//! (SEC-AS-19). Each turn is a loop with the server (StartTurn, then SubmitToolResults per
//! step) in which Rust runs the model's tool calls one after another, under the desktop's
//! own caps (FR-45), and holds a card when a write waits for the colleague's click (FR-38).
//!
//! The engine is synchronous and does no I/O besides the database: the caller (lib.rs)
//! sends each `Step::Send` to the server and feeds the reply back, syncs on
//! `Step::NeedsSync`, and shows the drained `Event`s.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use serde::Serialize;
use serde_json::json;

use crate::assistant_booking::{self as booking, Stored};
use crate::assistant_dates::{self as dates, Calendar};
use crate::assistant_history::{self as history, CardRow, NewMessage};
use crate::assistant_payment::{self as payment, Clicked, Currency, FormReason, PaymentCard, PaymentClick, Pending};
use crate::assistant_run::{self as run, Action, Card, Decided, Env, Freshness, Outcome, PendingAction, TurnFacts};
use crate::assistant_server::{
    ClientContext, ContextCalendar, ContextMessage, ContextRole, Request, ResultStatus, ServerError, ToolCall, ToolResult,
    TurnReply, TurnStatus, INVALID_REPLY, REQUEST_TIMEOUT, TRANSCRIPTION_TIMEOUT,
};
use crate::assistant_suggestions::Suggested;
use crate::assistant_tools::{self as tools, Handles, Kind, Tool};
use crate::assistant_photo::{self as photo, Photo};
use crate::assistant_voice::{self as voice, AudioSource, Clip, Transcript};
use crate::message::Message;
use crate::payments::PaymentRecord;
use crate::proto;
use crate::roles;
use crate::{api, update};

/// Desktop caps per turn (FR-45).
pub const MAX_CALLS: u32 = 8;
pub const MAX_SEARCHES: u32 = 5;
pub const MAX_STEPS: u32 = 10;
pub const TURN_TIMEOUT_MS: i64 = 120_000;
/// A card's click is good for 5 minutes (D-078 T2); an undo too (FR-28).
pub const CONFIRMATION_TTL_MS: i64 = 5 * 60_000;
/// No confirmed write this close to the turn's `expires_at` (server time), for clock drift and the reply's trip.
pub const EXPIRY_MARGIN_MS: i64 = 30_000;
/// A conversation ends after 60 minutes without a turn, or 12 hours after it started (FR-16).
pub const IDLE_LIMIT_MS: i64 = 60 * 60_000;
pub const AGE_LIMIT_MS: i64 = 12 * 60 * 60_000;
/// Context sent with a turn (FR-43).
pub const CONTEXT_MESSAGES: usize = 6;
pub const CONTEXT_CHARS: usize = 4_000;
/// The longest message a colleague may send.
pub const MAX_TEXT_CHARS: usize = 2_000;
/// The longest zone name sent in the client context (RC-14).
const MAX_ZONE_CHARS: usize = 64;

/// The `call_id` of an undo's card: it answers no call.
const UNDO_CALL: &str = "undo";
const SKIPPED: &str = "skipped";
/// A second write in one turn (AC-21).
const ONE_CHANGE: &str = "one_change_per_message";
const CONVERSATION_EXPIRED: &str = "ai_conversation_expired";
const CONVERSATION_MISMATCH: &str = "ai_conversation_mismatch";
const TURN_EXPIRED: &str = "ai_turn_expired";
const TURN_NOT_FOUND: &str = "ai_turn_not_found";
const RATE_LIMITED: &str = "ai_rate_limited";
/// Server reasons with their own text (FR-47): every `ai_` code of the contract the desktop can
/// get. Any other shows `REASON_UNKNOWN`.
const KNOWN_REASONS: &[&str] = &[
    "ai_disabled",
    "ai_clinic_not_enabled",
    "ai_voice_not_enabled",
    "ai_no_subscription",
    "ai_clinic_not_covered",
    "ai_payment_overdue",
    "ai_budget_reached",
    "ai_balance_empty",
    "ai_daily_cap_reached",
    RATE_LIMITED,
    "ai_no_model",
    "ai_unavailable",
    "ai_tool_catalog_outdated",
    "ai_unknown_tool",
    "ai_turn_limit",
    CONVERSATION_EXPIRED,
    CONVERSATION_MISMATCH,
    TURN_EXPIRED,
    TURN_NOT_FOUND,
    "ai_turn_id_conflict",
    "ai_step_mismatch",
    "ai_tool_results_mismatch",
    "ai_invalid_tool_result",
    "ai_context_too_large",
    "ai_unsupported_media_type",
    "ai_attachment_too_large",
    "ai_too_many_attachments",
    "ai_audio_format_unsupported",
    "ai_invalid_model_output",
    "ai_content_rejected",
    "ai_disclosure_outdated",
];
const REASON_UNKNOWN: &str = "assistant.reasons.unavailable";

pub fn reason_key(reason: &str) -> String {
    if reason == api::UPDATE_REQUIRED {
        return update::REQUIRED_ERROR.to_owned();
    }
    match KNOWN_REASONS.iter().find(|known| **known == reason) {
        Some(known) => format!("assistant.reasons.{known}"),
        None => REASON_UNKNOWN.to_owned(),
    }
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde asks for this form
fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// What the page shows as a turn goes on.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum Event {
    /// The colleague's message, as stored.
    Sent {
        text: String,
        /// How many photos went with it.
        #[serde(skip_serializing_if = "is_zero")]
        images: u32,
    },
    /// One status line per tool run (FR-44): the page words it from the tool name.
    Working { tool: &'static str },
    /// A card; a later card with the same `call_id` replaces it.
    Card { call_id: String, card: Card },
    /// The assistant's text, handles replaced by names (FR-22), shown as plain text.
    Text { text: String },
    /// A locale key: why the turn ended or cannot go on.
    Notice { key: String, retry: bool },
    /// The conversation is over: «شروع گفت‌وگوی جدید» (FR-16).
    Ended,
}

/// What the caller does next.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Send(Request),
    /// Sync now (5 s budget), then `resume` this turn with the freshness.
    NeedsSync([u8; 16]),
    /// A card waits for a click.
    Hold,
    /// The turn is over.
    Finished,
    /// The turn hit a cap or was stopped: send `CancelTurn` for this turn, then it is over.
    Abort([u8; 16]),
}

/// A card waiting in the current step.
struct Holding {
    call_id: String,
    tool: Tool,
    actions: Vec<(String, PendingAction)>,
    issued_at: i64,
    /// When the card first waited: replaced cards keep it (N-1).
    since: i64,
}

/// What a turn goes on with; nothing else moves it (SEC-F-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waits {
    /// The server's answer to the last request.
    Reply,
    /// A sync, before the next call runs.
    Sync,
    /// A click on the waiting card.
    Click,
    /// The colleague's retry, since then: the server could not be reached.
    Retry { since: i64 },
}

struct Turn {
    id: [u8; 16],
    waits: Waits,
    text: String,
    plain_input: bool,
    /// The message had a photo: a payment from it is form-only (FR-113).
    photo: bool,
    /// `Env::currency` when the turn started: a change meanwhile does not change what an amount means.
    currency: Option<Currency>,
    started_at: i64,
    offered: Vec<&'static str>,
    steps: u32,
    step: u32,
    calls: u32,
    searches: u32,
    wrote: bool,
    seen: HashSet<(String, String)>,
    strong: HashSet<[u8; 16]>,
    queue: VecDeque<ToolCall>,
    results: Vec<ToolResult>,
    stopped: bool,
    holding: Option<Holding>,
    /// Time spent waiting for the colleague, on a card (N-1) or a retry, which the turn limit does not count.
    waited: i64,
    /// The server's `expires_at` from its latest reply (server time, unix milliseconds).
    expires_at: i64,
    /// The last request, sent again as is on retry (FR-46).
    last_request: Option<Request>,
    /// Where the colleague sent it from: one of `history::ORIGINS`.
    origin: &'static str,
    /// The phone it was sent from let go of the conversation (mobile FR-29b): it runs on, but a
    /// card it would raise is dropped, since nobody it was for can answer it (D-100).
    phone_left: bool,
}

impl Turn {
    /// Ends the waiting card, if any, and counts how long it waited.
    fn release(&mut self, now: i64) {
        if let Some(holding) = self.holding.take() {
            self.waited += now - holding.since;
        }
    }

    /// Whether a reply to `request` is what this turn waits for: not one of another turn, of an
    /// earlier step, or a second answer to the same request (SEC-F-023, FR-51).
    fn awaits(&self, request: &Request) -> bool {
        self.waits == Waits::Reply && request.turn_id() == self.id && request.step() == self.step
    }

    /// How long it has run, without the time it waited for the colleague.
    fn running_ms(&self, now: i64) -> i64 {
        now - self.started_at - self.waited
    }
}

/// A recording that is being turned into text. It is no turn of the conversation: it runs no tools
/// and leaves nothing in the history.
struct Transcribing {
    turn_id: [u8; 16],
    started_at: i64,
    /// One of `history::ORIGINS`.
    origin: &'static str,
}

/// One live conversation.
pub struct Conversation {
    /// The id the server knows: new each time the conversation is opened (FR-16).
    server_id: [u8; 16],
    /// The history row (ai_conversations).
    pub stored_id: [u8; 16],
    handles: Handles,
    context: Vec<ContextMessage>,
    started_at: i64,
    last_turn_at: i64,
    auto_bookings: u32,
    /// Doctors found only by a similar name: a booking with one always asks (assistant_run.rs).
    guessed_doctors: HashSet<[u8; 16]>,
    ended: bool,
    turn: Option<Turn>,
    /// Never together with a turn.
    transcribing: Option<Transcribing>,
    /// Set right before a `send` whose text was heard, not only typed; `send` takes it.
    pub heard: Option<AudioSource>,
    /// Set right before the `send` of the message they belong to; `send` takes them.
    pub photos: Vec<Photo>,
    events: Vec<Event>,
    undo: HashMap<String, (Stored, i64)>,
    /// Payments that can still be taken back, as they were saved.
    undo_payments: HashMap<String, (PaymentRecord, i64)>,
    /// What the latest turn showed, and the turns since the oldest one that can still be undone: a phone that
    /// comes back shows them again as they are now (mobile FR-29b). In memory only, as the cards' details are.
    recent: Vec<Recent>,
}

/// Whether the colleague's role still has `mobile.use` (D-100).
fn may_use_phone(env: &Env) -> Result<bool, Message> {
    Ok(tools::fresh_permissions(env.db, env.user_id)?.iter().any(|p| p == roles::MOBILE_USE))
}

/// What one turn showed.
struct Recent {
    /// The number of its first message in the history.
    from: i64,
    events: Vec<Event>,
}

fn random_id() -> [u8; 16] {
    *crate::secure::random_bytes::<16>()
}

/// The newest texts that fit the context limits, oldest first (FR-43).
fn trimmed(context: &[ContextMessage]) -> Vec<ContextMessage> {
    let mut kept = Vec::new();
    let mut chars = 0;
    for message in context.iter().rev().take(CONTEXT_MESSAGES) {
        chars += message.text.chars().count();
        if chars > CONTEXT_CHARS {
            break;
        }
        kept.push(message.clone());
    }
    kept.reverse();
    kept
}

fn card_row(tool: &'static str, card: &Card) -> CardRow {
    let id = |hex_id: &str| hex::decode(hex_id).ok().and_then(|b| b.try_into().ok());
    let (outcome, patient) = match card {
        Card::Patient { patient, .. } | Card::Confirm { patient, .. } => ("shown", id(&patient.id)),
        Card::Done { patient, .. } => ("succeeded", id(&patient.id)),
        Card::NotFound { .. } => ("not_found", None),
        Card::Cancelled { .. } => ("cancelled", None),
        Card::Denied { .. } => ("denied", None),
        Card::Failed { .. } => ("failed", None),
        Card::Payment(card) => {
            let (outcome, patient) = card.outcome();
            (outcome, id(&patient.id))
        }
        Card::Appointments { .. } | Card::MemberForm { .. } | Card::TooMany | Card::Chooser { .. } | Card::DateChoice { .. } | Card::TimeChoice { .. } => {
            ("shown", None)
        }
    };
    let (clash_warning, check_not_run) = match card {
        Card::Confirm { clash, last_synced_at, .. } => (clash.is_some(), last_synced_at.is_some()),
        _ => (false, false),
    };
    CardRow { tool, outcome, patient_id: patient, clash_warning, check_not_run, ..CardRow::default() }
}

impl Conversation {
    /// A new conversation, stored in the history at once.
    pub fn new(env: &Env) -> Result<Self, Message> {
        let stored_id = history::create_conversation(env.db, env.user_id, env.origin, env.now)?;
        Ok(Self::live(stored_id, Vec::new(), env.now))
    }

    /// A conversation reopened from history: a new server id, and only the colleague's own
    /// texts as context (FR-16, AC-84).
    pub fn reopen(env: &Env, stored_id: [u8; 16]) -> Result<Self, Message> {
        let messages = history::open(env.db, &hex::encode(stored_id), env.user_id)?;
        let own = messages
            .into_iter()
            .filter(|m| m.kind == history::KIND_USER && !m.text.is_empty())
            .map(|m| ContextMessage { role: ContextRole::User.into(), text: m.text })
            .collect();
        Ok(Self::live(stored_id, own, env.now))
    }

    fn live(stored_id: [u8; 16], context: Vec<ContextMessage>, now: i64) -> Self {
        Self {
            server_id: random_id(),
            stored_id,
            handles: Handles::default(),
            context,
            started_at: now,
            last_turn_at: now,
            auto_bookings: 0,
            guessed_doctors: HashSet::new(),
            ended: false,
            turn: None,
            transcribing: None,
            heard: None,
            photos: Vec::new(),
            events: Vec::new(),
            undo: HashMap::new(),
            undo_payments: HashMap::new(),
            recent: Vec::new(),
        }
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        let events = std::mem::take(&mut self.events);
        if let Some(turn) = self.recent.last_mut() {
            turn.events.extend(events.iter().cloned());
        }
        events
    }

    /// A turn starts with message `from` of the history.
    fn begin_recent(&mut self, from: i64, now: i64) {
        let undoable = |event: &Event| self.undo_of(event).is_some_and(|until| now <= until);
        let kept = self.recent.iter().position(|turn| turn.events.iter().any(undoable)).unwrap_or(self.recent.len());
        self.recent.drain(..kept);
        self.recent.push(Recent { from, events: Vec::new() });
    }

    /// Until when the booking or payment `event` shows can be undone, if it still can.
    fn undo_of(&self, event: &Event) -> Option<i64> {
        let Event::Card { card, .. } = event else { return None };
        match card {
            Card::Done { undo_token: Some(token), .. } => self.undo.get(token).map(|(_, until)| *until),
            Card::Payment(PaymentCard::Recorded { undo_token: Some(token), .. }) => self.undo_payments.get(token).map(|(_, until)| *until),
            _ => None,
        }
    }

    /// The latest turns as they are now: the number of their first message, and what they showed. An
    /// «برگرداندن» that no longer works is left out.
    fn live_part(&self, now: i64) -> Option<(i64, Vec<Event>)> {
        let from = self.recent.first()?.from;
        let mut events: Vec<Event> = self.recent.iter().flat_map(|turn| turn.events.iter().cloned()).collect();
        for event in &mut events {
            let works = self.undo_of(event).is_some_and(|until| now <= until);
            let Event::Card { card, .. } = event else { continue };
            if let (Card::Done { undo_token, undo_until, .. } | Card::Payment(PaymentCard::Recorded { undo_token, undo_until, .. }), false) =
                (card, works)
            {
                (*undo_token, *undo_until) = (None, None);
            }
        }
        Some((from, events))
    }

    /// Whether its waiting card ran out (`CONFIRMATION_TTL_MS`).
    fn card_ran_out(&self, now: i64) -> bool {
        let holding = self.turn.as_ref().and_then(|turn| turn.holding.as_ref());
        holding.is_some_and(|holding| now - holding.issued_at > CONFIRMATION_TTL_MS)
    }

    /// Whether a turn runs in it: it waits for nobody's click.
    pub fn turn_runs(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| matches!(turn.waits, Waits::Reply | Waits::Sync))
    }

    /// Whether a turn or a transcription runs in it.
    fn works(&self) -> bool {
        self.turn_runs() || self.transcribing.is_some()
    }

    /// Whether a turn runs in it, or a card waits that can still be answered.
    fn is_busy(&self, now: i64) -> bool {
        let card_waits = self.turn.as_ref().is_some_and(|turn| turn.holding.is_some()) && !self.card_ran_out(now);
        self.turn_runs() || card_waits
    }

    /// The origin of what happens now, asked for from `caller` (one of `history::ORIGINS`): a running
    /// turn's actions keep the origin it was sent from, even if the phone disconnects before it
    /// ends (mobile FR-29c).
    pub fn origin(&self, caller: &'static str) -> &'static str {
        self.turn.as_ref().map_or(caller, |turn| turn.origin)
    }

    /// Whether a phone's turn must stop because its colleague's role lost `mobile.use` (D-100).
    fn phone_use_removed(&self, env: &Env) -> Result<bool, Message> {
        if self.turn.as_ref().is_none_or(|turn| turn.origin != history::ORIGIN_PHONE) {
            return Ok(false);
        }
        Ok(!may_use_phone(env)?)
    }

    /// Whether the conversation can take no more turns (FR-16).
    pub fn is_over(&self, now: i64) -> bool {
        self.ended || now - self.last_turn_at > IDLE_LIMIT_MS || now - self.started_at > AGE_LIMIT_MS
    }

    fn end(&mut self) {
        self.ended = true;
        self.events.push(Event::Ended);
    }

    fn notice(&mut self, key: impl Into<String>, retry: bool) {
        self.events.push(Event::Notice { key: key.into(), retry });
    }

    fn show(&mut self, env: &Env, call_id: &str, tool: &'static str, card: Card) -> Result<(), Message> {
        history::add_message(env.db, &self.stored_id, env.user_id, &NewMessage::Card(&card_row(tool, &card)), env.now)?;
        self.events.push(Event::Card { call_id: call_id.to_owned(), card });
        Ok(())
    }

    /// Starts a turn with the colleague's text. A second send while a turn runs is refused,
    /// so a double click makes one turn (AC-71).
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &mut self,
        env: &Env,
        text: &str,
        plain_input: bool,
        role_id: &str,
        language: &str,
        time_zone: &str,
    ) -> Result<Step, Message> {
        let text = text.trim();
        let heard = self.heard.take();
        let photos = std::mem::take(&mut self.photos);
        // The words of a file or in a photo may be someone else's, and nobody read those of a recording:
        // what they ask for always waits on a card.
        let plain_input = plain_input && heard.is_none() && photos.is_empty();
        if photos.len() > photo::MAX_PHOTOS {
            return Err(Message::new(photo::TOO_MANY));
        }
        if (text.is_empty() && photos.is_empty()) || text.chars().count() > MAX_TEXT_CHARS {
            return Err(Message::new("assistant.errors.badText"));
        }
        if self.turn.is_some() || self.transcribing.is_some() {
            return Err(Message::new("assistant.errors.busy"));
        }
        if self.is_over(env.now) {
            // AC-83: nothing is sent; the page shows «شروع گفت‌وگوی جدید» and keeps the text.
            self.end();
            return Ok(Step::Finished);
        }
        let (offered, unavailable) = tools_here(env)?;
        let images = u32::try_from(photos.len()).unwrap_or(u32::MAX);
        let from = history::next_seq(env.db, &self.stored_id)?;
        history::add_message(env.db, &self.stored_id, env.user_id, &NewMessage::User { text, images, voice_notes: heard.is_some().into() }, env.now)?;
        self.begin_recent(from, env.now);
        self.events.push(Event::Sent { text: text.to_owned(), images });
        let id = random_id();
        let request = Request::StartTurn(proto::StartTurnRequest {
            turn_id: id.to_vec(),
            conversation_id: self.server_id.to_vec(),
            text: text.to_owned(),
            attachments: photos.into_iter().map(Photo::into_attachment).collect(),
            context: trimmed(&self.context),
            allowed_tools: names(&offered),
            tool_catalog_version: tools::CATALOG_VERSION,
            unavailable_tools: names(&unavailable),
            // No role name: the clinic writes it, so it can hold a person's name (SEC-008 R6).
            role: Some(proto::AssistantRoleSnapshot { role_id: role_id.to_owned(), role_name: String::new() }),
            client_context: Some(client_context(env, language, time_zone)),
        });
        if !text.is_empty() {
            // A photo is no part of what later messages carry (AC-46), and the server takes no empty text.
            self.context.push(ContextMessage { role: ContextRole::User.into(), text: text.to_owned() });
        }
        self.last_turn_at = env.now;
        self.turn = Some(Turn {
            id,
            waits: Waits::Reply,
            text: text.to_owned(),
            plain_input,
            photo: images > 0,
            currency: env.currency,
            started_at: env.now,
            offered,
            steps: 0,
            step: 0,
            calls: 0,
            searches: 0,
            wrote: false,
            seen: HashSet::new(),
            strong: HashSet::new(),
            queue: VecDeque::new(),
            results: Vec::new(),
            stopped: false,
            holding: None,
            waited: 0,
            expires_at: i64::MAX,
            last_request: Some(request.clone()),
            origin: env.origin,
            phone_left: false,
        });
        Ok(Step::Send(request))
    }

    /// Starts turning `clip` into text. The request holds nothing of the conversation; the words come
    /// back through `on_transcript`.
    pub fn transcribe(&mut self, env: &Env, clip: Clip, role_id: &str, language: &str, time_zone: &str) -> Result<Request, Message> {
        if self.turn.is_some() || self.transcribing.is_some() {
            return Err(Message::new("assistant.errors.busy"));
        }
        if self.is_over(env.now) {
            self.end();
            return Err(Message::new(reason_key(CONVERSATION_EXPIRED)));
        }
        let (offered, unavailable) = tools_here(env)?;
        let turn_id = random_id();
        self.transcribing = Some(Transcribing { turn_id, started_at: env.now, origin: env.origin });
        self.last_turn_at = env.now;
        Ok(Request::StartTurn(proto::StartTurnRequest {
            turn_id: turn_id.to_vec(),
            conversation_id: self.server_id.to_vec(),
            text: String::new(),
            attachments: vec![clip.into_attachment()],
            context: Vec::new(),
            allowed_tools: names(&offered),
            tool_catalog_version: tools::CATALOG_VERSION,
            unavailable_tools: names(&unavailable),
            role: Some(proto::AssistantRoleSnapshot { role_id: role_id.to_owned(), role_name: String::new() }),
            client_context: Some(client_context(env, language, time_zone)),
        }))
    }

    /// How long the transcription of `request` may still take; None once it is over: it is not sent.
    pub fn transcription_time_left(&self, request: &Request, now: i64) -> Option<Duration> {
        let running = self.transcribing.as_ref().filter(|running| running.turn_id == request.turn_id())?;
        let taken = Duration::from_millis(u64::try_from(now - running.started_at).unwrap_or(0));
        Some(TRANSCRIPTION_TIMEOUT.saturating_sub(taken))
    }

    /// Ends the transcription of `request`; refused if it was stopped or its phone may no longer ask.
    fn end_transcribing(&mut self, env: &Env, request: &Request) -> Result<(), Message> {
        let stopped = || Message::new(voice::STOPPED);
        let running = self.transcribing.take_if(|running| running.turn_id == request.turn_id()).ok_or_else(stopped)?;
        if running.origin == history::ORIGIN_PHONE && !may_use_phone(env)? {
            return Err(stopped());
        }
        Ok(())
    }

    /// What this computer itself heard in the recording of `request` (speech.rs), like `on_transcript`.
    pub fn on_words(&mut self, env: &Env, request: &Request, words: Result<String, Message>) -> Result<Transcript, Message> {
        self.end_transcribing(env, request)?;
        Transcript::new(&words?)
    }

    /// The server's answer to the recording in `request`: its words, or why there are none. They are
    /// only given back, so a word misheard never does anything by itself.
    pub fn on_transcript(&mut self, env: &Env, request: &Request, reply: Result<TurnReply, ServerError>) -> Result<Transcript, Message> {
        self.end_transcribing(env, request)?;
        let reason = match reply {
            Ok(reply) if answers(&reply, request) => match reply.status {
                TurnStatus::Completed => return Transcript::new(&reply.transcript),
                TurnStatus::Cancelled => return Err(Message::new(voice::STOPPED)),
                TurnStatus::Failed => reply.failure_reason,
                TurnStatus::ToolCallsRequired => INVALID_REPLY.to_owned(),
            },
            Ok(_) => INVALID_REPLY.to_owned(),
            Err(ServerError::Refused(reason)) => reason,
            Err(ServerError::Unreachable | ServerError::SessionRejected) => return Err(Message::new("assistant.reasons.unreachable")),
        };
        if reason == CONVERSATION_EXPIRED || reason == CONVERSATION_MISMATCH {
            self.end();
        }
        Err(Message::new(reason_key(&reason)))
    }

    /// The same request again, with the same turn id (FR-46, AC-62), if the turn waits for that:
    /// a second click sends nothing.
    pub fn retry(&mut self, now: i64) -> Option<Request> {
        let turn = self.turn.as_mut()?;
        let Waits::Retry { since } = turn.waits else { return None };
        turn.waited += now - since;
        turn.waits = Waits::Reply;
        turn.last_request.clone()
    }

    /// Drops a turn that waits for a retry, when the colleague writes something else instead.
    /// Returns its id, to cancel it on the server.
    pub fn drop_unanswered(&mut self) -> Option<[u8; 16]> {
        self.turn.take_if(|turn| matches!(turn.waits, Waits::Retry { .. })).map(|turn| turn.id)
    }

    /// `drop_unanswered`, also for a turn that waits for a click: its card then reads "expired".
    pub fn drop_waiting(&mut self, env: &Env) -> Result<Option<[u8; 16]>, Message> {
        let Some(turn) = self.turn.take_if(|turn| turn.waits == Waits::Click) else { return Ok(self.drop_unanswered()) };
        if let Some(Holding { call_id, tool, .. }) = turn.holding {
            record_expired_card(env.db, &self.stored_id, env.user_id, tool, env.now)?;
            self.events.push(Event::Card { call_id, card: Card::Failed { key: "assistant.errors.cardExpired".into() } });
        }
        Ok(Some(turn.id))
    }

    /// Ends turn `id` after an error of this app, unless it waits for the colleague: nothing else would
    /// move it again. Returns its id, to cancel it on the server.
    pub fn end_failed(&mut self, id: [u8; 16]) -> Option<[u8; 16]> {
        self.turn.take_if(|turn| turn.id == id && matches!(turn.waits, Waits::Reply | Waits::Sync)).map(|turn| turn.id)
    }

    /// The turn or transcription that runs or waits, if any.
    pub fn open_turn(&self) -> Option<[u8; 16]> {
        self.turn.as_ref().map(|turn| turn.id).or(self.transcribing.as_ref().map(|running| running.turn_id))
    }

    /// How long `request` may take: never past the turn's own limit (AC-87). None once its turn is
    /// over: it is not sent.
    pub fn time_left(&self, request: &Request, now: i64) -> Option<Duration> {
        let turn = self.turn.as_ref().filter(|turn| turn.awaits(request))?;
        let left = u64::try_from(TURN_TIMEOUT_MS - turn.running_ms(now)).unwrap_or(0);
        Some(REQUEST_TIMEOUT.min(Duration::from_millis(left)))
    }

    /// The colleague pressed «توقف» (FR-44): the turn is over; a write already done stays.
    pub fn stop(&mut self) -> Option<[u8; 16]> {
        if let Some(running) = self.transcribing.take() {
            return Some(running.turn_id);
        }
        let turn = self.turn.take()?;
        self.notice("assistant.status.stopped", false);
        Some(turn.id)
    }

    fn finish(&mut self) -> Step {
        self.turn = None;
        Step::Finished
    }

    /// Keeps the turn as it is until the colleague retries.
    fn hold_for_retry(&mut self, key: &str, now: i64) -> Step {
        self.notice(key, true);
        self.turn.as_mut().expect("a turn runs").waits = Waits::Retry { since: now };
        Step::Hold
    }

    fn abort(&mut self, key: &str) -> Step {
        let Some(turn) = self.turn.take() else {
            return Step::Finished;
        };
        self.notice(key, false);
        Step::Abort(turn.id)
    }

    /// The server's answer to `request`. It runs something only if the current turn waits for exactly
    /// that answer (SEC-F-023, FR-51); a late one, after a stop or in a newer turn, runs nothing (AC-68).
    pub fn on_reply(&mut self, env: &Env, request: &Request, reply: Result<TurnReply, ServerError>) -> Result<Step, Message> {
        let Some(turn) = self.turn.as_ref().filter(|turn| turn.awaits(request)) else {
            eprintln!("Assistant reply ignored: no turn waits for it");
            return Ok(Step::Finished);
        };
        let (id, wrote, phone_left) = (turn.id, turn.wrote, turn.phone_left);
        let too_long = turn.running_ms(env.now) >= TURN_TIMEOUT_MS;
        if self.phone_use_removed(env)? {
            return Ok(self.abort("assistant.status.stopped"));
        }
        let reply = match reply {
            Ok(_) | Err(ServerError::Unreachable | ServerError::SessionRejected) if too_long => {
                return Ok(self.abort("assistant.reasons.ai_turn_limit"));
            }
            Ok(reply) => reply,
            // Nobody is left to retry it.
            Err(ServerError::Unreachable | ServerError::SessionRejected) if phone_left => {
                return Ok(self.abort("assistant.reasons.unreachable"));
            }
            Err(ServerError::Unreachable | ServerError::SessionRejected) => {
                return Ok(self.hold_for_retry("assistant.reasons.unreachable", env.now));
            }
            // Refused before any model call: the same request may be sent again a little later.
            Err(ServerError::Refused(reason)) if reason == RATE_LIMITED && !phone_left => {
                return Ok(self.hold_for_retry(&reason_key(&reason), env.now));
            }
            Err(ServerError::Refused(reason)) => {
                self.refused(&reason, wrote);
                // Refused results, or an answer that breaks the contract, leave the turn open on the server,
                // unless it is gone there.
                let open = (request.step() > 0 || reason == INVALID_REPLY) && reason != TURN_EXPIRED && reason != TURN_NOT_FOUND;
                return Ok(if open { Step::Abort(id) } else { Step::Finished });
            }
        };
        if !answers(&reply, request) {
            eprintln!("Assistant reply refused: it names another turn or step");
            self.refused("", wrote);
            return Ok(Step::Abort(id));
        }
        match reply.status {
            TurnStatus::Completed => {
                let shown = self.handles.substitute(&reply.assistant_message, |target| run::display_name(env.db, target, env.zone));
                if !shown.trim().is_empty() {
                    history::add_message(env.db, &self.stored_id, env.user_id, &NewMessage::Assistant { text: &shown }, env.now)?;
                    self.context.push(ContextMessage { role: ContextRole::Assistant.into(), text: reply.assistant_message });
                    self.events.push(Event::Text { text: shown });
                }
                Ok(self.finish())
            }
            TurnStatus::Failed => {
                self.refused(&reply.failure_reason, wrote);
                Ok(Step::Finished)
            }
            TurnStatus::Cancelled => Ok(self.finish()),
            TurnStatus::ToolCallsRequired => {
                let turn = self.turn.as_mut().expect("checked above");
                turn.steps += 1;
                if turn.steps > MAX_STEPS || reply.tool_calls.is_empty() {
                    return Ok(self.abort("assistant.reasons.ai_turn_limit"));
                }
                turn.step = reply.step;
                turn.expires_at = reply.expires_at;
                turn.queue = reply.tool_calls.into();
                turn.results.clear();
                turn.stopped = false;
                self.advance(env, None)
            }
        }
    }

    /// Ends the turn with the server's reason.
    fn refused(&mut self, reason: &str, wrote: bool) {
        if reason == CONVERSATION_EXPIRED || reason == CONVERSATION_MISMATCH {
            self.end();
        }
        self.notice(reason_key(reason), false);
        if wrote {
            // FR-46: the card already shows the change, read back from the database.
            self.notice("assistant.reasons.replyLostAfterChange", false);
        }
        self.turn = None;
    }

    /// Runs the step's calls of turn `id` in order, after a sync, until it needs another sync, a
    /// click, or is done. Nothing if that turn no longer waits for a sync (SEC-F-023).
    pub fn resume(&mut self, env: &Env, id: [u8; 16], freshness: Freshness) -> Result<Step, Message> {
        if !self.turn.as_ref().is_some_and(|turn| turn.id == id && turn.waits == Waits::Sync) {
            return Ok(Step::Finished);
        }
        if self.phone_use_removed(env)? {
            return Ok(self.abort("assistant.status.stopped"));
        }
        self.advance(env, Some(freshness))
    }

    fn advance(&mut self, env: &Env, mut freshness: Option<Freshness>) -> Result<Step, Message> {
        loop {
            let Some(turn) = self.turn.as_mut() else {
                return Ok(Step::Finished);
            };
            let Some(call) = turn.queue.front().cloned() else {
                let request = Request::SubmitToolResults(proto::SubmitToolResultsRequest {
                    turn_id: turn.id.to_vec(),
                    step: turn.step,
                    results: std::mem::take(&mut turn.results),
                });
                turn.waits = Waits::Reply;
                turn.last_request = Some(request.clone());
                return Ok(Step::Send(request));
            };
            if turn.stopped {
                turn.queue.pop_front();
                turn.results.push(skipped(&call.call_id));
                continue;
            }
            let spec = tools::find(&call.name).filter(|spec| turn.offered.contains(&spec.name));
            turn.calls += 1;
            let repeated = !turn.seen.insert((call.name.clone(), call.arguments_json.clone()));
            let over = match spec.map(|s| s.kind) {
                Some(Kind::Search) => {
                    turn.searches += 1;
                    turn.searches > MAX_SEARCHES
                }
                _ => false,
            };
            if turn.calls > MAX_CALLS || repeated || over {
                return Ok(self.abort("assistant.reasons.ai_turn_limit"));
            }
            let Some(spec) = spec else {
                turn.queue.pop_front();
                turn.results.push(failed(&call.call_id, tools::CallError::NotOffered.code()));
                turn.stopped = true;
                // AC-2: a tool the role lacks gets a card naming the missing permission; one that cannot work
                // here does not, whatever the role (AC-235).
                let unavailable = tools::unavailable_tools(turn.origin, turn.currency);
                if let Some(known) = tools::find(&call.name).filter(|known| !unavailable.contains(&known.name)) {
                    if let Some(missing) = tools::missing_permission(&tools::fresh_permissions(env.db, env.user_id)?, known) {
                        self.show(env, &call.call_id, known.name, Card::Denied { permission: missing.to_owned() })?;
                    }
                }
                continue;
            };
            if spec.kind == Kind::Write && turn.wrote {
                // AC-21: one change per message; the rest of the step is skipped.
                turn.queue.pop_front();
                turn.results.push(ToolResult {
                    call_id: call.call_id.clone(),
                    status: ResultStatus::Denied.into(),
                    result_json: String::new(),
                    error_code: ONE_CHANGE.to_owned(),
                });
                turn.stopped = true;
                self.show(env, &call.call_id, spec.name, Card::Failed { key: "assistant.errors.oneChangePerMessage".into() })?;
                continue;
            }
            let parsed = match tools::parse(spec.tool, &call.arguments_json, &self.handles) {
                Ok(parsed) => parsed,
                Err(error) => {
                    turn.queue.pop_front();
                    turn.results.push(failed(&call.call_id, error.code()));
                    turn.stopped = true;
                    continue;
                }
            };
            // TC-61: a refused permission is refused before any sync (run() denies it).
            let permitted = tools::missing_permission(&tools::fresh_permissions(env.db, env.user_id)?, spec).is_none();
            if run::needs_sync(&parsed) && freshness.is_none() && permitted {
                // Undo the counting: the call runs again after the sync.
                turn.calls -= 1;
                turn.seen.remove(&(call.name.clone(), call.arguments_json.clone()));
                turn.waits = Waits::Sync;
                return Ok(Step::NeedsSync(turn.id));
            }
            turn.queue.pop_front();
            if spec.kind == Kind::Write && Self::turn_expired(env, turn) {
                turn.results.push(cancelled(&call.call_id, "expired"));
                turn.stopped = true;
                continue;
            }
            self.events.push(Event::Working { tool: spec.name });
            let mut facts = TurnFacts {
                turn_id: turn.id,
                plain_input: turn.plain_input,
                strong: &mut turn.strong,
                guessed_doctors: &mut self.guessed_doctors,
                wrote: turn.wrote,
                auto_bookings: self.auto_bookings,
                user_text: &turn.text,
                photo: turn.photo,
                currency: turn.currency,
            };
            let outcome = run::run(env, &mut self.handles, &mut facts, &call.call_id, spec, &parsed, freshness.take())?;
            let (wrote, auto_bookings) = (facts.wrote, facts.auto_bookings);
            turn.wrote = wrote;
            self.auto_bookings = auto_bookings;
            match outcome {
                Outcome::Result { result, cards, stops_step } => {
                    let stop = stops_step || result.status() != ResultStatus::Succeeded;
                    self.turn.as_mut().expect("running").results.push(result);
                    for card in cards {
                        let card = self.with_undo(env, card)?;
                        self.show(env, &call.call_id, spec.name, card)?;
                    }
                    self.turn.as_mut().expect("running").stopped |= stop;
                }
                Outcome::NeedsSync => return Err(internal("sync checked above")),
                Outcome::Hold { card, actions } => {
                    let turn = self.turn.as_mut().expect("running");
                    if turn.phone_left {
                        turn.results.push(cancelled(&call.call_id, "expired"));
                        turn.stopped = true;
                        record_expired_card(env.db, &self.stored_id, env.user_id, spec.tool, env.now)?;
                        let expired = Card::Failed { key: "assistant.errors.cardExpired".into() };
                        self.events.push(Event::Card { call_id: call.call_id.clone(), card: expired });
                        continue;
                    }
                    turn.holding = Some(Holding { call_id: call.call_id.clone(), tool: spec.tool, actions, issued_at: env.now, since: env.now });
                    turn.waits = Waits::Click;
                    self.show(env, &call.call_id, spec.name, card)?;
                    return Ok(Step::Hold);
                }
                Outcome::HandleLimit => {
                    // AC-85: no search result is sent; the conversation ends.
                    self.end();
                    return Ok(self.abort("assistant.reasons.handleLimit"));
                }
            }
        }
    }

    /// Gives a new booking's done card its undo token and deadline (FR-28).
    fn with_undo(&mut self, env: &Env, card: Card) -> Result<Card, Message> {
        let Card::Done { action: Action::Create, patient, slot, undo_token: None, undo_until: None, automatic, already: false } = card else {
            return Ok(card);
        };
        if self.turn.as_ref().is_some_and(|turn| turn.phone_left) {
            // «برگرداندن» on the phone ends with its connection (mobile FR-29).
            return Ok(Card::Done { action: Action::Create, patient, slot, undo_token: None, undo_until: None, automatic, already: false });
        }
        let booked = self.turn.as_ref().and_then(|turn| {
            turn.results.last().and_then(|r| serde_json::from_str::<serde_json::Value>(&r.result_json).ok())
        });
        // A chooser row's result holds the booking under "booking".
        let appointment = booked
            .as_ref()
            .and_then(|b| b.get("booking").unwrap_or(b).get("appointment")?.as_str().map(str::to_owned))
            .and_then(|handle| match self.handles.resolve(&handle) {
                Some(tools::Target::Appointment(id)) => Some(id),
                _ => None,
            });
        let stored = appointment.map(|id| booking::find(env.db, &id)).transpose()?.flatten();
        let undo_until = stored.map(|_| env.now + CONFIRMATION_TTL_MS);
        let undo_token = stored.map(|stored| {
            let token = run::token();
            self.undo.insert(token.clone(), (stored, env.now + CONFIRMATION_TTL_MS));
            token
        });
        Ok(Card::Done { action: Action::Create, patient, slot, undo_token, undo_until, automatic, already: false })
    }

    /// Whether the server may have dropped the turn already: no confirmed write then (DEV-015).
    fn turn_expired(env: &Env, turn: &Turn) -> bool {
        env.now + env.server_offset > turn.expires_at - EXPIRY_MARGIN_MS
    }

    /// The waiting card's action for `token`, with its call and tool, or why it is void.
    fn held(&self, token: &str) -> Result<(String, Tool, PendingAction, i64), Message> {
        let expired = || Message::new("assistant.errors.cardExpired");
        let holding = self.turn.as_ref().and_then(|turn| turn.holding.as_ref()).ok_or_else(expired)?;
        let (_, action) = holding.actions.iter().find(|(t, _)| t == token).ok_or_else(expired)?;
        Ok((holding.call_id.clone(), holding.tool, action.clone(), holding.issued_at))
    }

    /// Ends a waiting card that may no longer run: older than 5 minutes, or its turn may have expired.
    fn expire_card(&mut self, env: &Env, call_id: &str, tool: Tool) -> Result<Step, Message> {
        let turn = self.turn.as_mut().expect("a card waits");
        turn.release(env.now);
        turn.results.push(cancelled(call_id, "expired"));
        turn.stopped = true;
        self.show(env, call_id, tools::spec_of(tool).name, Card::Failed { key: "assistant.errors.cardExpired".into() })?;
        self.advance(env, None)
    }

    /// The colleague clicked a card's button (`confirm`) or «انصراف». Only a click
    /// confirms (FR-39); an unknown, used or expired token does nothing.
    pub fn decide(&mut self, env: &Env, token: &str, confirm: bool, freshness: Option<Freshness>) -> Result<Step, Message> {
        let (call_id, tool, action, issued_at) = self.held(token)?;
        let spec = tools::spec_of(tool);
        let turn = self.turn.as_mut().expect("a card waits");
        if env.now - issued_at > CONFIRMATION_TTL_MS || Self::turn_expired(env, turn) {
            return self.expire_card(env, &call_id, tool);
        }
        if let PendingAction::Payment(pending) = action {
            return self.decide_payment(env, &call_id, tool, pending, confirm.then_some(&PaymentClick::default()));
        }
        let result = match (&action, confirm) {
            // A pick is never a strong match (FR-21, FR-26.3).
            (PendingAction::Choose { patient }, true) => {
                let handle = self.handles.handle(tools::Target::Patient(*patient)).map_err(|_| internal("chosen patients have handles"))?;
                chosen(&call_id, &handle)
            }
            (PendingAction::Found { result, card }, true) => {
                if let Some(card) = card {
                    self.show(env, &call_id, spec.name, card.clone())?;
                }
                run::result(&call_id, ResultStatus::Succeeded, Some(result.clone()), "")
            }
            // «هیچ‌کدام», or a row token sent without confirming: never a pick (N-3).
            (PendingAction::Choose { .. } | PendingAction::ChooseNone | PendingAction::Found { .. }, _) => cancelled(&call_id, ""),
            (_, false) => {
                run::record_cancelled(env, turn.id, &call_id, spec, &action)?;
                let kind = match action {
                    PendingAction::Move { .. } => Action::Move,
                    PendingAction::Cancel { .. } => Action::Cancel,
                    _ => Action::Create,
                };
                turn.release(env.now);
                turn.results.push(cancelled(&call_id, ""));
                turn.stopped = true;
                self.show(env, &call_id, spec.name, Card::Cancelled { action: kind })?;
                return self.advance(env, None);
            }
            (_, true) => match run::confirm(env, &mut self.handles, turn.id, &call_id, spec, &action, freshness)? {
                Decided::NeedsSync => return Ok(Step::NeedsSync(turn.id)),
                Decided::Changed { card, action, token } => {
                    // Every other token of the card (the chooser's other rows) is void now (T6.2).
                    let holding = turn.holding.as_mut().expect("checked above");
                    holding.actions = vec![(token, action)];
                    holding.issued_at = env.now;
                    self.show(env, &call_id, spec.name, card)?;
                    return Ok(Step::Hold);
                }
                Decided::Ended { result, card } => {
                    let succeeded = result.status() == ResultStatus::Succeeded;
                    turn.wrote |= succeeded;
                    turn.release(env.now);
                    turn.stopped |= !succeeded;
                    turn.results.push(result);
                    let card = self.with_undo(env, card)?;
                    self.show(env, &call_id, spec.name, card)?;
                    return self.advance(env, None);
                }
            },
        };
        let turn = self.turn.as_mut().expect("running");
        turn.release(env.now);
        turn.results.push(result);
        self.advance(env, None)
    }

    /// The colleague confirmed a payment card, with the method and the tick they picked on it.
    pub fn pay(&mut self, env: &Env, token: &str, click: &PaymentClick) -> Result<Step, Message> {
        let (call_id, tool, action, issued_at) = self.held(token)?;
        let PendingAction::Payment(pending) = action else {
            return Err(Message::new("assistant.errors.cardExpired"));
        };
        let turn = self.turn.as_ref().expect("a card waits");
        if env.now - issued_at > CONFIRMATION_TTL_MS || Self::turn_expired(env, turn) {
            return self.expire_card(env, &call_id, tool);
        }
        self.decide_payment(env, &call_id, tool, pending, Some(click))
    }

    /// Runs a click on a payment card; None for «انصراف».
    fn decide_payment(&mut self, env: &Env, call_id: &str, tool: Tool, pending: Pending, click: Option<&PaymentClick>) -> Result<Step, Message> {
        let spec = tools::spec_of(tool);
        let turn = self.turn.as_mut().expect("a card waits");
        let clicked = match (pending, click) {
            (Pending::Record { asked, account }, Some(click)) => {
                payment::record(env, &self.stored_id, turn.id, call_id, spec, &asked, &account, click)?
            }
            (Pending::Record { asked, .. }, None) => {
                let card = payment::cancelled_card(env, &asked)?;
                run::record_cancelled(env, turn.id, call_id, spec, &PendingAction::Payment(pending))?;
                Clicked::Ended { result: cancelled(call_id, ""), card }
            }
            (Pending::PickAmount(asked), Some(_)) => payment::pick(env, turn.id, call_id, spec, asked)?,
            // «هیچ‌کدام», or an amount's token sent without confirming: never a pick.
            (Pending::PickAmount(payment::Asked { patient, method, .. }) | Pending::NoAmount { patient, method }, _) => {
                Clicked::Ended { result: cancelled(call_id, ""), card: payment::form_card(env, &patient, FormReason::Amount, None, method)? }
            }
        };
        match clicked {
            Clicked::Replaced { card, action, token } => {
                let holding = turn.holding.as_mut().expect("checked above");
                holding.actions = vec![(token, action)];
                holding.issued_at = env.now;
                self.show(env, call_id, spec.name, card)?;
                Ok(Step::Hold)
            }
            Clicked::Ended { result, card } => {
                turn.release(env.now);
                turn.stopped |= result.status() != ResultStatus::Succeeded;
                turn.results.push(result);
                self.show(env, call_id, spec.name, card)?;
                self.advance(env, None)
            }
            Clicked::Already { result, card } => {
                turn.release(env.now);
                turn.stopped |= result.status() != ResultStatus::Succeeded;
                turn.results.push(result);
                self.events.push(Event::Card { call_id: call_id.to_owned(), card });
                self.advance(env, None)
            }
            Clicked::Recorded { result, mut card, payment } => {
                turn.wrote = true;
                turn.release(env.now);
                turn.results.push(result);
                // «برگرداندن» on the phone ends with its connection.
                if let (PaymentCard::Recorded { undo_token, undo_until, .. }, false) = (&mut card, turn.phone_left) {
                    let (token, until) = (run::token(), env.now + CONFIRMATION_TTL_MS);
                    self.undo_payments.insert(token.clone(), (payment, until));
                    (*undo_token, *undo_until) = (Some(token), Some(until));
                }
                // Its history line was saved with the payment.
                self.events.push(Event::Card { call_id: call_id.to_owned(), card: Card::Payment(card) });
                self.advance(env, None)
            }
        }
    }

    /// «تغییر در فرم»: the waiting payment card becomes one that only offers the form, with the method
    /// picked so far. Nothing was recorded, so there is no log row (FR-113).
    pub fn payment_form(&mut self, env: &Env, token: &str, method: Option<&str>) -> Result<Step, Message> {
        let (call_id, tool, action, issued_at) = self.held(token)?;
        let PendingAction::Payment(Pending::Record { asked, .. }) = action else {
            return Err(Message::new("assistant.errors.cardExpired"));
        };
        let turn = self.turn.as_ref().expect("a card waits");
        if env.now - issued_at > CONFIRMATION_TTL_MS || Self::turn_expired(env, turn) {
            return self.expire_card(env, &call_id, tool);
        }
        let method = method.map(payment::known_method).transpose()?.or(asked.method);
        let card = payment::form_card(env, &asked.patient, FormReason::Edit, Some(asked.amount), method)?;
        let turn = self.turn.as_mut().expect("a card waits");
        turn.release(env.now);
        turn.results.push(run::result(&call_id, ResultStatus::Succeeded, Some(json!({ "status": "shown" })), ""));
        self.show(env, &call_id, tools::spec_of(tool).name, card)?;
        self.advance(env, None)
    }

    /// «بررسی دوباره» on a card whose other computers could not be checked: syncs, then shows
    /// the card again with the checks read now and a new token (design, DESIGN-043).
    pub fn recheck(&mut self, env: &Env, token: &str, freshness: Option<Freshness>) -> Result<Step, Message> {
        let (call_id, tool, action, issued_at) = self.held(token)?;
        let turn = self.turn.as_ref().expect("a card waits");
        if env.now - issued_at > CONFIRMATION_TTL_MS || Self::turn_expired(env, turn) {
            return self.expire_card(env, &call_id, tool);
        }
        let Some(freshness) = freshness else {
            return Ok(Step::NeedsSync(turn.id));
        };
        let (card, action, token) = run::confirmation(env, action, freshness, None, false)?;
        let holding = self.turn.as_mut().and_then(|turn| turn.holding.as_mut()).expect("checked above");
        holding.actions = vec![(token, action)];
        holding.issued_at = env.now;
        self.show(env, &call_id, tools::spec_of(tool).name, card)?;
        Ok(Step::Hold)
    }

    /// Undoes a booking the assistant made for this colleague, or a payment they confirmed, within
    /// 5 minutes (FR-28, FR-110).
    pub fn undo(&mut self, env: &Env, token: &str) -> Result<Card, Message> {
        if let Some((kept, until)) = self.undo_payments.get(token) {
            if env.now > *until {
                return Err(Message::new("assistant.payment.undoOver"));
            }
            // The token goes only after an answer: a write that failed may be tried again.
            let undone = payment::undo(env, &self.stored_id, kept)?;
            self.undo_payments.remove(token);
            return match undone {
                Ok(card) => {
                    self.events.push(Event::Card { call_id: UNDO_CALL.to_owned(), card: card.clone() });
                    Ok(card)
                }
                Err(card) => {
                    self.show(env, UNDO_CALL, history::UNDO_PAYMENT, card.clone())?;
                    Ok(card)
                }
            };
        }
        let Some((booked, expires_at)) = self.undo.remove(token) else {
            return Err(Message::new("assistant.errors.cardExpired"));
        };
        if env.now > expires_at {
            return Err(Message::new("assistant.errors.cardExpired"));
        }
        let card = match run::undo(env, &booked)? {
            Ok(card) | Err(card) => card,
        };
        self.show(env, UNDO_CALL, history::UNDO, card.clone())?;
        Ok(card)
    }
}

/// Keeps a card that ran out unanswered in the history as "expired" («منقضی شد»).
fn record_expired_card(db: &rusqlite::Connection, conversation: &[u8; 16], user_id: &str, tool: Tool, now: i64) -> Result<(), Message> {
    let expired = CardRow { tool: tools::spec_of(tool).name, outcome: "expired", ..CardRow::default() };
    history::add_message(db, conversation, user_id, &NewMessage::Card(&expired), now)
}

/// Whether `reply` belongs to `request`: its turn, and for a new model reply the step after the one
/// it answers (contract: 1 for a start, one more for each reply). An end without a reply has no new step.
pub fn answers(reply: &TurnReply, request: &Request) -> bool {
    let ended = matches!(reply.status, TurnStatus::Failed | TurnStatus::Cancelled);
    reply.turn_id == request.turn_id() && (ended || reply.step == request.step() + 1)
}

fn skipped(call_id: &str) -> ToolResult {
    cancelled(call_id, SKIPPED)
}

fn cancelled(call_id: &str, code: &str) -> ToolResult {
    ToolResult { call_id: call_id.to_owned(), status: ResultStatus::Cancelled.into(), result_json: String::new(), error_code: code.to_owned() }
}

fn failed(call_id: &str, code: &str) -> ToolResult {
    ToolResult { call_id: call_id.to_owned(), status: ResultStatus::Failed.into(), result_json: String::new(), error_code: code.to_owned() }
}

fn chosen(call_id: &str, handle: &str) -> ToolResult {
    ToolResult {
        call_id: call_id.to_owned(),
        status: ResultStatus::Succeeded.into(),
        result_json: json!({ "handle": handle }).to_string(),
        error_code: String::new(),
    }
}

/// The page's zone name if it fits the server's pattern (RC-14), else none (N-6).
fn zone_name(time_zone: &str) -> String {
    let valid = time_zone.len() <= MAX_ZONE_CHARS && time_zone.chars().all(|c| c.is_ascii_alphanumeric() || "_+/-".contains(c));
    if valid { time_zone.to_owned() } else { String::new() }
}

/// A turn with `text` outside every conversation, whose answer is only for this app (assistant_suggestions.rs).
pub fn question(env: &Env, text: String, role_id: &str, language: &str, time_zone: &str) -> Result<Request, Message> {
    let (offered, unavailable) = tools_here(env)?;
    Ok(Request::StartTurn(proto::StartTurnRequest {
        turn_id: random_id().to_vec(),
        conversation_id: random_id().to_vec(),
        text,
        attachments: Vec::new(),
        context: Vec::new(),
        allowed_tools: names(&offered),
        tool_catalog_version: tools::CATALOG_VERSION,
        unavailable_tools: names(&unavailable),
        role: Some(proto::AssistantRoleSnapshot { role_id: role_id.to_owned(), role_name: String::new() }),
        client_context: Some(client_context(env, language, time_zone)),
    }))
}

/// The tools the colleague may use now, and those that cannot work here whatever the role is: every
/// request that starts a turn names both. An error without a tool to offer.
fn tools_here(env: &Env) -> Result<(Vec<&'static str>, Vec<&'static str>), Message> {
    let unavailable = tools::unavailable_tools(env.origin, env.currency);
    let mut offered = tools::allowed_tools(&tools::fresh_permissions(env.db, env.user_id)?);
    offered.retain(|name| !unavailable.contains(name));
    if offered.is_empty() {
        return Err(Message::new("assistant.errors.notAllowed"));
    }
    Ok((offered, unavailable))
}

fn names(tools: &[&str]) -> Vec<String> {
    tools.iter().map(|name| (*name).to_owned()).collect()
}

fn client_context(env: &Env, language: &str, time_zone: &str) -> ClientContext {
    let local = env.zone.to_local(env.now);
    let days = dates::days_from_date(local.date);
    // 1 Monday .. 7 Sunday; Saturday is 0 from Saturday.
    let iso_weekday = ((dates::weekday_from_saturday(days) + 5) % 7 + 1) as u32;
    let (calendar, calendar_date) = match env.calendar {
        Calendar::Persian => {
            let (y, m, d) = dates::to_persian(local.date);
            (ContextCalendar::Persian, format!("{y:04}-{m:02}-{d:02}"))
        }
        // Lunar Hijri dates are display-only: the model gets Gregorian (Q-3).
        Calendar::Islamic => (ContextCalendar::Islamic, dates::iso_date(local.date)),
        Calendar::Gregory => (ContextCalendar::Gregorian, dates::iso_date(local.date)),
    };
    ClientContext {
        local_date_time: format!("{}T{:02}:{:02}", dates::iso_date(local.date), local.hour, local.minute),
        utc_offset_minutes: dates::utc_offset_minutes(env.zone, env.now) as i32,
        time_zone: zone_name(time_zone),
        iso_weekday,
        calendar: calendar.into(),
        calendar_date,
        language: language.chars().take(8).collect(),
    }
}

/// The colleague's live conversations. Dropped on lock, logout, a user switch and a
/// database restore or merge (AC-68): `owner` is the user and data epoch they belong to.
#[derive(Default)]
pub struct Live {
    owner: Option<(String, u64)>,
    conversations: HashMap<[u8; 16], Conversation>,
    /// By origin (`history::ORIGINS`): the text in that side's message box was heard, and how. It goes
    /// with the box, so it counts in whichever conversation the text is sent.
    pub heard: HashMap<&'static str, AudioSource>,
    /// What the page shows amounts in, if payments by the assistant know it: an amount without a unit is read in it.
    /// Not the owner's: the page tells it once, whoever logs in.
    pub currency: Option<Currency>,
    /// What an empty conversation suggested last (assistant_suggestions.rs).
    pub suggested: Option<Suggested>,
}

impl Live {
    /// This owner's conversations; anyone else's are dropped first.
    pub fn of(&mut self, user_id: &str, epoch: u64) -> &mut HashMap<[u8; 16], Conversation> {
        if self.owner.as_ref().is_none_or(|(user, e)| user != user_id || *e != epoch) {
            self.conversations.clear();
            self.heard.clear();
            self.suggested = None;
            self.owner = Some((user_id.to_owned(), epoch));
        }
        &mut self.conversations
    }

    /// Notes that `origin`'s message box got the words of a recording. With those of a file in it, it
    /// stays a file's, whatever is added.
    pub fn add_heard(&mut self, origin: &'static str, source: AudioSource) {
        let heard = self.heard.entry(origin).or_insert(source);
        if source == AudioSource::File {
            *heard = source;
        }
    }

    /// Whether conversation `id` is live and can take no more turns (FR-16).
    pub fn is_over(&self, id: &[u8; 16], now: i64) -> bool {
        self.conversations.get(id).is_some_and(|conversation| conversation.is_over(now))
    }

    /// Whether a turn runs in conversation `id`, or a card waits that can still be answered.
    pub fn is_busy(&self, id: &[u8; 16], now: i64) -> bool {
        self.conversations.get(id).is_some_and(|conversation| conversation.is_busy(now))
    }

    pub fn turn_runs(&self, id: &[u8; 16]) -> bool {
        self.conversations.get(id).is_some_and(Conversation::turn_runs)
    }

    /// Whether a turn or a transcription runs in conversation `id`.
    pub fn works(&self, id: &[u8; 16]) -> bool {
        self.conversations.get(id).is_some_and(Conversation::works)
    }

    /// Whether the card waiting in conversation `id` ran out.
    pub fn card_ran_out(&self, id: &[u8; 16], now: i64) -> bool {
        self.conversations.get(id).is_some_and(|conversation| conversation.card_ran_out(now))
    }

    /// What the latest turns of conversation `id` showed, and the number of their first message.
    pub fn live_part(&self, id: &[u8; 16], now: i64) -> Option<(i64, Vec<Event>)> {
        self.conversations.get(id)?.live_part(now)
    }

    /// Voids what conversation `id` was waiting for when it moves between the phone and the desktop
    /// (mobile FR-28, FR-29b, D-100): its undo tokens, and a card or a retry nobody answered, whose turn
    /// is dropped with nothing written. The history then reads "expired" for that card. A phone's
    /// turn still running goes on without raising cards. Returns the dropped turn, to cancel it on
    /// the server (N-7).
    pub fn void_buttons(
        &mut self,
        db: &rusqlite::Connection,
        id: &[u8; 16],
        user_id: &str,
        now: i64,
    ) -> Result<Option<[u8; 16]>, Message> {
        let Some(conversation) = self.conversations.get_mut(id) else { return Ok(None) };
        conversation.undo.clear();
        conversation.undo_payments.clear();
        if conversation.transcribing.is_some() {
            return Ok(conversation.stop());
        }
        let Some(turn) = &mut conversation.turn else { return Ok(None) };
        let turn_id = turn.id;
        if let Some(holding) = &turn.holding {
            let tool = holding.tool;
            self.conversations.remove(id);
            record_expired_card(db, id, user_id, tool, now)?;
            return Ok(Some(turn_id));
        }
        if turn.origin == history::ORIGIN_PHONE {
            turn.phone_left = true;
            return Ok(conversation.drop_unanswered());
        }
        Ok(None)
    }

    /// Drops everything. Returns the turns that were open, to cancel them on the server.
    pub fn clear(&mut self) -> Vec<[u8; 16]> {
        self.owner = None;
        self.heard.clear();
        self.suggested = None;
        self.conversations.drain().filter_map(|(_, conversation)| conversation.open_turn()).collect()
    }
}

#[cfg(test)]
mod tests {
    #[path = "../../assistant_payment_tests.rs"]
    mod payment_tests;
    #[path = "../../assistant_suggestions_tests.rs"]
    mod suggestions_tests;

    use super::*;
    use rusqlite::{params, Connection};

    use crate::assistant_dates::{FixedZone, LocalDateTime, LocalZone};
    use crate::assistant_run::Asks;
    use crate::assistant_server::loopback::{Answer, Loopback};
    use crate::assistant_server::{AssistantServer, ScriptedReply, ScriptedServer, ScriptedTurn};
    use crate::localdb;
    use crate::patients::{self, PatientInput};
    use crate::{appointments, medical_alerts};
    use crate::roles::RoleInput;

    const TEHRAN: FixedZone = FixedZone(210);
    const BOSS: [u8; 16] = [1; 16];
    const FRONT: [u8; 16] = [2; 16];
    const DOCTOR: [u8; 16] = [0xd; 16];

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-assistant-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[19u8; 32]).unwrap();
        localdb::record_login(&db, &BOSS, "boss", "", localdb::ROLE_MANAGER, 1).unwrap();
        localdb::add_user(&db, &DOCTOR, "dr", "دکتر نمونه", true, 1).unwrap();
        db
    }

    fn patient(db: &Connection, identity: &str, first_name: &str, last_name: &str) -> [u8; 16] {
        let input = PatientInput {
            identity: identity.into(),
            first_name: first_name.into(),
            last_name: last_name.into(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            birth_date: String::new(),
            gender: String::new(),
            blood_type: String::new(),
            phone: "09120001234".into(),
            landline: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        };
        hex::decode(patients::save_patient(db, None, &input, 1).unwrap().id).unwrap().try_into().unwrap()
    }

    /// A colleague whose role has everything but booking without a card.
    fn front_desk(db: &Connection) -> String {
        colleague_with(db, roles::all().into_iter().filter(|p| p != roles::AI_APPOINTMENTS_AUTO_CREATE).collect())
    }

    /// The colleague FRONT, with a role of exactly `permissions`.
    fn colleague_with(db: &Connection, permissions: Vec<String>) -> String {
        let boss = crate::auth::SessionInfo {
            user_id: hex::encode(BOSS),
            username: String::new(),
            full_name: String::new(),
            role: localdb::ROLE_MANAGER.into(),
            permissions: roles::all(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        };
        let role = roles::save(db, &boss, None, &RoleInput { name: "Front".into(), description: String::new(), permissions }, 1).unwrap();
        localdb::record_login(db, &FRONT, "front", "", localdb::ROLE_STAFF, 1).unwrap();
        localdb::set_role(db, &FRONT, &role.id).unwrap();
        hex::encode(FRONT)
    }

    /// 1405/09/28 (Saturday 2026-12-19), 08:00 in Tehran.
    fn now() -> i64 {
        let date = dates::Date { year: 2026, month: 12, day: 19 };
        TEHRAN.to_millis(LocalDateTime { date, hour: 8, minute: 0 }).unwrap()
    }

    /// An open session of `user`, with no permission: whatever runs must read them fresh.
    fn session_of(user: &str) -> &'static crate::auth::SessionInfo {
        Box::leak(Box::new(crate::auth::SessionInfo {
            user_id: user.to_owned(),
            username: String::new(),
            full_name: String::new(),
            role: String::new(),
            permissions: Vec::new(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }))
    }

    fn env<'a>(db: &'a Connection, user: &'a str, now: i64) -> Env<'a> {
        Env {
            db,
            user_id: user,
            session: session_of(user),
            zone: &TEHRAN,
            calendar: Calendar::Persian,
            now,
            server_offset: 0,
            origin: history::ORIGIN_DESKTOP,
            currency: Some(Currency::Toman),
        }
    }

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall { call_id: id.into(), name: name.into(), arguments_json: arguments.to_string() }
    }

    fn reply(status: TurnStatus, step: u32, text: &str, tool_calls: Vec<ToolCall>) -> ScriptedReply {
        ScriptedReply::Reply(TurnReply {
            turn_id: Vec::new(),
            status,
            step,
            assistant_message: text.into(),
            tool_calls,
            failure_reason: String::new(),
            transcript: String::new(),
            expires_at: i64::MAX,
        })
    }

    fn calls(step: u32, tool_calls: Vec<ToolCall>) -> ScriptedReply {
        reply(TurnStatus::ToolCallsRequired, step, "", tool_calls)
    }

    fn says(text: &str) -> ScriptedReply {
        reply(TurnStatus::Completed, 9, text, Vec::new())
    }

    fn ask(server: &dyn AssistantServer, request: &Request) -> Result<TurnReply, ServerError> {
        tauri::async_runtime::block_on(server.send("token", request, REQUEST_TIMEOUT))
    }

    /// The caller's loop (lib.rs) with a fake server and a fake sync that always succeeds.
    fn drive(conversation: &mut Conversation, env: &Env, server: &dyn AssistantServer, mut step: Step) -> Step {
        loop {
            step = match step {
                Step::Send(request) => conversation.on_reply(env, &request, ask(server, &request)).unwrap(),
                Step::NeedsSync(turn) => conversation.resume(env, turn, Freshness::Fresh).unwrap(),
                other => return other,
            };
        }
    }

    fn submitted(server: &ScriptedServer) -> Vec<ToolResult> {
        server
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::SubmitToolResults(results) => Some(results.results),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn appointments(db: &Connection) -> i64 {
        db.query_row("SELECT count(*) FROM appointments WHERE deleted_at IS NULL", [], |row| row.get(0)).unwrap()
    }

    fn book_tomorrow() -> ToolCall {
        call("c2", "create_appointment", json!({ "patient": "{{h0}}", "date": { "relativeDays": 1 }, "time": "10:00" }))
    }

    fn search_then_book() -> Vec<ScriptedTurn> {
        vec![ScriptedTurn {
            replies: vec![
                calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" }))]),
                calls(2, vec![book_tomorrow()]),
                says("انجام شد"),
            ],
        }]
    }

    fn confirm_token(conversation: &mut Conversation) -> String {
        conversation
            .drain_events()
            .into_iter()
            .find_map(|e| match e {
                Event::Card { card: Card::Confirm { token, .. }, .. } => Some(token),
                _ => None,
            })
            .expect("a confirmation card")
    }

    fn notices(conversation: &mut Conversation) -> Vec<String> {
        conversation
            .drain_events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Notice { key, .. } => Some(key),
                _ => None,
            })
            .collect()
    }

    /// US-3, AC-31, AC-42: a strong match, autoCreate and a fresh sync book without a card;
    /// no patient field from the database reaches the server.
    #[test]
    fn a_clear_request_books_without_a_card_and_sends_no_patient_data() {
        let db = database("auto");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();

        let step = conversation.send(&env, "برای سارا نمونه فردا ساعت ۱۰ صبح نوبت بزن", true, "manager", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        assert_eq!(appointments(&db), 1);
        let events = conversation.drain_events();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Card { card: Card::Done { action: Action::Create, undo_token: Some(_), .. }, .. })));

        let sent = serde_json::to_string(&submitted(&server)).unwrap();
        for private in ["سارا", "نمونه", "0012345679", "1234", &hex::encode(sara), &hex::encode(DOCTOR)] {
            assert!(!sent.contains(private), "{private} reached the server");
        }
        assert!(sent.contains("booked"));
        assert!(conversation.retry(env.now).is_none(), "the turn is over");
    }

    /// The rows of the "did you mean" card, with their names, and its "none of them" token.
    fn meant(conversation: &mut Conversation, expected: Asks) -> (Vec<(String, String)>, String) {
        let card = conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Card { card: Card::Chooser { asks, rows, none_token }, .. } => Some((asks, rows, none_token)),
            _ => None,
        });
        let (asks, rows, none_token) = card.expect("a question");
        assert_eq!(asks, expected);
        let name = |patient: &run::PatientView| format!("{} {}", patient.first_name, patient.last_name).trim().to_owned();
        (rows.into_iter().map(|row| (row.token, name(&row.patient))).collect(), none_token)
    }

    /// A doctor whose name is only similar is asked about, and a booking with them then waits on its card.
    #[test]
    fn a_similar_doctor_name_asks_whom_then_before_booking() {
        // The last one is found only by what the model thinks it may be.
        for (typed, spelling, asks) in
            [("بهادینی", "", true), ("بهاالدین", "", true), ("دکتر بهاالدینی", "", false), ("Bahaeddini", "بهاالدینی", true)]
        {
            let db = database("similar-doctor");
            patient(&db, "0012345679", "سارا", "نمونه");
            localdb::add_user(&db, &[0xe; 16], "dr2", "محمد بهاالدینی", true, 1).unwrap();
            let user = hex::encode(BOSS);
            let env = env(&db, &user, now());
            let mut conversation = Conversation::new(&env).unwrap();
            let booking = json!({ "patient": "{{h0}}", "doctor": "{{h1}}", "date": { "relativeDays": 1 }, "time": "10:00" });
            let spellings: Vec<&str> = [spelling].into_iter().filter(|spelling| !spelling.is_empty()).collect();
            let doctor = json!({ "name": typed, "spellings": spellings });
            let server = ScriptedServer::new(vec![ScriptedTurn {
                replies: vec![
                    calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" })), call("c2", "list_doctors", doctor.clone())]),
                    calls(2, vec![call("c3", "create_appointment", booking)]),
                    says("انجام شد"),
                ],
            }]);
            let step = conversation.send(&env, "فردا ساعت ۱۰ صبح برای سارا نمونه نوبت بزن", true, "manager", "fa", "").unwrap();
            let step = drive(&mut conversation, &env, &server, step);
            if !asks {
                assert_eq!((step, appointments(&db)), (Step::Finished, 1), "{typed}");
                continue;
            }
            assert_eq!(step, Step::Hold, "{typed}");
            let (rows, _) = meant(&mut conversation, Asks::MeantDoctor);
            assert_eq!(rows.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(), ["محمد بهاالدینی"]);
            let step = conversation.decide(&env, &rows[0].0, true, None).unwrap();
            assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold, "{typed}");
            assert_eq!(card_reasons(&mut conversation).map(|(reasons, _)| reasons), Some(vec!["doctorNotCertain"]), "{typed}");
            assert_eq!(appointments(&db), 0);
        }
    }

    /// So is a patient, but never before one whose name is as written.
    #[test]
    fn a_similar_patient_name_asks_whom_then_before_booking() {
        let db = database("similar-patient");
        patient(&db, "0012345679", "صارا", "نمونهه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let book = |conversation: &mut Conversation, server: &ScriptedServer| {
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
            drive(conversation, &env, server, step)
        };
        let mut guessed = Conversation::new(&env).unwrap();
        let server = ScriptedServer::new(search_then_book());
        assert_eq!(book(&mut guessed, &server), Step::Hold);
        let (rows, _) = meant(&mut guessed, Asks::MeantPatient);
        assert_eq!(rows.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(), ["صارا نمونهه"]);
        let step = guessed.decide(&env, &rows[0].0, true, None).unwrap();
        assert_eq!(drive(&mut guessed, &env, &server, step), Step::Hold);
        assert_eq!(card_reasons(&mut guessed).map(|(reasons, _)| reasons), Some(vec!["patientNotCertain"]));
        assert_eq!(appointments(&db), 0);

        patient(&db, "0012345687", "سارا", "نمونه");
        assert_eq!(book(&mut Conversation::new(&env).unwrap(), &ScriptedServer::new(search_then_book())), Step::Finished, "the exact name alone");
        assert_eq!(appointments(&db), 1);
    }

    /// "None of them" is a name that was not found; a row without confirming is no pick (N-3).
    #[test]
    fn none_of_the_similar_names_is_not_found() {
        let db = database("similar-none");
        patient(&db, "0012345679", "صارا", "نمونهه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        for none in [true, false] {
            let server = ScriptedServer::new(vec![ScriptedTurn {
                replies: vec![calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" }))]), says("باشد")],
            }]);
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
            assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold);
            let (rows, none_token) = meant(&mut conversation, Asks::MeantPatient);
            let step = conversation.decide(&env, if none { &none_token } else { &rows[0].0 }, none, None).unwrap();
            assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
            let answer = submitted(&server).remove(0);
            let form = conversation.drain_events().into_iter().any(|e| {
                matches!(e, Event::Card { card: Card::NotFound { first_name, last_name }, .. } if first_name == "سارا" && last_name == "نمونه")
            });
            assert_eq!(form, none);
            if none {
                let body: serde_json::Value = serde_json::from_str(&answer.result_json).unwrap();
                assert_eq!((answer.status(), &body["matches"]), (ResultStatus::Succeeded, &json!(0)));
            } else {
                assert_eq!(answer.status(), ResultStatus::Cancelled);
            }
        }
    }

    /// FR-28: the colleague's own booking can be undone once, within 5 minutes.
    #[test]
    fn a_booking_is_undone_once() {
        let db = database("undo");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let token = conversation
            .drain_events()
            .into_iter()
            .find_map(|e| match e {
                Event::Card { card: Card::Done { undo_token: Some(token), .. }, .. } => Some(token),
                _ => None,
            })
            .unwrap();
        assert_eq!(conversation.undo(&env, &token).unwrap(), Card::Cancelled { action: Action::Undo });
        assert_eq!(appointments(&db), 0);
        assert!(conversation.undo(&env, &token).is_err(), "once");
    }

    /// FR-38, AC-33, AC-36: without autoCreate the booking waits for one click; the token
    /// works once.
    #[test]
    fn a_card_books_once_on_its_click() {
        let db = database("card");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();

        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold);
        let reasons = conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Card { card: Card::Confirm { token, reasons, .. }, .. } => Some((token, reasons)),
            _ => None,
        });
        let (token, reasons) = reasons.expect("a confirmation card");
        assert_eq!(reasons, vec!["noAutoPermission"]);
        assert_eq!(appointments(&db), 0, "nothing before the click");
        assert!(conversation.decide(&env, "not-a-token", true, Some(Freshness::Fresh)).is_err());
        assert_eq!(conversation.decide(&env, &token, true, None).unwrap(), Step::NeedsSync(conversation.open_turn().unwrap()), "a fresh sync first");

        let step = conversation.decide(&env, &token, true, Some(Freshness::Fresh)).unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        assert_eq!(appointments(&db), 1);
        assert!(conversation.decide(&env, &token, true, Some(Freshness::Fresh)).is_err(), "a second click does nothing");
        assert_eq!(appointments(&db), 1);
    }

    /// FR-38.4: a card older than 5 minutes does nothing.
    #[test]
    fn an_expired_card_does_nothing() {
        let db = database("expired");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let start = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&start).unwrap();
        let step = conversation.send(&start, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &start, &server, step);
        let token = confirm_token(&mut conversation);
        let late = env(&db, &user, now() + CONFIRMATION_TTL_MS + 1);
        let step = conversation.decide(&late, &token, true, Some(Freshness::Fresh)).unwrap();
        drive(&mut conversation, &late, &server, step);
        assert_eq!(appointments(&db), 0);
        assert_eq!(submitted(&server).pop().unwrap().status(), ResultStatus::Cancelled);
    }

    /// Mobile FR-28, FR-29b, AC-36: when the phone lets go, a waiting card is dropped with nothing
    /// written, its token is void and the history reads "expired"; undo tokens are void too.
    #[test]
    fn buttons_are_void_once_the_phone_lets_go() {
        let db = database("void");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold);
        let (id, turn) = (conversation.stored_id, conversation.open_turn());
        let mut live = Live::default();
        live.of(&user, 1).insert(id, conversation);
        // N-7: the dropped turn is given back, to cancel it on the server.
        assert_eq!(live.void_buttons(&db, &id, &user, env.now).unwrap(), turn);
        assert!(live.of(&user, 1).is_empty() && !live.is_over(&id, env.now));
        assert_eq!(appointments(&db), 0);
        let last = history::open(&db, &hex::encode(id), &user).unwrap().pop().unwrap();
        assert_eq!((last.tool.as_str(), last.outcome.as_str()), ("create_appointment", "expired"));

        let boss = hex::encode(BOSS);
        let env = Env { user_id: &boss, ..env };
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        assert_eq!(conversation.undo.len(), 1);
        let id = conversation.stored_id;
        live.of(&boss, 1).insert(id, conversation);
        live.void_buttons(&db, &id, &boss, env.now).unwrap();
        assert!(live.of(&boss, 1)[&id].undo.is_empty(), "the conversation stays, without its undo");
        assert_eq!(appointments(&db), 1, "a booking already done stays");
    }

    /// `env` for what `caller` asks of `conversation`, with the origin as lib.rs sets it.
    fn asked_from<'a>(conversation: &Conversation, env: &Env<'a>, caller: &'static str) -> Env<'a> {
        Env { origin: conversation.origin(caller), ..*env }
    }

    /// (tool, outcome, origin) of each logged action, oldest first.
    fn logged(db: &Connection) -> Vec<(String, String, String)> {
        let mut statement = db.prepare("SELECT tool, outcome, origin FROM ai_actions ORDER BY rowid").unwrap();
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).unwrap();
        rows.map(Result::unwrap).collect()
    }

    fn row(tool: &str, outcome: &str) -> (String, String, String) {
        (tool.into(), outcome.into(), history::ORIGIN_PHONE.into())
    }

    /// DBA-021 finding 4: every action of a phone's turn is logged as the phone's: an automatic
    /// booking and its undo, a confirmed card, «انصراف», and a refused call.
    #[test]
    fn a_phones_actions_are_logged_as_the_phones() {
        let db = database("phone-origin");
        patient(&db, "0012345679", "سارا", "نمونه");
        let boss = hex::encode(BOSS);
        let env = Env { origin: history::ORIGIN_PHONE, ..env(&db, &boss, now()) };
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let undo = conversation.undo.keys().next().unwrap().clone();
        conversation.undo(&asked_from(&conversation, &env, history::ORIGIN_PHONE), &undo).unwrap();
        assert_eq!(logged(&db), [row("create_appointment", "succeeded"), row(history::UNDO, "succeeded")]);

        let front = front_desk(&db);
        let env = Env { user_id: &front, ..env };
        for (confirm, outcome) in [(false, "cancelled"), (true, "succeeded")] {
            let server = ScriptedServer::new(search_then_book());
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
            drive(&mut conversation, &env, &server, step);
            let token = confirm_token(&mut conversation);
            let step = conversation.decide(&env, &token, confirm, Some(Freshness::Fresh)).unwrap();
            drive(&mut conversation, &env, &server, step);
            assert_eq!(logged(&db).last(), Some(&row("create_appointment", outcome)));
        }

        // The role changes between the offer and the call: refused, and logged as such.
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        let permissions = roles::all().into_iter().filter(|p| p != roles::AI_APPOINTMENTS_CREATE && p != roles::AI_APPOINTMENTS_AUTO_CREATE).collect();
        db.execute("UPDATE users SET role = 'staff' WHERE id = ?1", [FRONT]).unwrap();
        db.execute("DELETE FROM roles WHERE name = 'Front'", []).unwrap();
        colleague_with(&db, permissions);
        drive(&mut conversation, &env, &server, step);
        assert_eq!(logged(&db).last(), Some(&row("create_appointment", "denied")));
    }

    /// Mobile FR-29b, FR-29c, D-100: a phone's turn runs on after the phone left. What it does is still
    /// logged as the phone's; its booking offers no undo.
    #[test]
    fn a_turn_that_outlives_its_phone_keeps_its_origin() {
        let db = database("phone-left");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let from_phone = Env { origin: history::ORIGIN_PHONE, ..env(&db, &user, now()) };
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&from_phone).unwrap();
        assert_eq!(conversation.origin(history::ORIGIN_DESKTOP), history::ORIGIN_DESKTOP, "no turn: the caller's");
        let step = conversation.send(&from_phone, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        let id = conversation.stored_id;
        let mut live = Live::default();
        live.of(&user, 1).insert(id, conversation);
        live.void_buttons(&db, &id, &user, from_phone.now).unwrap();

        let conversation = live.of(&user, 1).get_mut(&id).unwrap();
        let env = asked_from(conversation, &from_phone, history::ORIGIN_DESKTOP);
        assert_eq!(env.origin, history::ORIGIN_PHONE);
        assert_eq!(drive(conversation, &env, &server, step), Step::Finished);
        assert_eq!(logged(&db), [row("create_appointment", "succeeded")]);
        assert!(conversation.undo.is_empty());
        assert!(conversation.drain_events().iter().any(|e| matches!(e, Event::Card { card: Card::Done { undo_token: None, .. }, .. })));
        assert_eq!(conversation.origin(history::ORIGIN_DESKTOP), history::ORIGIN_DESKTOP, "the turn is over");
    }

    /// D-100: a card a phone's turn would raise after the phone left is dropped and kept as expired;
    /// nothing waits on the desktop. A turn sent from the desktop is not affected.
    #[test]
    fn a_card_after_the_phone_left_is_dropped() {
        let db = database("late-card");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        for (origin, waits) in [(history::ORIGIN_PHONE, false), (history::ORIGIN_DESKTOP, true)] {
            let env = Env { origin, ..env(&db, &user, now()) };
            let server = ScriptedServer::new(search_then_book());
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
            let id = conversation.stored_id;
            let mut live = Live::default();
            live.of(&user, 1).insert(id, conversation);
            live.void_buttons(&db, &id, &user, env.now).unwrap();

            let conversation = live.of(&user, 1).get_mut(&id).unwrap();
            assert_eq!(drive(conversation, &env, &server, step), if waits { Step::Hold } else { Step::Finished }, "{origin}");
            let shown = conversation.drain_events().iter().any(|e| matches!(e, Event::Card { card: Card::Confirm { .. }, .. }));
            assert_eq!(shown, waits, "{origin}");
            let stored = history::open(&db, &hex::encode(id), &user).unwrap();
            assert_eq!(stored.iter().any(|m| m.outcome == "expired" && m.tool == "create_appointment"), !waits, "{origin}");
            if !waits {
                assert_eq!(submitted(&server).pop().unwrap().status(), ResultStatus::Cancelled);
            }
        }
        assert_eq!(appointments(&db), 0);
    }

    /// D-100: a phone's turn stops, and does nothing more, once its colleague's role lost `mobile.use`,
    /// with the server's answer or after a sync. A desktop turn does not need it.
    #[test]
    fn a_phones_turn_stops_without_mobile_use() {
        let db = database("mobile-use");
        patient(&db, "0012345679", "سارا", "نمونه");
        let without = roles::all().into_iter().filter(|p| p != roles::MOBILE_USE && p != roles::MOBILE_FILES).collect();
        let user = colleague_with(&db, without);
        for (origin, booked) in [(history::ORIGIN_PHONE, 0), (history::ORIGIN_DESKTOP, 1)] {
            let env = Env { origin, ..env(&db, &user, now()) };
            let server = ScriptedServer::new(search_then_book());
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
            let end = drive(&mut conversation, &env, &server, step);
            assert_eq!(matches!(end, Step::Abort(_)), booked == 0, "{origin}: {end:?}");
            assert_eq!(appointments(&db), booked, "{origin}");
            assert!(conversation.turn.is_none());
        }

        let boss = hex::encode(BOSS);
        let env = Env { user_id: &boss, origin: history::ORIGIN_PHONE, ..env(&db, &user, now()) };
        let mut conversation = Conversation::new(&env).unwrap();
        conversation.send(&env, "سلام", true, "manager", "fa", "").unwrap();
        let env = Env { user_id: &user, ..env };
        let turn = conversation.turn.as_mut().unwrap();
        turn.waits = Waits::Sync;
        let id = turn.id;
        assert_eq!(conversation.resume(&env, id, Freshness::Fresh).unwrap(), Step::Abort(id), "after a sync");
    }

    /// D-100: a turn waiting for a retry goes with the phone, so the conversation is free again.
    #[test]
    fn a_retry_nobody_can_ask_for_ends_with_the_phone() {
        let db = database("retry-left");
        let user = hex::encode(BOSS);
        let env = Env { origin: history::ORIGIN_PHONE, ..env(&db, &user, now()) };
        for leaves_first in [false, true] {
            let mut conversation = Conversation::new(&env).unwrap();
            let Step::Send(request) = conversation.send(&env, "سلام", true, "manager", "fa", "").unwrap() else { panic!("a start") };
            let turn = conversation.open_turn().unwrap();
            let id = conversation.stored_id;
            let mut live = Live::default();
            live.of(&user, 1).insert(id, conversation);
            if leaves_first {
                assert_eq!(live.void_buttons(&db, &id, &user, env.now).unwrap(), None, "it runs on");
            }
            let step = live.of(&user, 1).get_mut(&id).unwrap().on_reply(&env, &request, Err(ServerError::Unreachable)).unwrap();
            // N-7: either way the server is told to drop the turn.
            assert_eq!(step, if leaves_first { Step::Abort(turn) } else { Step::Hold });
            let dropped = live.void_buttons(&db, &id, &user, env.now).unwrap();
            assert_eq!(dropped, (!leaves_first).then_some(turn));
            assert!(live.of(&user, 1)[&id].turn.is_none(), "leaves first: {leaves_first}");
        }
    }

    /// FR-40, AC-34: «انصراف» writes nothing, reports cancelled, and the log keeps it.
    #[test]
    fn cancelling_a_card_writes_nothing() {
        let db = database("cancel");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let token = confirm_token(&mut conversation);
        let step = conversation.decide(&env, &token, false, None).unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        assert_eq!(appointments(&db), 0);
        let last = submitted(&server).pop().unwrap();
        assert_eq!((last.status(), last.error_code.as_str()), (ResultStatus::Cancelled, ""));
        let logged = history::list_actions(&db, 0, false, false).unwrap();
        assert_eq!(logged.iter().map(|a| a.outcome.as_str()).collect::<Vec<_>>(), vec!["cancelled"]);
    }

    /// FR-37, AC-8: a permission removed while a card waits refuses the click.
    #[test]
    fn a_click_rereads_the_permissions() {
        let db = database("revoked");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let token = confirm_token(&mut conversation);
        localdb::set_role(&db, &FRONT, localdb::ROLE_STAFF).unwrap();
        let step = conversation.decide(&env, &token, true, Some(Freshness::Fresh)).unwrap();
        drive(&mut conversation, &env, &server, step);
        assert_eq!(appointments(&db), 0);
        let last = submitted(&server).pop().unwrap();
        assert_eq!((last.status(), last.error_code.as_str()), (ResultStatus::Denied, roles::AI_USE));
    }

    /// FR-45, AC-65: caps end the turn, and nothing beyond them runs.
    #[test]
    fn caps_end_the_turn() {
        let db = database("caps");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let check = |id: usize| {
            call(&format!("c{id}"), "check_time", json!({ "date": { "relativeDays": 1 }, "time": format!("{:02}:00", 13 + id) }))
        };
        let search = |id: usize, name: &&str| call(&format!("s{id}"), "search_patients", json!({ "name": name }));
        let cases = vec![
            ("nine calls", (0..9).map(check).collect::<Vec<_>>()),
            ("a repeated call", vec![check(1), check(1)]),
            ("six searches", ["الف ب", "پ ت", "ث ج", "چ ح", "خ د", "ذ ر"].iter().enumerate().map(|(i, n)| search(i, n)).collect()),
        ];
        for (case, step_calls) in cases {
            let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![calls(1, step_calls)] }]);
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "چند کار", true, "manager", "fa", "").unwrap();
            assert!(matches!(drive(&mut conversation, &env, &server, step), Step::Abort(_)), "{case}");
            assert!(submitted(&server).is_empty(), "{case}: no results sent");
            assert!(!conversation.turn.is_some(), "{case}");
        }
    }

    /// FR-40, FR-41, AC-66: a call not offered, with bad arguments or a foreign handle fails,
    /// and the rest of its step is skipped.
    #[test]
    fn bad_calls_fail_and_skip_the_rest() {
        let db = database("bad");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let doctors = call("c9", "list_doctors", json!({}));
        let cases = [
            (call("c1", "delete_everything", json!({})), "not_offered"),
            (call("c1", "search_patients", json!({ "name": "سارا", "nationalCode": "0012345679" })), "invalid_arguments"),
            (call("c1", "get_patient_details", json!({ "patient": "p_abc123def4" })), "unknown_handle"),
        ];
        for (bad, code) in cases {
            let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![calls(1, vec![bad, doctors.clone()]), says("نشد")] }]);
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "کاری بکن", true, "front", "fa", "").unwrap();
            assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
            let results = submitted(&server);
            assert_eq!((results[0].status(), results[0].error_code.as_str()), (ResultStatus::Failed, code));
            assert_eq!((results[1].status(), results[1].error_code.as_str()), (ResultStatus::Cancelled, SKIPPED));
        }
    }

    /// AC-62, AC-64, AC-86: a retry sends the same request with the same turn id; a write
    /// is never repeated, and a failure after it says the change was saved.
    #[test]
    fn retries_never_repeat_a_write() {
        let db = database("retry");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(vec![ScriptedTurn {
            replies: vec![
                calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" }))]),
                calls(2, vec![book_tomorrow()]),
                ScriptedReply::Unreachable,
                ScriptedReply::Refuse(TURN_EXPIRED.into()),
            ],
        }]);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold, "unreachable: waits for a retry");
        assert!(notices(&mut conversation).contains(&"assistant.reasons.unreachable".to_owned()));
        let again = conversation.retry(env.now).expect("the same request");
        assert_eq!(conversation.retry(env.now), None, "a second click sends nothing");
        assert!(matches!(&again, Request::SubmitToolResults(_)));
        let turn_id = again.turn_id().to_vec();
        assert_eq!(drive(&mut conversation, &env, &server, Step::Send(again)), Step::Finished);
        let sent = server.requests();
        assert_eq!(sent[sent.len() - 1], sent[sent.len() - 2], "the retry is the same request");
        assert!(matches!(&sent[0], Request::StartTurn(start) if start.turn_id == turn_id));
        assert_eq!(appointments(&db), 1, "booked once");
        let notices = notices(&mut conversation);
        assert!(notices.contains(&"assistant.reasons.ai_turn_expired".to_owned()));
        assert!(notices.contains(&"assistant.reasons.replyLostAfterChange".to_owned()));
    }

    /// AC-63, FR-47: a known reason has its own key, an unknown one the generic key.
    #[test]
    fn reasons_map_to_their_own_keys() {
        assert_eq!(reason_key("ai_disabled"), "assistant.reasons.ai_disabled");
        assert_eq!(reason_key("ai_tool_catalog_outdated"), "assistant.reasons.ai_tool_catalog_outdated");
        assert_eq!(reason_key("provider said: <b>x</b>"), REASON_UNKNOWN);
    }

    /// FR-16, FR-43, AC-83, AC-84: context limits, expiry, and a reopened conversation.
    #[test]
    fn conversations_expire_and_reopen_with_own_texts_only() {
        let db = database("expiry");
        let user = hex::encode(BOSS);
        let start = now();
        let env0 = env(&db, &user, start);
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![says("سلام")] }]);
        let mut conversation = Conversation::new(&env0).unwrap();
        let step = conversation.send(&env0, "سلام", true, "manager", "fa", "Asia/Tehran").unwrap();
        let Step::Send(Request::StartTurn(first)) = &step else { panic!("start") };
        let context = first.client_context.as_ref().unwrap();
        assert_eq!((context.calendar(), context.calendar_date.as_str()), (ContextCalendar::Persian, "1405-09-28"));
        assert_eq!(context.iso_weekday, 6, "Saturday");
        assert_eq!(context.utc_offset_minutes, 210);
        let role = first.role.as_ref().unwrap();
        assert_eq!((role.role_id.as_str(), role.role_name.as_str()), ("manager", ""));
        drive(&mut conversation, &env0, &server, step);
        assert!(conversation.send(&env0, " ", true, "manager", "fa", "").is_err());

        let later = env(&db, &user, start + IDLE_LIMIT_MS + 1);
        assert!(conversation.is_over(later.now));
        conversation.drain_events();
        assert_eq!(conversation.send(&later, "دوباره", true, "manager", "fa", "").unwrap(), Step::Finished, "nothing sent");
        assert_eq!(conversation.drain_events(), vec![Event::Ended], "an idle conversation is over");

        let mut reopened = Conversation::reopen(&later, conversation.stored_id).unwrap();
        assert_ne!(reopened.server_id, conversation.server_id, "a new id");
        let Step::Send(Request::StartTurn(next)) = reopened.send(&later, "دوباره", true, "manager", "fa", "").unwrap() else {
            panic!("start")
        };
        assert_eq!(next.context, vec![ContextMessage { role: ContextRole::User.into(), text: "سلام".into() }], "own texts only");
        let long: Vec<_> = (0..10).map(|i| ContextMessage { role: ContextRole::User.into(), text: format!("{i}{}", "x".repeat(900)) }).collect();
        let kept = trimmed(&long);
        assert_eq!(kept.len(), 4, "about 4,000 characters");
        assert!(kept.last().unwrap().text.starts_with('9'), "the newest kept");
    }

    fn chooser_turn(expires_at: i64) -> Vec<ScriptedTurn> {
        let choose = call(
            "c2",
            "choose_patient",
            json!({ "candidates": ["{{h0}}", "{{h1}}"], "date": { "relativeDays": 1 }, "time": "10:00" }),
        );
        let mut step2 = calls(2, vec![choose]);
        if let ScriptedReply::Reply(reply) = &mut step2 {
            reply.expires_at = expires_at;
        }
        vec![ScriptedTurn {
            replies: vec![calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا" }))]), step2, says("انجام شد")],
        }]
    }

    /// Runs the turn up to the chooser and returns its row tokens; no sync is asked for before a click.
    fn chooser_rows(conversation: &mut Conversation, env: &Env, server: &ScriptedServer) -> Vec<(String, ChooserRowCheck)> {
        let mut step = conversation.send(env, "برای سارا فردا ساعت ۱۰ صبح نوبت بزن", true, "manager", "fa", "").unwrap();
        loop {
            step = match step {
                Step::Send(request) => conversation.on_reply(env, &request, ask(server, &request)).unwrap(),
                Step::Hold => break,
                other => panic!("no sync or other step before a click: {other:?}"),
            };
        }
        conversation
            .drain_events()
            .into_iter()
            .find_map(|e| match e {
                Event::Card { card: Card::Chooser { rows, .. }, .. } => {
                    Some(rows.into_iter().map(|r| (r.token, (r.booking.is_some(), r.warnings))).collect())
                }
                _ => None,
            })
            .expect("a chooser")
    }

    type ChooserRowCheck = (bool, Vec<&'static str>);

    /// T6, AC-88: each row books in one click after a sync for that patient only; the other
    /// rows are void; the pick is not a strong match; the result names the patient and the booking.
    #[test]
    fn a_chooser_row_books_in_one_click() {
        let db = database("chooser");
        let first = patient(&db, "0012345679", "سارا", "نمونه");
        let second = patient(&db, "1234567891", "سارا", "مثال");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(chooser_turn(i64::MAX));
        let mut conversation = Conversation::new(&env).unwrap();
        let rows = chooser_rows(&mut conversation, &env, &server);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|(_, (preview, warnings))| *preview && warnings.is_empty()), "{rows:?}");
        assert_eq!(appointments(&db), 0);

        let (token, _) = &rows[0];
        assert_eq!(conversation.decide(&env, token, true, None).unwrap(), Step::NeedsSync(conversation.open_turn().unwrap()), "the sync runs after the click");
        let step = conversation.decide(&env, token, true, Some(Freshness::Fresh)).unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        let booked: Vec<Vec<u8>> = db
            .prepare("SELECT patient_id FROM appointments WHERE deleted_at IS NULL")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(booked.len(), 1);
        assert!(booked[0] == first || booked[0] == second);
        let chooser = submitted(&server).into_iter().find(|r| r.call_id == "c2").unwrap();
        let body: serde_json::Value = serde_json::from_str(&chooser.result_json).unwrap();
        assert!(body["handle"].as_str().is_some_and(|h| h.starts_with("p_")));
        assert_eq!(body["booking"]["status"], "booked");
        assert!(conversation.decide(&env, &rows[1].0, true, Some(Freshness::Fresh)).is_err(), "the other row is void");
    }

    /// T6.4, AC-80: a row whose other computers could not be checked becomes a card; nothing is booked.
    #[test]
    fn a_chooser_row_without_a_check_becomes_a_card() {
        let db = database("chooser-offline");
        patient(&db, "0012345679", "سارا", "نمونه");
        patient(&db, "1234567891", "سارا", "مثال");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(chooser_turn(i64::MAX));
        let mut conversation = Conversation::new(&env).unwrap();
        let rows = chooser_rows(&mut conversation, &env, &server);
        let offline = Freshness::NotChecked { last_synced_at: 5 };
        assert_eq!(conversation.decide(&env, &rows[0].0, true, Some(offline)).unwrap(), Step::Hold);
        assert_eq!(appointments(&db), 0);
        let card = conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Card { card: Card::Confirm { reasons, last_synced_at, .. }, .. } => Some((reasons, last_synced_at)),
            _ => None,
        });
        assert_eq!(card, Some((vec!["notChecked"], Some(5))));
    }

    /// DEV-015: no confirmed write once the turn may have expired on the server.
    #[test]
    fn no_write_after_the_turn_may_have_expired() {
        let db = database("turn-expiry");
        patient(&db, "0012345679", "سارا", "نمونه");
        patient(&db, "1234567891", "سارا", "مثال");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(chooser_turn(now() + EXPIRY_MARGIN_MS - 1));
        let mut conversation = Conversation::new(&env).unwrap();
        let rows = chooser_rows(&mut conversation, &env, &server);
        let step = conversation.decide(&env, &rows[0].0, true, Some(Freshness::Fresh)).unwrap();
        drive(&mut conversation, &env, &server, step);
        assert_eq!(appointments(&db), 0);
        let chooser = submitted(&server).into_iter().find(|r| r.call_id == "c2").unwrap();
        assert_eq!((chooser.status(), chooser.error_code.as_str()), (ResultStatus::Cancelled, "expired"));
    }

    /// N-3: a chooser row's token sent without confirming cancels the choice; it is never a pick.
    #[test]
    fn a_chooser_token_without_confirming_is_no_pick() {
        let db = database("chooser-dismiss");
        patient(&db, "0012345679", "سارا", "نمونه");
        patient(&db, "1234567891", "سارا", "مثال");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let choose = call("c2", "choose_patient", json!({ "candidates": ["{{h0}}", "{{h1}}"] }));
        let script = vec![ScriptedTurn {
            replies: vec![calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا" }))]), calls(2, vec![choose]), says("باشد")],
        }];
        let server = ScriptedServer::new(script);
        let mut conversation = Conversation::new(&env).unwrap();
        let rows = chooser_rows(&mut conversation, &env, &server);
        assert!(rows.iter().all(|(_, (preview, _))| !preview), "no booking asked for");
        let step = conversation.decide(&env, &rows[0].0, false, None).unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        let chooser = submitted(&server).into_iter().find(|r| r.call_id == "c2").unwrap();
        assert_eq!((chooser.status(), chooser.result_json.as_str()), (ResultStatus::Cancelled, ""));
    }

    /// N-1: the time a card waits for the click does not count toward the 120 s turn limit.
    #[test]
    fn a_waiting_card_does_not_use_up_the_turn_limit() {
        let db = database("card-wait");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let start = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&start).unwrap();
        let step = conversation.send(&start, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &start, &server, step);
        let token = confirm_token(&mut conversation);
        let later = env(&db, &user, now() + TURN_TIMEOUT_MS + 60_000);
        let step = conversation.decide(&later, &token, true, Some(Freshness::Fresh)).unwrap();
        assert_eq!(drive(&mut conversation, &later, &server, step), Step::Finished);
        assert_eq!(appointments(&db), 1);
        let events = conversation.drain_events();
        assert!(events.iter().any(|e| matches!(e, Event::Text { text } if text == "انجام شد")), "the answer is kept");
        assert!(!events.iter().any(|e| matches!(e, Event::Notice { key, .. } if key == "assistant.reasons.ai_turn_limit")));
    }

    /// SEC-F-025: every tool's app permission brings `patients.view` with it, even in a stored
    /// role that lists only the tool's keys, so no card shows a patient beyond the role. The form for a
    /// new colleague shows no patient.
    #[test]
    fn every_tool_needs_patients_view() {
        let db = database("tool-roles");
        let user = colleague_with(&db, Vec::new());
        for spec in tools::TOOLS.iter().filter(|spec| spec.tool != Tool::OpenMemberForm) {
            let stored = json!([spec.app_permission, roles::AI_USE, spec.ai_permission]).to_string();
            db.execute("UPDATE roles SET permissions = ?1 WHERE id = (SELECT role FROM users WHERE id = ?2)", params![stored, FRONT]).unwrap();
            let held = tools::fresh_permissions(&db, &user).unwrap();
            assert!(held.iter().any(|key| key == roles::PATIENTS_VIEW), "{}", spec.name);
        }
    }

    /// FR-23, N-2: the patient card shows the critical and warning alerts, not the others.
    #[test]
    fn the_patient_card_shows_the_serious_alerts() {
        let db = database("alerts");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        let boss = crate::auth::SessionInfo {
            user_id: hex::encode(BOSS),
            username: String::new(),
            full_name: String::new(),
            role: localdb::ROLE_MANAGER.into(),
            permissions: roles::all(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        };
        for (severity, title) in [("info", "Glasses"), ("critical", "Penicillin"), ("warning", "Aspirin")] {
            let alert = medical_alerts::AlertInput {
                patient_id: hex::encode(sara),
                category: "allergy".into(),
                severity: severity.into(),
                title: title.into(),
                details: String::new(),
            };
            medical_alerts::save(&db, &boss, None, &alert, 1).unwrap();
        }
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let details = call("c2", "get_patient_details", json!({ "patient": "{{h0}}" }));
        let script = vec![ScriptedTurn {
            replies: vec![calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" }))]), calls(2, vec![details]), says("این است")],
        }];
        let server = ScriptedServer::new(script);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "پرونده‌ی سارا نمونه", true, "manager", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let alerts = conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Card { card: Card::Patient { alerts, .. }, .. } => Some(alerts),
            _ => None,
        });
        let titles: Vec<String> = alerts.expect("a patient card").into_iter().map(|alert| alert.title).collect();
        assert_eq!(titles, ["Penicillin", "Aspirin"]);
        assert!(!serde_json::to_string(&submitted(&server)).unwrap().contains("Penicillin"), "never sent");
    }

    /// N-6: only a zone name the server's pattern takes is sent.
    #[test]
    fn only_a_plain_zone_name_is_sent() {
        assert_eq!(zone_name("Asia/Tehran"), "Asia/Tehran");
        assert_eq!(zone_name("Etc/GMT+3"), "Etc/GMT+3");
        assert_eq!(zone_name("Asia/Tehran\n<x>"), "");
        assert_eq!(zone_name(&"A".repeat(MAX_ZONE_CHARS + 1)), "");
    }

    /// The role of FRONT, stored as `permissions` (requirements are added when it is read).
    fn store_role(db: &Connection, permissions: &[String]) {
        let stored = json!(permissions).to_string();
        db.execute("UPDATE roles SET permissions = ?1 WHERE id = (SELECT role FROM users WHERE id = ?2)", params![stored, FRONT]).unwrap();
    }

    /// Tomorrow 10:00 Tehran, the time `book_tomorrow` asks for.
    fn tomorrow_at_ten() -> i64 {
        now() + 26 * 60 * 60_000
    }

    /// An appointment saved as another computer's, pulled in by a sync.
    fn booked_elsewhere(db: &Connection, patient: [u8; 16], at: i64) {
        let input = appointments::AppointmentInput { patient_id: hex::encode(patient), doctor_id: None, scheduled_at: at };
        appointments::save(db, None, &input, &hex::encode(BOSS), now()).unwrap();
    }

    fn card_reasons(conversation: &mut Conversation) -> Option<(Vec<&'static str>, bool)> {
        conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Card { card: Card::Confirm { reasons, clash, .. }, .. } => Some((reasons, clash.is_some())),
            _ => None,
        })
    }

    /// TC-17, FR-41: a tool the role did not have when the turn started is refused, even
    /// once the key is granted during the turn.
    #[test]
    fn a_tool_not_offered_at_the_start_is_refused() {
        let db = database("not-offered");
        let user = colleague_with(&db, roles::all().into_iter().filter(|p| p != roles::AI_APPOINTMENTS_EDIT).collect());
        let env = env(&db, &user, now());
        let update = call("c1", "update_appointment", json!({ "appointment": "a_x7q2mk9a4b", "time": "11:00" }));
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![calls(1, vec![update]), says("نشد")] }]);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "نوبت را ساعت ۱۱ کن", true, "front", "fa", "").unwrap();
        let Step::Send(Request::StartTurn(start)) = &step else { panic!("a new turn") };
        assert!(!start.allowed_tools.iter().any(|t| t == "update_appointment"));
        store_role(&db, &roles::all());
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        let result = submitted(&server).into_iter().find(|r| r.call_id == "c1").unwrap();
        assert_eq!((result.status(), result.error_code.as_str()), (ResultStatus::Failed, "not_offered"));
    }

    /// AC-2: a tool the role lacks is not run, and a card names the missing permission.
    #[test]
    fn a_tool_the_role_lacks_shows_a_card_naming_the_permission() {
        let db = database("lacks-permission");
        // Bookings and payments need finding a patient (roles.rs), so this role has none of them.
        let without =
            [roles::AI_PATIENTS_SEARCH, roles::AI_APPOINTMENTS_CREATE, roles::AI_APPOINTMENTS_AUTO_CREATE, roles::AI_PAYMENTS_RECORD];
        let user = colleague_with(&db, roles::all().into_iter().filter(|p| !without.contains(&p.as_str())).collect());
        let env = env(&db, &user, now());
        let search = call("c1", "search_patients", json!({ "name": "سارا نمونه" }));
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![calls(1, vec![search]), says("نشد")] }]);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه", true, "front", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        let denied = Event::Card { call_id: "c1".into(), card: Card::Denied { permission: roles::AI_PATIENTS_SEARCH.into() } };
        assert!(conversation.drain_events().contains(&denied));
    }

    /// TC-49, FR-28: an undo is refused after 5 minutes, after the appointment changed, and is
    /// out of reach for another colleague; nothing is cancelled.
    #[test]
    fn an_undo_is_refused_late_changed_or_for_another_colleague() {
        let undo_token = |conversation: &mut Conversation| {
            conversation.drain_events().into_iter().find_map(|e| match e {
                Event::Card { card: Card::Done { undo_token: Some(token), .. }, .. } => Some(token),
                _ => None,
            })
        };
        let db = database("undo-refused");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let start = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&start).unwrap();
        let step = conversation.send(&start, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        drive(&mut conversation, &start, &server, step);
        let token = undo_token(&mut conversation).expect("an undo");
        let late = env(&db, &user, now() + CONFIRMATION_TTL_MS + 1);
        assert_eq!(conversation.undo(&late, &token).unwrap_err().key, "assistant.errors.cardExpired");
        assert_eq!(appointments(&db), 1, "late: kept");

        let db = database("undo-changed");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        let start = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&start).unwrap();
        let step = conversation.send(&start, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        drive(&mut conversation, &start, &server, step);
        let token = undo_token(&mut conversation).expect("an undo");
        let id: String = db.query_row("SELECT hex(id) FROM appointments", [], |row| row.get(0)).unwrap();
        let moved = appointments::AppointmentInput { patient_id: hex::encode(sara), doctor_id: None, scheduled_at: tomorrow_at_ten() + 60 * 60_000 };
        appointments::save(&db, Some(&id.to_lowercase()), &moved, &user, now()).unwrap();
        assert_ne!(conversation.undo(&start, &token).unwrap(), Card::Cancelled { action: Action::Undo });
        assert_eq!(appointments(&db), 1, "changed: kept");

        let mut live = Live::default();
        let stored = conversation.stored_id;
        live.of(&user, 1).insert(stored, conversation);
        assert!(live.of(&hex::encode(FRONT), 1).get_mut(&stored).is_none(), "another colleague never reaches it");
    }

    /// TC-56, AC-17: a row the pre-booking sync brings in gives the clash card; one that arrives
    /// between the card and the click saves nothing and shows the new clash.
    #[test]
    fn rows_from_another_computer_are_clashes() {
        let db = database("synced-before");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        booked_elsewhere(&db, sara, tomorrow_at_ten());
        let user = hex::encode(BOSS);
        let env1 = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env1).unwrap();
        let step = conversation.send(&env1, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env1, &server, step), Step::Hold, "no automatic booking");
        assert_eq!(card_reasons(&mut conversation).map(|(_, clash)| clash), Some(true));
        assert_eq!(appointments(&db), 1);

        let db = database("synced-between");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env2 = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env2).unwrap();
        let step = conversation.send(&env2, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &env2, &server, step);
        let token = confirm_token(&mut conversation);
        booked_elsewhere(&db, sara, tomorrow_at_ten());
        assert_eq!(conversation.decide(&env2, &token, true, Some(Freshness::Fresh)).unwrap(), Step::Hold);
        assert_eq!(card_reasons(&mut conversation).map(|(_, clash)| clash), Some(true), "the new clash");
        assert_eq!(appointments(&db), 1, "nothing saved");
    }

    /// FR-27, AC-40: an appointment marked done between the card and the click is neither cancelled nor moved.
    #[test]
    fn a_done_appointment_is_not_changed() {
        let db = database("done");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        booked_elsewhere(&db, sara, tomorrow_at_ten());
        let id: [u8; 16] = db.query_row("SELECT id FROM appointments", [], |row| row.get(0)).unwrap();
        let shown = booking::find(&db, &id).unwrap().unwrap();
        assert!(!booking::is_done(&db, &id).unwrap());
        assert!(appointments::mark_done(&db, &id, &sara, tomorrow_at_ten()).unwrap());
        assert!(booking::is_done(&db, &id).unwrap());

        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let current = booking::find(&db, &id).unwrap().unwrap();
        let actions = [
            // The card from before it was done, and one that shows the row as it is now.
            (PendingAction::Cancel { appointment: shown }, Tool::CancelAppointment),
            (PendingAction::Cancel { appointment: current }, Tool::CancelAppointment),
            (PendingAction::Move { appointment: current, doctor: None, at: tomorrow_at_ten() + 60 * 60_000, checks: Default::default() }, Tool::UpdateAppointment),
        ];
        for (action, tool) in actions {
            let spec = tools::spec_of(tool);
            let decided = run::confirm(&env, &mut Handles::default(), [7; 16], "c1", spec, &action, Some(Freshness::Fresh)).unwrap();
            let Decided::Ended { result, .. } = decided else { panic!("refused: {decided:?}") };
            assert_eq!((result.status(), result.error_code.as_str()), (ResultStatus::Failed, "appointment_done"));
        }
        assert_eq!(booking::find(&db, &id).unwrap(), Some(current), "nothing written");
    }

    /// TC-61, AC-97: the permission is checked before the sync; a refused one makes no sync,
    /// on a card click and on an automatic booking.
    #[test]
    fn a_refused_permission_makes_no_sync() {
        let db = database("order-card");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env1 = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env1).unwrap();
        let step = conversation.send(&env1, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &env1, &server, step);
        let token = confirm_token(&mut conversation);
        store_role(&db, &[]);
        let step = conversation.decide(&env1, &token, true, None).unwrap();
        assert!(!matches!(step, Step::NeedsSync(_)));
        drive(&mut conversation, &env1, &server, step);
        assert_eq!(submitted(&server).pop().unwrap().status(), ResultStatus::Denied);

        let db = database("order-auto");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = colleague_with(&db, roles::all());
        let env2 = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env2).unwrap();
        let Step::Send(start) = conversation.send(&env2, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap() else {
            panic!("a new turn")
        };
        let Step::Send(searched) = conversation.on_reply(&env2, &start, ask(&server, &start)).unwrap() else {
            panic!("the search's results")
        };
        store_role(&db, &[]);
        let step = conversation.on_reply(&env2, &searched, ask(&server, &searched)).unwrap();
        assert!(matches!(step, Step::Send(Request::SubmitToolResults(_))), "no sync: {step:?}");
        drive(&mut conversation, &env2, &server, step);
        assert_eq!(appointments(&db), 0);
        assert_eq!(submitted(&server).into_iter().find(|r| r.call_id == "c2").unwrap().status(), ResultStatus::Denied);
    }

    /// TC-115, FR-13: after a turn the history tables hold no handle, token, raw payload or
    /// patient detail beyond the colleague's own words and the assistant's text.
    #[test]
    fn history_tables_hold_no_handles_tokens_or_payloads() {
        let db = database("history-scan");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let token = confirm_token(&mut conversation);
        let step = conversation.decide(&env, &token, true, Some(Freshness::Fresh)).unwrap();
        drive(&mut conversation, &env, &server, step);
        assert_eq!(appointments(&db), 1);

        let sent = serde_json::to_string(&submitted(&server)).unwrap();
        let handles: Vec<&str> = sent.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|w| tools::looks_like_handle(w)).collect();
        assert!(!handles.is_empty());
        let mut forbidden: Vec<String> = handles.iter().map(|h| h.to_string()).collect();
        forbidden.extend([token, "0012345679".into(), "09120001234".into()]);
        for table in ["ai_conversations", "ai_messages", "ai_actions"] {
            let mut statement = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns = statement.column_count();
            let mut rows = statement.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for column in 0..columns {
                    let text = match row.get_ref(column).unwrap() {
                        rusqlite::types::ValueRef::Text(bytes) => {
                            let text = String::from_utf8_lossy(bytes).into_owned();
                            assert!(!text.contains('{'), "{table}: a raw payload");
                            text
                        }
                        // Ids: random bytes, read as text only to look for the strings above.
                        rusqlite::types::ValueRef::Blob(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                        _ => continue,
                    };
                    for secret in &forbidden {
                        assert!(!text.contains(secret.as_str()), "{table}: {secret}");
                    }
                }
            }
        }
    }

    /// AC-21, O-2: a second write in the same request is denied with its own message; the
    /// first stays and the turn goes on.
    #[test]
    fn a_second_write_in_one_message_is_denied() {
        let db = database("second-write");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let later = call("c3", "create_appointment", json!({ "patient": "{{h0}}", "date": { "relativeDays": 1 }, "time": "11:00" }));
        let server = ScriptedServer::new(vec![ScriptedTurn {
            replies: vec![
                calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" }))]),
                calls(2, vec![book_tomorrow(), later]),
                says("یکی ثبت شد"),
            ],
        }]);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ و ۱۱", true, "manager", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        assert_eq!(appointments(&db), 1);
        let second = submitted(&server).into_iter().find(|r| r.call_id == "c3").unwrap();
        assert_eq!((second.status(), second.error_code.as_str()), (ResultStatus::Denied, ONE_CHANGE));
        let events = conversation.drain_events();
        assert!(events.iter().any(|e| matches!(e, Event::Card { card: Card::Failed { key }, .. } if key == "assistant.errors.oneChangePerMessage")));
        assert!(events.iter().any(|e| matches!(e, Event::Text { text } if text == "یکی ثبت شد")), "the turn goes on");
    }

    /// FR-36, G-1: a public holiday the app already knows needs a card; unknown holidays claim nothing.
    #[test]
    fn a_known_holiday_needs_a_card() {
        let db = database("holiday");
        patient(&db, "0012345679", "سارا", "نمونه");
        // 1405/10/08, a Tuesday, ten days after the test's Saturday.
        crate::calendar_events::remember(1405, 10, &[crate::calendar_events::CalendarDay { day: 8, holiday: true, events: Vec::new() }]);
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let holiday = call("c2", "create_appointment", json!({ "patient": "{{h0}}", "date": { "relativeDays": 10 }, "time": "10:00" }));
        let server = ScriptedServer::new(vec![ScriptedTurn {
            replies: vec![calls(1, vec![call("c1", "search_patients", json!({ "name": "سارا نمونه" }))]), calls(2, vec![holiday]), says("x")],
        }]);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه ۸ دی ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold);
        assert_eq!(card_reasons(&mut conversation).map(|(reasons, _)| reasons.contains(&"closedDay")), Some(true));
        assert_eq!(appointments(&db), 0);
    }

    /// AC-1, AC-2: a role without the assistant permissions cannot start a turn; nothing is sent.
    #[test]
    fn a_role_without_ai_permissions_cannot_send() {
        let db = database("staff");
        localdb::record_login(&db, &FRONT, "front", "", localdb::ROLE_STAFF, 1).unwrap();
        let user = hex::encode(FRONT);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let refused = conversation.send(&env, "سلام", true, "staff", "fa", "").unwrap_err();
        assert_eq!(refused.key, "assistant.errors.notAllowed");
        assert!(!conversation.turn.is_some());
        assert!(history::open(&db, &hex::encode(conversation.stored_id), &user).unwrap().is_empty(), "nothing stored");
    }

    /// AC-68, AC-69: another colleague or another data epoch never sees these conversations.
    #[test]
    fn live_conversations_belong_to_one_colleague() {
        let db = database("live");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut live = Live::default();
        let conversation = Conversation::new(&env).unwrap();
        live.of(&user, 1).insert(conversation.stored_id, conversation);
        assert_eq!(live.of(&user, 1).len(), 1);
        assert!(live.of(&hex::encode(FRONT), 1).is_empty(), "another colleague");
        assert!(live.of(&user, 1).is_empty(), "dropped, not kept aside");
        live.of(&user, 1).insert([5; 16], Conversation::new(&env).unwrap());
        assert!(live.of(&user, 2).is_empty(), "a restored database");
    }

    // --- The real connection, against a stand-in server on loopback ---

    fn turn_state(request: &Request, status: proto::AssistantTurnStatus) -> proto::AssistantTurn {
        proto::AssistantTurn {
            turn_id: request.turn_id().to_vec(),
            status: status.into(),
            step: request.step() + 1,
            expires_at: Some(prost_types::Timestamp { seconds: now() / 1000 + 1800, nanos: 0 }),
            ..Default::default()
        }
    }

    fn asks_for(request: &Request, call: ToolCall) -> Answer {
        Answer::Turn(proto::AssistantTurn {
            tool_calls: vec![call],
            ..turn_state(request, proto::AssistantTurnStatus::ToolCallsRequired)
        })
    }

    fn started(conversation: &mut Conversation, env: &Env, text: &str) -> Request {
        match conversation.send(env, text, true, "manager", "fa", "Asia/Tehran").unwrap() {
            Step::Send(request) => request,
            other => panic!("a new turn: {other:?}"),
        }
    }

    /// The next request after `server` answered `request`.
    fn next_request(conversation: &mut Conversation, env: &Env, server: &dyn AssistantServer, request: &Request) -> Request {
        let mut step = conversation.on_reply(env, request, ask(server, request)).unwrap();
        if let Step::NeedsSync(turn) = step {
            step = conversation.resume(env, turn, Freshness::Fresh).unwrap();
        }
        match step {
            Step::Send(request) => request,
            other => panic!("another request: {other:?}"),
        }
    }

    /// A whole booking over the connection. FR-42, FR-43: what is sent holds only what the
    /// colleague typed, handles, counts, times and statuses: nothing of the patient or the users.
    #[test]
    fn a_booking_over_the_connection_sends_no_patient_data() {
        let db = database("wire");
        let sara = patient(&db, "0012345679", "سارا", "نمونه");
        let number: i64 = db.query_row("SELECT file_number FROM patients WHERE id = ?1", [sara], |row| row.get(0)).unwrap();
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let fake = Loopback::new(Vec::new());
        let server = fake.server();
        let mut conversation = Conversation::new(&env).unwrap();

        let start = started(&mut conversation, &env, "برای این پرونده فردا ساعت ۱۰ صبح نوبت بزن");
        fake.push(asks_for(&start, call("c1", "search_patients", json!({ "fileNumber": number }))));
        let searched = next_request(&mut conversation, &env, &server, &start);
        let Request::SubmitToolResults(results) = &searched else { panic!("results") };
        let found: serde_json::Value = serde_json::from_str(&results.results[0].result_json).unwrap();
        let handle = found["candidates"][0]["handle"].as_str().unwrap().to_owned();

        let book = json!({ "patient": handle, "date": { "relativeDays": 1 }, "time": "10:00" });
        fake.push(asks_for(&searched, call("c2", "create_appointment", book)));
        let booked = next_request(&mut conversation, &env, &server, &searched);
        assert_eq!(appointments(&db), 1);
        fake.push(Answer::Turn(proto::AssistantTurn {
            assistant_message: format!("نوبت {handle} ثبت شد"),
            ..turn_state(&booked, proto::AssistantTurnStatus::Completed)
        }));
        assert_eq!(conversation.on_reply(&env, &booked, ask(&server, &booked)).unwrap(), Step::Finished);
        let said = conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Text { text } => Some(text),
            _ => None,
        });
        assert!(said.unwrap().contains("سارا"), "the name is put in here, on this computer");

        // The next turn's context keeps the server's own text, with the handle.
        let next = started(&mut conversation, &env, "ممنون");
        fake.push(Answer::Turn(turn_state(&next, proto::AssistantTurnStatus::Completed)));
        assert_eq!(conversation.on_reply(&env, &next, ask(&server, &next)).unwrap(), Step::Finished);

        let received = fake.received();
        assert_eq!(received.iter().map(|r| r.method.as_str()).collect::<Vec<_>>(), ["StartTurn", "SubmitToolResults", "SubmitToolResults", "StartTurn"]);
        assert!(received.iter().all(|r| r.authorization == "Bearer token"));
        let private = ["سارا", "نمونه", "0012345679", "09120001234", "1234", "boss", &hex::encode(sara), &user, &hex::encode(DOCTOR)];
        for request in &received {
            let holds = |bytes: &[u8]| request.body.windows(bytes.len()).any(|window| window == bytes);
            for text in private {
                assert!(!holds(text.as_bytes()), "{text} in {}", request.method);
            }
            for id in [sara, BOSS, DOCTOR] {
                assert!(!holds(&id), "a raw id in {}", request.method);
            }
        }
        let last = <proto::StartTurnRequest as prost::Message>::decode(received[3].body.as_slice()).unwrap();
        assert!(last.context.iter().any(|message| message.text.contains(&handle)));
        assert!(last.attachments.is_empty());
    }

    /// AC-62, AC-64: the reply is lost on the way. The retry sends the same bytes, the server answers
    /// from its store, and the booking is not made again.
    #[test]
    fn a_lost_reply_is_fetched_again_with_the_same_turn() {
        let db = database("lost");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let fake = Loopback::new(Vec::new());
        let server = fake.server();
        let mut conversation = Conversation::new(&env).unwrap();
        let start = started(&mut conversation, &env, "سلام");
        fake.push(Answer::LoseReply(proto::AssistantTurn {
            assistant_message: "سلام، بفرمایید".into(),
            ..turn_state(&start, proto::AssistantTurnStatus::Completed)
        }));
        assert_eq!(conversation.on_reply(&env, &start, ask(&server, &start)).unwrap(), Step::Hold);
        let again = conversation.retry(env.now).unwrap();
        assert_eq!(conversation.on_reply(&env, &again, ask(&server, &again)).unwrap(), Step::Finished);
        assert!(conversation.drain_events().contains(&Event::Text { text: "سلام، بفرمایید".into() }));
        let received = fake.received();
        assert_eq!((received.len(), &received[0].body), (2, &received[1].body));

        // Other content under the same id is refused by the server, and ends the turn here.
        let Request::StartTurn(mut other) = start else { panic!("a start") };
        other.text = "چیز دیگر".into();
        assert_eq!(ask(&server, &Request::StartTurn(other)), Err(ServerError::Refused("ai_turn_id_conflict".into())));
    }

    /// Every `ai_` code of the contract (1.3) a desktop can get; `ai_value_out_of_range` is the panel's.
    const CONTRACT_REASONS: &[(&str, &str)] = &[
        ("failed_precondition", "ai_disabled"),
        ("failed_precondition", "ai_clinic_not_enabled"),
        ("failed_precondition", "ai_voice_not_enabled"),
        ("failed_precondition", "ai_conversation_mismatch"),
        ("failed_precondition", "ai_conversation_expired"),
        ("failed_precondition", "ai_no_subscription"),
        ("failed_precondition", "ai_clinic_not_covered"),
        ("failed_precondition", "ai_payment_overdue"),
        ("resource_exhausted", "ai_rate_limited"),
        ("resource_exhausted", "ai_budget_reached"),
        ("resource_exhausted", "ai_balance_empty"),
        ("resource_exhausted", "ai_daily_cap_reached"),
        ("invalid_argument", "ai_unsupported_media_type"),
        ("invalid_argument", "ai_attachment_too_large"),
        ("invalid_argument", "ai_too_many_attachments"),
        ("invalid_argument", "ai_context_too_large"),
        ("invalid_argument", "ai_unknown_tool"),
        ("failed_precondition", "ai_tool_catalog_outdated"),
        ("already_exists", "ai_turn_id_conflict"),
        ("not_found", "ai_turn_not_found"),
        ("failed_precondition", "ai_turn_expired"),
        ("failed_precondition", "ai_step_mismatch"),
        ("invalid_argument", "ai_tool_results_mismatch"),
        ("invalid_argument", "ai_invalid_tool_result"),
        ("failed_precondition", "ai_disclosure_outdated"),
        // Only as a failed turn's reason; the code is what an older or newer server might use.
        ("unavailable", "ai_no_model"),
        ("unavailable", "ai_audio_format_unsupported"),
        ("unavailable", "ai_unavailable"),
        ("unavailable", "ai_turn_limit"),
        ("unavailable", "ai_invalid_model_output"),
        ("unavailable", "ai_content_rejected"),
    ];

    /// FR-47, AC-63: every code shows its own text, as a refusal and as a failed turn, and runs nothing.
    #[test]
    fn every_reason_of_the_contract_has_its_text() {
        let texts: serde_json::Value = serde_json::from_str(include_str!("../../src/locales/fa.json")).unwrap();
        let db = database("reasons");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        assert_eq!(KNOWN_REASONS.len(), CONTRACT_REASONS.len());
        for (code, reason) in CONTRACT_REASONS {
            assert!(texts["assistant"]["reasons"][reason].is_string(), "{reason} has no text");
            let key = format!("assistant.reasons.{reason}");
            for failed in [false, true] {
                let mut conversation = Conversation::new(&env).unwrap();
                let start = started(&mut conversation, &env, "سلام");
                let answer = if failed {
                    let turn = turn_state(&start, proto::AssistantTurnStatus::Failed);
                    Answer::Turn(proto::AssistantTurn { failure_reason: (*reason).into(), step: 0, ..turn })
                } else {
                    Answer::Error(code, (*reason).into())
                };
                let fake = Loopback::new(vec![answer]);
                let step = conversation.on_reply(&env, &start, ask(&fake.server(), &start)).unwrap();
                let waits = *reason == RATE_LIMITED && !failed;
                assert_eq!(step, if waits { Step::Hold } else { Step::Finished }, "{reason}, failed: {failed}");
                let events = conversation.drain_events();
                assert!(events.contains(&Event::Notice { key: key.clone(), retry: waits }), "{reason}: {events:?}");
                let over = [CONVERSATION_EXPIRED, CONVERSATION_MISMATCH].contains(reason);
                assert_eq!(events.contains(&Event::Ended), over, "{reason}");
            }
        }
    }

    /// The server no longer accepts the session: the app logs in again and the same turn can go on.
    #[test]
    fn a_rejected_session_keeps_the_turn_for_a_retry() {
        let db = database("rejected");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let start = started(&mut conversation, &env, "سلام");
        let fake = Loopback::new(vec![Answer::Error("unauthenticated", api::UNAUTHENTICATED.into())]);
        assert_eq!(conversation.on_reply(&env, &start, ask(&fake.server(), &start)).unwrap(), Step::Hold);
        assert_eq!(conversation.retry(env.now), Some(start));
        assert_eq!(reason_key(api::UPDATE_REQUIRED), update::REQUIRED_ERROR);
    }

    /// Results the server refuses leave the turn open there: it is cancelled. The booking stays, and
    /// the notice says so. A turn already gone there needs no cancel.
    #[test]
    fn refused_results_end_the_turn_on_the_server_too() {
        for (reason, cancels) in [("ai_invalid_tool_result", true), ("ai_step_mismatch", true), (TURN_EXPIRED, false), (TURN_NOT_FOUND, false)] {
            let db = database(&format!("refused-{reason}"));
            patient(&db, "0012345679", "سارا", "نمونه");
            let user = hex::encode(BOSS);
            let env = env(&db, &user, now());
            let mut script = search_then_book();
            script[0].replies[2] = ScriptedReply::Refuse(reason.into());
            let server = ScriptedServer::new(script);
            let mut conversation = Conversation::new(&env).unwrap();
            let start = started(&mut conversation, &env, "سارا نمونه فردا ساعت ۱۰ صبح");
            let turn = conversation.open_turn().unwrap();
            let end = drive(&mut conversation, &env, &server, Step::Send(start));
            assert_eq!(end, if cancels { Step::Abort(turn) } else { Step::Finished }, "{reason}");
            assert_eq!(appointments(&db), 1);
            assert!(notices(&mut conversation).contains(&"assistant.reasons.replyLostAfterChange".to_owned()));
        }
    }

    /// An answer to the start that breaks the contract: the turn runs on the server, so it is cancelled there.
    #[test]
    fn an_invalid_answer_to_the_start_ends_the_turn_on_the_server_too() {
        let db = database("invalid-start");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let start = started(&mut conversation, &env, "سلام");
        let turn = conversation.open_turn().unwrap();
        let refused = Err(ServerError::Refused(INVALID_REPLY.into()));
        assert_eq!(conversation.on_reply(&env, &start, refused).unwrap(), Step::Abort(turn));
        assert!(conversation.open_turn().is_none());
    }

    /// SEC-F-027: the log carries the server's time, whatever this computer's clock says.
    #[test]
    fn the_log_uses_the_servers_time() {
        const OFFSET: i64 = 90 * 60_000;
        let db = database("log-time");
        patient(&db, "0012345679", "سارا", "نمونه");
        let (boss, desk) = (hex::encode(BOSS), front_desk(&db));
        for (user, confirm) in [(&boss, None), (&desk, Some(false)), (&desk, Some(true))] {
            let env = Env { server_offset: OFFSET, ..env(&db, user, now()) };
            let server = ScriptedServer::new(search_then_book());
            let mut conversation = Conversation::new(&env).unwrap();
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
            drive(&mut conversation, &env, &server, step);
            if let Some(confirm) = confirm {
                let token = confirm_token(&mut conversation);
                conversation.decide(&env, &token, confirm, Some(Freshness::Fresh)).unwrap();
            }
        }
        let logged = history::list_actions(&db, 0, false, false).unwrap();
        assert_eq!(logged.len(), 3);
        assert!(logged.iter().all(|row| row.recorded_at == now() + OFFSET));
    }

    /// SEC-F-023, FR-51: the reply of a stopped turn arrives while a newer turn runs. It runs none of
    /// its calls, sends nothing, and leaves the newer turn as it was.
    #[test]
    fn a_stopped_turns_reply_does_nothing_to_the_next_turn() {
        let db = database("late");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let first = started(&mut conversation, &env, "سارا نمونه فردا ساعت ۱۰ صبح");
        let late = ask(&server, &first);
        let stopped = conversation.stop().unwrap();
        assert_eq!(first.turn_id(), stopped);
        assert_eq!(conversation.on_reply(&env, &first, late.clone()).unwrap(), Step::Finished, "after the stop");

        let second = started(&mut conversation, &env, "سلام");
        let turn = conversation.open_turn();
        conversation.drain_events();
        assert_eq!(conversation.on_reply(&env, &first, late).unwrap(), Step::Finished, "in the next turn");
        assert_eq!(conversation.resume(&env, stopped, Freshness::Fresh).unwrap(), Step::Finished, "after its sync");
        assert!(conversation.drain_events().is_empty());
        assert_eq!(conversation.open_turn(), turn);
        assert_eq!(conversation.turn.as_ref().unwrap().calls, 0);
        assert!(conversation.time_left(&first, env.now).is_none(), "nothing more is sent for it");
        assert!(conversation.time_left(&second, env.now).is_some());
        assert_eq!(appointments(&db), 0);
    }

    /// SEC-F-023: a reply that names another turn or step runs nothing and ends the turn; a second
    /// answer to a request already answered is ignored.
    #[test]
    fn a_reply_must_name_its_turn_and_step() {
        let db = database("binding");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let doctors = |request: &Request| TurnReply {
            turn_id: request.turn_id().to_vec(),
            status: TurnStatus::ToolCallsRequired,
            step: request.step() + 1,
            assistant_message: String::new(),
            tool_calls: vec![call("c1", "list_doctors", json!({}))],
            failure_reason: String::new(),
            transcript: String::new(),
            expires_at: i64::MAX,
        };
        type Change = fn(&mut TurnReply);
        let changes: [Change; 4] = [
            |reply| reply.turn_id = vec![9; 16],
            |reply| reply.turn_id.clear(),
            |reply| reply.step = 2,
            |reply| (reply.status, reply.step) = (TurnStatus::Completed, 0),
        ];
        for change in changes {
            let mut conversation = Conversation::new(&env).unwrap();
            let start = started(&mut conversation, &env, "سلام");
            let turn = conversation.open_turn().unwrap();
            let mut reply = doctors(&start);
            change(&mut reply);
            conversation.drain_events();
            assert_eq!(conversation.on_reply(&env, &start, Ok(reply)).unwrap(), Step::Abort(turn));
            assert_eq!(conversation.drain_events(), vec![Event::Notice { key: REASON_UNKNOWN.into(), retry: false }]);
            assert!(conversation.open_turn().is_none());
        }

        let mut conversation = Conversation::new(&env).unwrap();
        let start = started(&mut conversation, &env, "سلام");
        assert!(matches!(conversation.on_reply(&env, &start, Ok(doctors(&start))).unwrap(), Step::Send(_)));
        assert_eq!(conversation.on_reply(&env, &start, Ok(doctors(&start))).unwrap(), Step::Finished, "answered already");
        assert_eq!(conversation.turn.as_ref().unwrap().calls, 1);
    }

    /// AC-62, AC-87: a request waits at most as long as its turn has left. Waiting for the colleague's
    /// retry does not use the turn up, but a turn past its limit ends.
    #[test]
    fn the_turn_limit_covers_the_wait_for_the_server() {
        let db = database("limit");
        let user = hex::encode(BOSS);
        let at = |seconds: i64| env(&db, &user, now() + seconds * 1000);
        let mut conversation = Conversation::new(&at(0)).unwrap();
        let start = started(&mut conversation, &at(0), "سلام");
        assert_eq!(conversation.time_left(&start, at(0).now), Some(REQUEST_TIMEOUT));
        assert_eq!(conversation.time_left(&start, at(100).now), Some(Duration::from_secs(20)));
        assert_eq!(conversation.on_reply(&at(115), &start, Err(ServerError::Unreachable)).unwrap(), Step::Hold);
        assert!(conversation.time_left(&start, at(115).now).is_none(), "nothing is sent before the retry");
        // Ten minutes later: still 5 seconds left, enough for a stored reply.
        assert_eq!(conversation.retry(at(715).now), Some(start.clone()));
        assert_eq!(conversation.time_left(&start, at(715).now), Some(Duration::from_secs(5)));
        let turn = conversation.open_turn().unwrap();
        assert_eq!(conversation.on_reply(&at(720), &start, Err(ServerError::Unreachable)).unwrap(), Step::Abort(turn));
        assert_eq!(notices(&mut conversation).pop().as_deref(), Some("assistant.reasons.ai_turn_limit"));
    }

    /// Something else written instead of a retry: the unanswered turn is given up, not in the way.
    #[test]
    fn a_new_message_replaces_an_unanswered_turn() {
        let db = database("replace");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let start = started(&mut conversation, &env, "سلام");
        assert_eq!(conversation.drop_unanswered(), None, "a running turn is not dropped");
        conversation.on_reply(&env, &start, Err(ServerError::Unreachable)).unwrap();
        assert_eq!(conversation.drop_unanswered().map(Vec::from).as_deref(), Some(start.turn_id()));
        let next = started(&mut conversation, &env, "دوباره سلام");
        assert_ne!(next.turn_id(), start.turn_id());
    }

    /// A card nobody answered does not block the conversation: what is written next takes its place.
    #[test]
    fn a_new_message_replaces_a_waiting_card() {
        let db = database("replace-card");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = front_desk(&db);
        let env = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold);
        let (turn, token) = (conversation.open_turn(), confirm_token(&mut conversation));

        assert_eq!(conversation.drop_waiting(&env).unwrap(), turn);
        let expired = Card::Failed { key: "assistant.errors.cardExpired".into() };
        assert!(matches!(&conversation.drain_events()[..], [Event::Card { card, .. }] if *card == expired));
        let last = history::open(&db, &hex::encode(conversation.stored_id), &user).unwrap().pop().unwrap();
        assert_eq!((last.tool.as_str(), last.outcome.as_str()), ("create_appointment", "expired"));
        started(&mut conversation, &env, "سلام");
        assert!(conversation.decide(&env, &token, true, Some(Freshness::Fresh)).is_err(), "the old button does nothing");
        assert_eq!(appointments(&db), 0);
        assert_eq!(conversation.drop_waiting(&env).unwrap(), None, "a running turn is not dropped");
    }

    /// A turn that broke off in this app ends; one that waits for the colleague stays.
    #[test]
    fn a_broken_turn_does_not_block_the_next_one() {
        let db = database("broken");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let start = started(&mut conversation, &env, "سلام");
        let id = conversation.open_turn().unwrap();
        assert_eq!(conversation.end_failed([0; 16]), None, "another turn");
        assert_eq!(conversation.end_failed(id), Some(id));
        let next = started(&mut conversation, &env, "دوباره سلام");
        assert_ne!(next.turn_id(), start.turn_id());
        conversation.on_reply(&env, &next, Err(ServerError::Unreachable)).unwrap();
        assert_eq!(conversation.end_failed(conversation.open_turn().unwrap()), None, "it can be retried");
    }

    /// Lock and logout give back the open turns, to cancel them on the server.
    #[test]
    fn dropping_everything_returns_the_open_turns() {
        let db = database("clear");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut live = Live::default();
        let mut busy = Conversation::new(&env).unwrap();
        started(&mut busy, &env, "سلام");
        let turn = busy.open_turn().unwrap();
        let idle = Conversation::new(&env).unwrap();
        for conversation in [busy, idle] {
            live.of(&user, 1).insert(conversation.stored_id, conversation);
        }
        assert_eq!(live.clear(), vec![turn]);
        assert!(live.of(&user, 1).is_empty());
    }

    fn recording(source: AudioSource) -> Clip {
        Clip::new(source, b"\x1a\x45\xdf\xa3 the sound".to_vec()).unwrap()
    }

    fn hears(words: &str) -> ScriptedReply {
        let ScriptedReply::Reply(reply) = says("") else { unreachable!() };
        ScriptedReply::Reply(TurnReply { transcript: words.into(), ..reply })
    }

    /// What a recording gets from a server that answers with `replies`: its words, or the error's key.
    fn heard_from(conversation: &mut Conversation, env: &Env, reply: ScriptedReply) -> Result<String, String> {
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![reply] }]);
        let request = conversation.transcribe(env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
        conversation.on_transcript(env, &request, ask(&server, &request)).map(|t| t.text).map_err(|e| e.key)
    }

    /// Voice, step one: the words only come back. Nothing is shown, stored or done, whatever was said,
    /// and the request holds nothing but the recording.
    #[test]
    fn a_recording_only_gives_back_its_words() {
        let db = database("voice");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        conversation.context.push(ContextMessage { role: ContextRole::User.into(), text: "پیام قبلی".into() });
        let request = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
        let Request::StartTurn(start) = &request else { panic!("a start") };
        assert_eq!((start.text.as_str(), start.context.len(), start.attachments.len()), ("", 0, 1));
        assert_eq!(start.attachments[0].mime_type, "audio/webm");

        let words = "سارا نمونه فردا ساعت ۱۰ صبح";
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![hears(&format!(" {words}\n"))] }]);
        let transcript = conversation.on_transcript(&env, &request, ask(&server, &request)).unwrap();
        assert_eq!(transcript.text, words);
        assert_eq!(conversation.drain_events(), vec![]);
        assert_eq!((appointments(&db), conversation.open_turn()), (0, None));
        assert!(history::open(&db, &hex::encode(conversation.stored_id), &user).unwrap().is_empty());
    }

    /// Voice, step two: words that were heard always wait on a card, whoever spoke them.
    #[test]
    fn heard_words_book_nothing_without_a_card() {
        for (name, source) in [("voice-own", AudioSource::Recorded), ("voice-file", AudioSource::File)] {
            let db = database(name);
            patient(&db, "0012345679", "سارا", "نمونه");
            let user = hex::encode(BOSS);
            let env = env(&db, &user, now());
            let mut conversation = Conversation::new(&env).unwrap();
            conversation.heard = Some(source);
            let step = conversation.send(&env, "سارا نمونه فردا ساعت ۱۰ صبح", true, "manager", "fa", "").unwrap();
            assert_eq!(conversation.heard, None, "for one message only");
            assert_eq!(drive(&mut conversation, &env, &ScriptedServer::new(search_then_book()), step), Step::Hold);
            assert_eq!(appointments(&db), 0);
            let messages = history::open(&db, &hex::encode(conversation.stored_id), &user).unwrap();
            assert_eq!(messages[0].voice_notes, 1);
        }
    }

    fn photos(count: usize) -> Vec<Photo> {
        (0..count).map(|_| Photo::new(photo::tests::jpeg()).unwrap()).collect()
    }

    /// AC-20, AC-46: a booking from a photo waits on its card whatever the role may do, and the photo goes
    /// with its own message only. The history counts it and knows nothing else about it.
    #[test]
    fn a_photo_books_nothing_without_a_card() {
        let db = database("photo");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        conversation.photos = photos(2);
        let step = conversation.send(&env, "اینو نوبت بده", true, "manager", "fa", "").unwrap();
        assert!(conversation.photos.is_empty(), "for one message only");
        assert!(conversation.turn.as_ref().unwrap().photo);
        let Step::Send(Request::StartTurn(start)) = &step else { panic!("a start") };
        assert_eq!(start.attachments.len(), 2);
        assert!(start.attachments.iter().all(|a| a.mime_type == "image/jpeg" && a.data == photo::tests::jpeg()));
        assert_eq!(drive(&mut conversation, &env, &ScriptedServer::new(search_then_book()), step), Step::Hold);
        assert_eq!(appointments(&db), 0);
        assert!(conversation.drain_events().contains(&Event::Sent { text: "اینو نوبت بده".into(), images: 2 }));
        let messages = history::open(&db, &hex::encode(conversation.stored_id), &user).unwrap();
        assert_eq!((messages[0].images, messages[0].voice_notes), (2, 0));

        conversation.stop();
        let Step::Send(Request::StartTurn(next)) = conversation.send(&env, "ممنون", true, "manager", "fa", "").unwrap() else { panic!("a start") };
        assert!(next.attachments.is_empty(), "never sent again");
    }

    #[test]
    fn a_photo_may_come_without_words() {
        let db = database("photo-alone");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        conversation.photos = photos(1);
        assert!(matches!(conversation.send(&env, " ", true, "manager", "fa", ""), Ok(Step::Send(_))));
        assert!(conversation.context.is_empty(), "the server takes no empty text as context");
        conversation.stop();

        conversation.photos = photos(photo::MAX_PHOTOS + 1);
        assert_eq!(conversation.send(&env, "x", true, "manager", "fa", "").unwrap_err().key, photo::TOO_MANY);
        assert_eq!(conversation.send(&env, "", true, "manager", "fa", "").unwrap_err().key, "assistant.errors.badText");
    }

    #[test]
    fn a_recording_without_words_says_why() {
        let db = database("voice-errors");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let failed = |reason: &str| {
            let ScriptedReply::Reply(reply) = reply(TurnStatus::Failed, 1, "", Vec::new()) else { unreachable!() };
            ScriptedReply::Reply(TurnReply { failure_reason: reason.into(), ..reply })
        };
        for (reply, key) in [
            (hears("  "), voice::NOTHING_HEARD),
            (ScriptedReply::Unreachable, "assistant.reasons.unreachable"),
            (ScriptedReply::Refuse("ai_voice_not_enabled".into()), "assistant.reasons.ai_voice_not_enabled"),
            (failed("ai_no_model"), "assistant.reasons.ai_no_model"),
            // A turn with audio never runs a tool.
            (calls(1, vec![book_tomorrow()]), REASON_UNKNOWN),
        ] {
            assert_eq!(heard_from(&mut conversation, &env, reply), Err(key.to_owned()));
            assert_eq!(conversation.open_turn(), None, "{key}: another recording can follow");
        }
        assert!(!conversation.is_over(env.now));
        assert_eq!(
            heard_from(&mut conversation, &env, ScriptedReply::Refuse(CONVERSATION_EXPIRED.into())),
            Err("assistant.reasons.ai_conversation_expired".into())
        );
        assert_eq!(conversation.drain_events(), vec![Event::Ended]);
        let refused = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap_err();
        assert_eq!(refused.key, "assistant.reasons.ai_conversation_expired");
    }

    /// One thing at a time, and what was stopped or left behind never comes back as text.
    #[test]
    fn a_stopped_recording_gives_no_words() {
        let db = database("voice-stop");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let key = |result: Result<Transcript, Message>| result.unwrap_err().key;
        let words = |request: &Request| ask(&ScriptedServer::new(vec![ScriptedTurn { replies: vec![hears("سلام")] }]), request);

        let mut conversation = Conversation::new(&env).unwrap();
        let first = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
        assert_eq!(conversation.transcription_time_left(&first, env.now + 5_000), Some(TRANSCRIPTION_TIMEOUT - Duration::from_secs(5)));
        assert_eq!(conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap_err().key, "assistant.errors.busy");
        assert_eq!(conversation.send(&env, "سلام", true, "manager", "fa", "").unwrap_err().key, "assistant.errors.busy");
        assert_eq!(conversation.stop().map(Vec::from).as_deref(), Some(first.turn_id()));
        assert_eq!(conversation.transcription_time_left(&first, env.now), None);

        // An answer to the first never counts for the second.
        let second = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
        assert_eq!(key(conversation.on_transcript(&env, &first, words(&first))), voice::STOPPED);
        assert!(conversation.on_transcript(&env, &second, words(&second)).is_ok());
        started(&mut conversation, &env, "سلام");
        assert_eq!(conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap_err().key, "assistant.errors.busy");
        conversation.stop();

        // The phone comes or goes, or the computer is locked.
        let id = conversation.stored_id;
        let third = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
        let mut live = Live::default();
        live.of(&user, 1).insert(id, conversation);
        assert_eq!(live.void_buttons(&db, &id, &user, env.now).unwrap().map(Vec::from).as_deref(), Some(third.turn_id()));
        let conversation = live.of(&user, 1).get_mut(&id).unwrap();
        assert_eq!(key(conversation.on_transcript(&env, &third, words(&third))), voice::STOPPED);
        let fourth = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
        live.add_heard(history::ORIGIN_DESKTOP, AudioSource::Recorded);
        assert_eq!(live.clear().into_iter().map(Vec::from).collect::<Vec<_>>(), vec![fourth.turn_id().to_vec()]);
        assert!(live.heard.is_empty());
    }

    /// D-100: a phone's recording gives nothing once its colleague's role lost `mobile.use`.
    #[test]
    fn a_phones_recording_needs_mobile_use() {
        let db = database("voice-phone");
        let user = colleague_with(&db, roles::all().into_iter().filter(|p| p != roles::MOBILE_USE && p != roles::MOBILE_FILES).collect());
        let phone = Env { origin: history::ORIGIN_PHONE, ..env(&db, &user, now()) };
        let mut conversation = Conversation::new(&phone).unwrap();
        assert_eq!(heard_from(&mut conversation, &phone, hears("سلام")), Err(voice::STOPPED.into()));
    }

    /// Words heard on this computer pass the same checks as those from the server.
    #[test]
    fn words_heard_here_only_come_back() {
        let db = database("voice-here");
        let user = hex::encode(BOSS);
        let env = env(&db, &user, now());
        let mut conversation = Conversation::new(&env).unwrap();
        let mut hear = |words: Result<String, Message>, stop: bool| {
            let request = conversation.transcribe(&env, recording(AudioSource::Recorded), "manager", "fa", "").unwrap();
            if stop {
                conversation.stop();
            }
            let heard = conversation.on_words(&env, &request, words).map(|t| t.text).map_err(|e| e.key);
            assert_eq!((conversation.open_turn(), conversation.drain_events()), (None, vec![]));
            heard
        };
        assert_eq!(hear(Ok(" سلام ".into()), false), Ok("سلام".into()));
        assert_eq!(hear(Ok(" ".into()), false), Err(voice::NOTHING_HEARD.into()));
        assert_eq!(hear(Err(Message::new("errors.unknown")), false), Err("errors.unknown".into()));
        assert_eq!(hear(Ok("سلام".into()), true), Err(voice::STOPPED.into()));
    }

    #[test]
    fn text_with_the_words_of_a_file_stays_a_files() {
        let mut live = Live::default();
        live.of("a", 1);
        live.add_heard(history::ORIGIN_DESKTOP, AudioSource::Recorded);
        assert_eq!(live.heard[history::ORIGIN_DESKTOP], AudioSource::Recorded);
        live.add_heard(history::ORIGIN_DESKTOP, AudioSource::File);
        live.add_heard(history::ORIGIN_DESKTOP, AudioSource::Recorded);
        assert_eq!(live.heard[history::ORIGIN_DESKTOP], AudioSource::File);
        assert!(!live.heard.contains_key(history::ORIGIN_PHONE), "each side has its own box");
        live.of("b", 1);
        assert!(live.heard.is_empty(), "nor does it pass to another user");
    }
}

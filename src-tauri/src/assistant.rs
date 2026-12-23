//! «دندان هوشمند»: one colleague's live conversations and their turns, in memory only
//! (SEC-AS-19). Each turn is a loop with the server (StartTurn, then SubmitToolResults per
//! step) in which Rust runs the model's tool calls one after another, under the desktop's
//! own caps (FR-45), and holds a card when a write waits for the colleague's click (FR-38).
//!
//! The engine is synchronous and does no I/O besides the database: the caller (lib.rs)
//! sends each `Step::Send` to the server and feeds the reply back, syncs on
//! `Step::NeedsSync`, and shows the drained `Event`s.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::Serialize;
use serde_json::json;

use crate::assistant_booking::{self as booking, Stored};
use crate::assistant_dates::{self as dates, Calendar};
use crate::assistant_history::{self as history, CardRow, NewMessage};
use crate::assistant_run::{self as run, Action, Card, Decided, Env, Freshness, Outcome, PendingAction, TurnFacts};
use crate::assistant_server::{
    ClientContext, ContextCalendar, ContextMessage, ContextRole, Request, ResultStatus, ServerError, StartTurn, ToolCall,
    ToolResult, ToolResults, TurnReply, TurnStatus,
};
use crate::assistant_tools::{self as tools, Handles, Kind, Tool};
use crate::message::Message;
use crate::roles;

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

const SKIPPED: &str = "skipped";
/// A second write in one turn (AC-21).
const ONE_CHANGE: &str = "one_change_per_message";
const CONVERSATION_EXPIRED: &str = "ai_conversation_expired";
const TURN_EXPIRED: &str = "ai_turn_expired";
/// Server reasons with their own text (FR-47); any other shows `REASON_UNKNOWN`.
const KNOWN_REASONS: &[&str] = &[
    "ai_disabled",
    "ai_clinic_not_enabled",
    "ai_no_subscription",
    "ai_clinic_not_covered",
    "ai_payment_overdue",
    "ai_budget_reached",
    "ai_daily_cap_reached",
    "ai_rate_limited",
    "ai_no_model",
    "ai_tool_catalog_outdated",
    "ai_turn_limit",
    CONVERSATION_EXPIRED,
    TURN_EXPIRED,
];
const REASON_UNKNOWN: &str = "assistant.reasons.unavailable";

fn reason_key(reason: &str) -> String {
    match KNOWN_REASONS.iter().find(|known| **known == reason) {
        Some(known) => format!("assistant.reasons.{known}"),
        None => REASON_UNKNOWN.to_owned(),
    }
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// What the page shows as a turn goes on.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum Event {
    /// The colleague's message, as stored.
    Sent { text: String },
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
    /// Sync now (5 s budget), then `resume` with the freshness.
    NeedsSync,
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

struct Turn {
    id: [u8; 16],
    text: String,
    plain_input: bool,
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
    /// Time spent waiting for the colleague's click, which the turn limit does not count (N-1).
    waited: i64,
    /// The server's `expires_at` from its latest reply (server time, unix milliseconds).
    expires_at: i64,
    /// The last request, sent again as is on retry (FR-46).
    last_request: Option<Request>,
    /// Where the colleague sent it from: one of `history::ORIGINS`.
    origin: &'static str,
    /// The server could not be reached: nothing runs until the colleague retries.
    awaiting_retry: bool,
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
    ended: bool,
    turn: Option<Turn>,
    events: Vec<Event>,
    undo: HashMap<String, (Stored, i64)>,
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
        Card::Appointments { .. } | Card::TooMany | Card::Chooser { .. } | Card::DateChoice { .. } | Card::TimeChoice { .. } => {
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
            .map(|m| ContextMessage { role: ContextRole::User, text: m.text })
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
            ended: false,
            turn: None,
            events: Vec::new(),
            undo: HashMap::new(),
        }
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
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
        Ok(!tools::fresh_permissions(env.db, env.user_id)?.iter().any(|p| p == roles::MOBILE_USE))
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
        if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
            return Err(Message::new("assistant.errors.badText"));
        }
        if self.turn.is_some() {
            return Err(Message::new("assistant.errors.busy"));
        }
        if self.is_over(env.now) {
            // AC-83: nothing is sent; the page shows «شروع گفت‌وگوی جدید» and keeps the text.
            self.end();
            return Ok(Step::Finished);
        }
        let offered = tools::allowed_tools(&tools::fresh_permissions(env.db, env.user_id)?);
        if offered.is_empty() {
            return Err(Message::new("assistant.errors.notAllowed"));
        }
        history::add_message(env.db, &self.stored_id, env.user_id, &NewMessage::User { text, images: 0, voice_notes: 0 }, env.now)?;
        self.events.push(Event::Sent { text: text.to_owned() });
        let request = StartTurn {
            turn_id: random_id(),
            conversation_id: self.server_id,
            text: text.to_owned(),
            context: trimmed(&self.context),
            allowed_tools: offered.iter().map(|name| (*name).to_owned()).collect(),
            tool_catalog_version: tools::CATALOG_VERSION,
            role_id: role_id.to_owned(),
            client_context: client_context(env, language, time_zone),
        };
        self.context.push(ContextMessage { role: ContextRole::User, text: text.to_owned() });
        self.last_turn_at = env.now;
        let request = Request::StartTurn(request);
        self.turn = Some(Turn {
            id: match &request {
                Request::StartTurn(start) => start.turn_id,
                _ => unreachable!(),
            },
            text: text.to_owned(),
            plain_input,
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
            awaiting_retry: false,
            phone_left: false,
        });
        Ok(Step::Send(request))
    }

    /// The same request again, with the same turn id (FR-46, AC-62).
    pub fn retry(&mut self) -> Option<Request> {
        let turn = self.turn.as_mut()?;
        turn.awaiting_retry = false;
        turn.last_request.clone()
    }

    /// The colleague pressed «توقف» (FR-44): the turn is over; a write already done stays.
    pub fn stop(&mut self) -> Option<[u8; 16]> {
        let turn = self.turn.take()?;
        self.notice("assistant.status.stopped", false);
        Some(turn.id)
    }

    fn finish(&mut self) -> Step {
        self.turn = None;
        Step::Finished
    }

    fn abort(&mut self, key: &str) -> Step {
        let Some(turn) = self.turn.take() else {
            return Step::Finished;
        };
        self.notice(key, false);
        Step::Abort(turn.id)
    }

    /// The server's answer to the last request.
    pub fn on_reply(&mut self, env: &Env, reply: Result<TurnReply, ServerError>) -> Result<Step, Message> {
        let Some(turn) = self.turn.as_ref() else {
            // Stopped meanwhile: a late reply runs nothing (AC-68).
            return Ok(Step::Finished);
        };
        let (wrote, phone_left) = (turn.wrote, turn.phone_left);
        if self.phone_use_removed(env)? {
            return Ok(self.abort("assistant.status.stopped"));
        }
        let reply = match reply {
            Ok(reply) => reply,
            Err(ServerError::Unreachable) if phone_left => {
                // Nobody is left to retry it.
                self.notice("assistant.reasons.unreachable", false);
                return Ok(self.finish());
            }
            Err(ServerError::Unreachable) => {
                self.notice("assistant.reasons.unreachable", true);
                self.turn.as_mut().expect("checked above").awaiting_retry = true;
                return Ok(Step::Hold);
            }
            Err(ServerError::Refused(reason)) => return Ok(self.refused(&reason, wrote)),
        };
        let turn = self.turn.as_ref().expect("checked above");
        if env.now - turn.started_at - turn.waited > TURN_TIMEOUT_MS {
            return Ok(self.abort("assistant.reasons.ai_turn_limit"));
        }
        match reply.status {
            TurnStatus::Completed => {
                let shown = self.handles.substitute(&reply.assistant_message, |target| run::display_name(env.db, target, env.zone));
                if !shown.trim().is_empty() {
                    history::add_message(env.db, &self.stored_id, env.user_id, &NewMessage::Assistant { text: &shown }, env.now)?;
                    self.context.push(ContextMessage { role: ContextRole::Assistant, text: reply.assistant_message });
                    self.events.push(Event::Text { text: shown });
                }
                Ok(self.finish())
            }
            TurnStatus::Failed => Ok(self.refused(&reply.failure_reason, wrote)),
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

    fn refused(&mut self, reason: &str, wrote: bool) -> Step {
        if reason == CONVERSATION_EXPIRED {
            self.end();
        }
        self.notice(reason_key(reason), false);
        if wrote {
            // FR-46: the card already shows the change, read back from the database.
            self.notice("assistant.reasons.replyLostAfterChange", false);
        }
        self.finish()
    }

    /// Runs the step's calls in order until it needs a sync, a click, or is done.
    pub fn resume(&mut self, env: &Env, freshness: Freshness) -> Result<Step, Message> {
        if self.turn.as_ref().is_some_and(|turn| turn.holding.is_some()) {
            return Err(internal("a card is waiting"));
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
                let request = Request::SubmitToolResults(ToolResults {
                    turn_id: turn.id,
                    step: turn.step,
                    results: std::mem::take(&mut turn.results),
                });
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
                // AC-2: a tool the role lacks gets a card naming the missing permission.
                if let Some(known) = tools::find(&call.name) {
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
                    status: ResultStatus::Denied,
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
                return Ok(Step::NeedsSync);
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
                wrote: turn.wrote,
                auto_bookings: self.auto_bookings,
                user_text: &turn.text,
            };
            let outcome = run::run(env, &mut self.handles, &mut facts, &call.call_id, spec, &parsed, freshness.take())?;
            let (wrote, auto_bookings) = (facts.wrote, facts.auto_bookings);
            turn.wrote = wrote;
            self.auto_bookings = auto_bookings;
            match outcome {
                Outcome::Result { result, cards, stops_step } => {
                    let stop = stops_step || result.status != ResultStatus::Succeeded;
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
        Ok((holding.call_id.clone(), holding.tool, *action, holding.issued_at))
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
        let result = match (&action, confirm) {
            // A pick is never a strong match (FR-21, FR-26.3).
            (PendingAction::Choose { patient }, true) => {
                let handle = self.handles.handle(tools::Target::Patient(*patient)).map_err(|_| internal("chosen patients have handles"))?;
                chosen(&call_id, &handle)
            }
            // «هیچ‌کدام», or a row token sent without confirming: never a pick (N-3).
            (PendingAction::Choose { .. } | PendingAction::ChooseNone, _) => cancelled(&call_id, ""),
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
                Decided::NeedsSync => return Ok(Step::NeedsSync),
                Decided::Changed { card, action, token } => {
                    // Every other token of the card (the chooser's other rows) is void now (T6.2).
                    let holding = turn.holding.as_mut().expect("checked above");
                    holding.actions = vec![(token, action)];
                    holding.issued_at = env.now;
                    self.show(env, &call_id, spec.name, card)?;
                    return Ok(Step::Hold);
                }
                Decided::Ended { result, card } => {
                    let succeeded = result.status == ResultStatus::Succeeded;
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

    /// «بررسی دوباره» on a card whose other computers could not be checked: syncs, then shows
    /// the card again with the checks read now and a new token (design, DESIGN-043).
    pub fn recheck(&mut self, env: &Env, token: &str, freshness: Option<Freshness>) -> Result<Step, Message> {
        let (call_id, tool, action, issued_at) = self.held(token)?;
        if env.now - issued_at > CONFIRMATION_TTL_MS || Self::turn_expired(env, self.turn.as_ref().expect("a card waits")) {
            return self.expire_card(env, &call_id, tool);
        }
        let Some(freshness) = freshness else {
            return Ok(Step::NeedsSync);
        };
        let (card, action, token) = run::confirmation(env, action, freshness, None, false)?;
        let holding = self.turn.as_mut().and_then(|turn| turn.holding.as_mut()).expect("checked above");
        holding.actions = vec![(token, action)];
        holding.issued_at = env.now;
        self.show(env, &call_id, tools::spec_of(tool).name, card)?;
        Ok(Step::Hold)
    }

    /// Undoes a booking the assistant made for this colleague, within 5 minutes (FR-28).
    pub fn undo(&mut self, env: &Env, token: &str) -> Result<Card, Message> {
        let Some((booked, expires_at)) = self.undo.remove(token) else {
            return Err(Message::new("assistant.errors.cardExpired"));
        };
        if env.now > expires_at {
            return Err(Message::new("assistant.errors.cardExpired"));
        }
        let card = match run::undo(env, &booked)? {
            Ok(card) | Err(card) => card,
        };
        self.show(env, "undo", history::UNDO, card.clone())?;
        Ok(card)
    }
}

/// Keeps a card that ran out unanswered in the history as "expired" («منقضی شد»).
fn record_expired_card(db: &rusqlite::Connection, conversation: &[u8; 16], user_id: &str, tool: Tool, now: i64) -> Result<(), Message> {
    let expired = CardRow { tool: tools::spec_of(tool).name, outcome: "expired", ..CardRow::default() };
    history::add_message(db, conversation, user_id, &NewMessage::Card(&expired), now)
}

fn skipped(call_id: &str) -> ToolResult {
    cancelled(call_id, SKIPPED)
}

fn cancelled(call_id: &str, code: &str) -> ToolResult {
    ToolResult { call_id: call_id.to_owned(), status: ResultStatus::Cancelled, result_json: String::new(), error_code: code.to_owned() }
}

fn failed(call_id: &str, code: &str) -> ToolResult {
    ToolResult { call_id: call_id.to_owned(), status: ResultStatus::Failed, result_json: String::new(), error_code: code.to_owned() }
}

fn chosen(call_id: &str, handle: &str) -> ToolResult {
    ToolResult {
        call_id: call_id.to_owned(),
        status: ResultStatus::Succeeded,
        result_json: json!({ "handle": handle }).to_string(),
        error_code: String::new(),
    }
}

/// The page's zone name if it fits the server's pattern (RC-14), else none (N-6).
fn zone_name(time_zone: &str) -> String {
    let valid = time_zone.len() <= MAX_ZONE_CHARS && time_zone.chars().all(|c| c.is_ascii_alphanumeric() || "_+/-".contains(c));
    if valid { time_zone.to_owned() } else { String::new() }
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
        calendar,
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
}

impl Live {
    /// This owner's conversations; anyone else's are dropped first.
    pub fn of(&mut self, user_id: &str, epoch: u64) -> &mut HashMap<[u8; 16], Conversation> {
        if self.owner.as_ref().is_none_or(|(user, e)| user != user_id || *e != epoch) {
            self.conversations.clear();
            self.owner = Some((user_id.to_owned(), epoch));
        }
        &mut self.conversations
    }

    /// Whether conversation `id` is live and can take no more turns (FR-16).
    pub fn is_over(&self, id: &[u8; 16], now: i64) -> bool {
        self.conversations.get(id).is_some_and(|conversation| conversation.is_over(now))
    }

    /// Voids what conversation `id` was waiting for when it moves between the phone and the desktop
    /// (mobile FR-28, FR-29b, D-100): its undo tokens, and a card or a retry nobody answered, whose turn
    /// is dropped with nothing written. The history then reads "expired" for that card. A phone's
    /// turn still running goes on without raising cards.
    pub fn void_buttons(&mut self, db: &rusqlite::Connection, id: &[u8; 16], user_id: &str, now: i64) -> Result<(), Message> {
        let Some(conversation) = self.conversations.get_mut(id) else { return Ok(()) };
        conversation.undo.clear();
        let Some(turn) = &mut conversation.turn else { return Ok(()) };
        if let Some(holding) = &turn.holding {
            let tool = holding.tool;
            self.conversations.remove(id);
            return record_expired_card(db, id, user_id, tool, now);
        }
        if turn.origin == history::ORIGIN_PHONE {
            turn.phone_left = true;
            if turn.awaiting_retry {
                conversation.turn = None;
            }
        }
        Ok(())
    }

    pub fn clear(&mut self) {
        self.conversations.clear();
        self.owner = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    use rusqlite::{params, Connection};

    use crate::assistant_dates::{FixedZone, LocalDateTime, LocalZone};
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

    fn env<'a>(db: &'a Connection, user: &'a str, now: i64) -> Env<'a> {
        Env { db, user_id: user, zone: &TEHRAN, calendar: Calendar::Persian, now, server_offset: 0, origin: history::ORIGIN_DESKTOP }
    }

    fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall { call_id: id.into(), name: name.into(), arguments_json: arguments.to_string() }
    }

    fn reply(status: TurnStatus, step: u32, text: &str, tool_calls: Vec<ToolCall>) -> ScriptedReply {
        ScriptedReply::Reply(TurnReply {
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

    fn ready<T>(mut future: std::pin::Pin<Box<dyn Future<Output = T> + Send + '_>>) -> T {
        match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the scripted server answers at once"),
        }
    }

    /// The caller's loop (lib.rs) with a fake server and a fake sync that always succeeds.
    fn drive(conversation: &mut Conversation, env: &Env, server: &ScriptedServer, mut step: Step) -> Step {
        loop {
            step = match step {
                Step::Send(Request::StartTurn(request)) => conversation.on_reply(env, ready(server.start_turn(&request))).unwrap(),
                Step::Send(Request::SubmitToolResults(results)) => {
                    conversation.on_reply(env, ready(server.submit_tool_results(&results))).unwrap()
                }
                Step::NeedsSync => conversation.resume(env, Freshness::Fresh).unwrap(),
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
        assert!(conversation.retry().is_none(), "the turn is over");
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
        assert_eq!(conversation.decide(&env, &token, true, None).unwrap(), Step::NeedsSync, "a fresh sync first");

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
        assert_eq!(submitted(&server).pop().unwrap().status, ResultStatus::Cancelled);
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
        let id = conversation.stored_id;
        let mut live = Live::default();
        live.of(&user, 1).insert(id, conversation);
        live.void_buttons(&db, &id, &user, env.now).unwrap();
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
                assert_eq!(submitted(&server).pop().unwrap().status, ResultStatus::Cancelled);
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
        let without = roles::all().into_iter().filter(|p| p != roles::MOBILE_USE).collect();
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
        assert!(matches!(conversation.resume(&env, Freshness::Fresh).unwrap(), Step::Abort(_)), "after a sync");
    }

    /// D-100: a turn waiting for a retry goes with the phone, so the conversation is free again.
    #[test]
    fn a_retry_nobody_can_ask_for_ends_with_the_phone() {
        let db = database("retry-left");
        let user = hex::encode(BOSS);
        let env = Env { origin: history::ORIGIN_PHONE, ..env(&db, &user, now()) };
        for leaves_first in [false, true] {
            let mut conversation = Conversation::new(&env).unwrap();
            conversation.send(&env, "سلام", true, "manager", "fa", "").unwrap();
            let id = conversation.stored_id;
            let mut live = Live::default();
            live.of(&user, 1).insert(id, conversation);
            if leaves_first {
                live.void_buttons(&db, &id, &user, env.now).unwrap();
            }
            let step = live.of(&user, 1).get_mut(&id).unwrap().on_reply(&env, Err(ServerError::Unreachable)).unwrap();
            assert_eq!(step, if leaves_first { Step::Finished } else { Step::Hold });
            live.void_buttons(&db, &id, &user, env.now).unwrap();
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
        assert_eq!((last.status, last.error_code.as_str()), (ResultStatus::Cancelled, ""));
        let logged = history::list_actions(&db, 0, false).unwrap();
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
        assert_eq!((last.status, last.error_code.as_str()), (ResultStatus::Denied, roles::AI_USE));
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
            assert_eq!((results[0].status, results[0].error_code.as_str()), (ResultStatus::Failed, code));
            assert_eq!((results[1].status, results[1].error_code.as_str()), (ResultStatus::Cancelled, SKIPPED));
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
        let again = conversation.retry().expect("the same request");
        let Request::SubmitToolResults(results) = &again else { panic!("results") };
        let turn_id = results.turn_id;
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
        assert_eq!(first.client_context.calendar_date, "1405-09-28");
        assert_eq!(first.client_context.iso_weekday, 6, "Saturday");
        assert_eq!(first.client_context.utc_offset_minutes, 210);
        assert_eq!(first.role_id, "manager");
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
        assert_eq!(next.context, vec![ContextMessage { role: ContextRole::User, text: "سلام".into() }], "own texts only");
        let long: Vec<_> = (0..10).map(|i| ContextMessage { role: ContextRole::User, text: format!("{i}{}", "x".repeat(900)) }).collect();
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
                Step::Send(Request::StartTurn(request)) => conversation.on_reply(env, ready(server.start_turn(&request))).unwrap(),
                Step::Send(Request::SubmitToolResults(results)) => {
                    conversation.on_reply(env, ready(server.submit_tool_results(&results))).unwrap()
                }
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
        assert_eq!(conversation.decide(&env, token, true, None).unwrap(), Step::NeedsSync, "the sync runs after the click");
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
        assert_eq!((chooser.status, chooser.error_code.as_str()), (ResultStatus::Cancelled, "expired"));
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
        assert_eq!((chooser.status, chooser.result_json.as_str()), (ResultStatus::Cancelled, ""));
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
    /// role that lists only the tool's keys, so no card shows a patient beyond the role.
    #[test]
    fn every_tool_needs_patients_view() {
        let db = database("tool-roles");
        let user = colleague_with(&db, Vec::new());
        for spec in tools::TOOLS {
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
        assert_eq!((result.status, result.error_code.as_str()), (ResultStatus::Failed, "not_offered"));
    }

    /// AC-2: a tool the role lacks is not run, and a card names the missing permission.
    #[test]
    fn a_tool_the_role_lacks_shows_a_card_naming_the_permission() {
        let db = database("lacks-permission");
        let user = colleague_with(&db, roles::all().into_iter().filter(|p| p != roles::AI_PATIENTS_SEARCH).collect());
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
        assert_ne!(step, Step::NeedsSync);
        drive(&mut conversation, &env1, &server, step);
        assert_eq!(submitted(&server).pop().unwrap().status, ResultStatus::Denied);

        let db = database("order-auto");
        patient(&db, "0012345679", "سارا", "نمونه");
        let user = colleague_with(&db, roles::all());
        let env2 = env(&db, &user, now());
        let server = ScriptedServer::new(search_then_book());
        let mut conversation = Conversation::new(&env2).unwrap();
        let Step::Send(Request::StartTurn(start)) = conversation.send(&env2, "سارا نمونه فردا ساعت ۱۰ صبح", true, "front", "fa", "").unwrap() else {
            panic!("a new turn")
        };
        let Step::Send(Request::SubmitToolResults(searched)) = conversation.on_reply(&env2, ready(server.start_turn(&start))).unwrap() else {
            panic!("the search's results")
        };
        store_role(&db, &[]);
        let step = conversation.on_reply(&env2, ready(server.submit_tool_results(&searched))).unwrap();
        assert!(matches!(step, Step::Send(Request::SubmitToolResults(_))), "no sync: {step:?}");
        drive(&mut conversation, &env2, &server, step);
        assert_eq!(appointments(&db), 0);
        assert_eq!(submitted(&server).into_iter().find(|r| r.call_id == "c2").unwrap().status, ResultStatus::Denied);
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
        assert_eq!((second.status, second.error_code.as_str()), (ResultStatus::Denied, ONE_CHANGE));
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
}

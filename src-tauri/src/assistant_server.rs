//! The desktop's side of the assistant's turn contract with the server (`AssistantService` in
//! dental-server's `assistant.proto`: StartTurn, SubmitToolResults, CancelTurn).
//!
//! Requests are the generated messages. A reply is checked here before the turn engine
//! (assistant.rs) sees it, as a `TurnReply`. Every call goes through `AssistantServer`: `Gateway`
//! is the real server, over the app's own connection (api.rs). Tests and dev builds can use
//! `ScriptedServer`, which release builds do not contain.

#[cfg(any(test, debug_assertions))]
use std::collections::VecDeque;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::async_runtime::{self, JoinHandle};
use zeroize::Zeroizing;

use crate::api::{Api, ApiError, UNAUTHENTICATED};
use crate::auth;
use crate::message::Message;
use crate::proto;

pub use crate::proto::{
    AssistantCalendar as ContextCalendar, AssistantClientContext as ClientContext, AssistantContextMessage as ContextMessage,
    AssistantContextRole as ContextRole, AssistantToolCall as ToolCall, AssistantToolResult as ToolResult,
    AssistantToolResultStatus as ResultStatus,
};

/// The longest wait for one answer: the server ends a step after 110 s, plus the trip. A request
/// never outlasts what is left of its turn (`Conversation::time_left`).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(115);
/// The same for a recording: the server first reads it, for at most 90 s.
pub const TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(205);
/// Cancelling is best effort: the server drops a turn nobody continues by itself.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
/// Contract limits of one step: calls, and the length of a call id.
const MAX_STEP_CALLS: usize = 5;
const MAX_CALL_ID_CHARS: usize = 64;
/// What a server answer that breaks the contract counts as; no text of its own.
pub const INVALID_REPLY: &str = "invalid_reply";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnStatus {
    Completed,
    ToolCallsRequired,
    Failed,
    Cancelled,
}

/// The state of a turn after its latest step, checked (`TryFrom<proto::AssistantTurn>`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnReply {
    /// The turn the server says this is about; the engine compares it with the one it asked for.
    #[serde(skip)]
    pub turn_id: Vec<u8>,
    pub status: TurnStatus,
    #[serde(default)]
    pub step: u32,
    #[serde(default)]
    pub assistant_message: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub failure_reason: String,
    /// The words of a recording, for the colleague to check; never a request.
    #[serde(default)]
    pub transcript: String,
    /// Unix milliseconds, server time: no confirmed write after this, minus a margin.
    pub expires_at: i64,
}

impl TryFrom<proto::AssistantTurn> for TurnReply {
    type Error = ServerError;

    fn try_from(turn: proto::AssistantTurn) -> Result<Self, ServerError> {
        let invalid = || ServerError::Refused(INVALID_REPLY.into());
        let status = match turn.status() {
            proto::AssistantTurnStatus::Completed => TurnStatus::Completed,
            proto::AssistantTurnStatus::ToolCallsRequired => TurnStatus::ToolCallsRequired,
            proto::AssistantTurnStatus::Failed => TurnStatus::Failed,
            proto::AssistantTurnStatus::Cancelled => TurnStatus::Cancelled,
            proto::AssistantTurnStatus::Unspecified => return Err(invalid()),
        };
        // Results and the action log are kept per call id, so each must be usable and its own.
        let mut ids = HashSet::new();
        let calls_valid = turn.tool_calls.len() <= MAX_STEP_CALLS
            && turn.tool_calls.iter().all(|c| (1..=MAX_CALL_ID_CHARS).contains(&c.call_id.chars().count()) && ids.insert(&c.call_id));
        if !calls_valid {
            return Err(invalid());
        }
        Ok(Self {
            turn_id: turn.turn_id,
            status,
            step: turn.step,
            assistant_message: turn.assistant_message,
            tool_calls: turn.tool_calls,
            failure_reason: turn.failure_reason,
            transcript: turn.transcript,
            // Missing: already over, so no write runs on it.
            expires_at: turn.expires_at.map_or(0, |t| t.seconds.saturating_mul(1000).saturating_add(i64::from(t.nanos) / 1_000_000)),
        })
    }
}

/// Why a call to the server gave no turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerError {
    /// No connection, no answer in time, or the server is failing: the same request may be sent again.
    Unreachable,
    /// The server no longer accepts the session's token. The app logs in again by itself if it can
    /// (`end_rejected_session`); a turn belongs to the user and computer, so the same request may
    /// then be sent again.
    SessionRejected,
    /// A refusal with the server's stable reason ("ai_turn_expired", ...).
    Refused(String),
}

impl From<ApiError> for ServerError {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Network(_) => ServerError::Unreachable,
            ApiError::Server { reason, .. } if reason == UNAUTHENTICATED => ServerError::SessionRejected,
            ApiError::Server { code, reason } if auth::server_unavailable(&code) && !reason.starts_with("ai_") => {
                ServerError::Unreachable
            }
            ApiError::Server { reason, .. } => ServerError::Refused(reason),
        }
    }
}

/// A request to the server: what the caller sends next, and what tests and the dev log record.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "rpc", rename_all = "camelCase")]
pub enum Request {
    StartTurn(proto::StartTurnRequest),
    SubmitToolResults(proto::SubmitToolResultsRequest),
    CancelTurn(proto::CancelTurnRequest),
}

impl Request {
    pub fn cancel(turn_id: [u8; 16]) -> Self {
        Request::CancelTurn(proto::CancelTurnRequest { turn_id: turn_id.to_vec() })
    }

    /// The turn it is about.
    pub fn turn_id(&self) -> &[u8] {
        match self {
            Request::StartTurn(start) => &start.turn_id,
            Request::SubmitToolResults(results) => &results.turn_id,
            Request::CancelTurn(cancel) => &cancel.turn_id,
        }
    }

    /// The step it answers; 0 for a start. The model's next reply is one step further.
    pub fn step(&self) -> u32 {
        match self {
            Request::SubmitToolResults(results) => results.step,
            Request::StartTurn(_) | Request::CancelTurn(_) => 0,
        }
    }
}

pub type Reply<'a> = Pin<Box<dyn Future<Output = Result<TurnReply, ServerError>> + Send + 'a>>;

/// The server's turns as the desktop uses them.
pub trait AssistantServer: Send + Sync {
    /// Sends `request` in the session of `token` and waits for the turn's state, at most `timeout`.
    fn send<'a>(&'a self, token: &'a str, request: &'a Request, timeout: Duration) -> Reply<'a>;
}

/// Ends a turn on the server, so it makes no further model call and deletes the turn's content.
/// Best effort: a turn it misses ends there by itself.
async fn cancel_turn(server: &dyn AssistantServer, token: &str, turn_id: [u8; 16]) {
    if let Err(e) = server.send(token, &Request::cancel(turn_id), CANCEL_TIMEOUT).await {
        eprintln!("Assistant turn not cancelled on the server: {}", log_text(&e));
    }
}

/// The server, and the requests waiting for its answer.
pub struct Link {
    server: Arc<dyn AssistantServer>,
    /// By turn id: calling one stops the wait (`cancel`).
    waiting: Mutex<HashMap<[u8; 16], Box<dyn FnOnce() + Send>>>,
}

impl Link {
    pub fn new(server: Arc<dyn AssistantServer>) -> Self {
        Self { server, waiting: Mutex::default() }
    }

    /// Sends `request` in the session of `token` and waits for its answer, unless `cancel` stops that.
    /// `time_left` says how long it may take, or that its turn is over; then nothing is sent (None). It is
    /// asked only once `cancel` can find the request: a turn that ends at that moment sends nothing either.
    pub async fn ask(
        &self,
        token: Option<&Zeroizing<String>>,
        request: &Request,
        time_left: impl FnOnce() -> Result<Option<Duration>, Message>,
    ) -> Result<Option<Result<TurnReply, ServerError>>, Message> {
        let (Some(token), Ok(turn)) = (token.cloned(), <[u8; 16]>::try_from(request.turn_id())) else {
            return Ok(Some(Err(ServerError::Unreachable)));
        };
        let (start, mut started) = async_runtime::channel(1);
        let (server, request) = (Arc::clone(&self.server), request.clone());
        let task = async_runtime::spawn(async move {
            match started.recv().await {
                Some(timeout) => server.send(&token, &request, timeout).await,
                None => Err(ServerError::Unreachable),
            }
        });
        let abort = task.inner().abort_handle();
        self.waiting.lock().unwrap().insert(turn, Box::new(move || abort.abort()));
        let timeout = time_left();
        if let Ok(Some(timeout)) = timeout {
            let _ = start.try_send(timeout);
        }
        drop(start);
        let reply = task.await.unwrap_or(Err(ServerError::Unreachable));
        self.waiting.lock().unwrap().remove(&turn);
        Ok(timeout?.map(|_| reply))
    }

    /// Ends turns this app dropped: stops waiting for their answers and, in the background, tells the
    /// server to end them too (N-7), so none of their content stays there. Without a `token` the
    /// server ends them by itself. Returns those calls, for who must wait for them.
    pub fn cancel(&self, token: Option<&Zeroizing<String>>, turns: impl IntoIterator<Item = [u8; 16]>) -> Vec<JoinHandle<()>> {
        let mut calls = Vec::new();
        for turn in turns {
            if let Some(stop_waiting) = self.waiting.lock().unwrap().remove(&turn) {
                stop_waiting();
            }
            if let Some(token) = token.cloned() {
                let server = Arc::clone(&self.server);
                calls.push(async_runtime::spawn(async move { cancel_turn(&*server, &token, turn).await }));
            }
        }
        calls
    }
}

/// `error` for the log: a stable code only, since a refusal's text comes from outside.
fn log_text(error: &ServerError) -> &str {
    match error {
        ServerError::Unreachable => "unreachable",
        ServerError::SessionRejected => UNAUTHENTICATED,
        ServerError::Refused(reason) if reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') => reason,
        ServerError::Refused(_) => "refused",
    }
}

/// The real server.
struct Gateway(Api);

impl AssistantServer for Gateway {
    fn send<'a>(&'a self, token: &'a str, request: &'a Request, timeout: Duration) -> Reply<'a> {
        Box::pin(async move {
            let turn = match request {
                Request::StartTurn(start) => self.0.start_turn(token, start, timeout).await?.turn,
                Request::SubmitToolResults(results) => self.0.submit_tool_results(token, results, timeout).await?.turn,
                Request::CancelTurn(cancel) => self.0.cancel_turn(token, cancel, timeout).await?.turn,
            };
            turn.ok_or_else(|| ServerError::Refused(INVALID_REPLY.into()))?.try_into()
        })
    }
}

#[cfg(test)]
pub use scripted::{ScriptedReply, ScriptedServer, ScriptedTurn};

/// The server the app talks to. In dev builds only, `DENTAL_AI_FAKE_SCRIPT` names a script (a JSON
/// list of `ScriptedTurn`) that answers instead, and `DENTAL_AI_FAKE_LOG` a file that gets every
/// request as one JSON line (QA H-1, Q-4).
pub fn server(api: &Api) -> Arc<dyn AssistantServer> {
    #[cfg(debug_assertions)]
    if let Some(fake) = scripted::from_env() {
        return Arc::new(fake);
    }
    Arc::new(Gateway(api.clone()))
}

#[cfg(any(test, debug_assertions))]
mod scripted {
    use super::*;

    /// One scripted turn: its replies in order (the first answers StartTurn). Arguments may
    /// name `{{h0}}`, `{{h1}}`, ...: the handles in the order they first appeared in this
    /// conversation's results, since handles are random. Turn ids and steps are filled in as
    /// the real server does.
    #[derive(Debug, Clone, Default, Deserialize)]
    pub struct ScriptedTurn {
        pub replies: Vec<ScriptedReply>,
    }

    #[derive(Debug, Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ScriptedReply {
        Reply(TurnReply),
        /// A refusal with this reason.
        Refuse(String),
        /// No answer (as a network failure).
        Unreachable,
        /// `{"delayMs": N}`: the next reply comes N milliseconds late, for Stop, a lost
        /// connection or the time limit (QA O-3).
        DelayMs(u64),
    }

    /// A fake server that answers from a script and records every request. Repeating a
    /// request it already answered returns the same reply, as the real server does.
    #[derive(Default)]
    pub struct ScriptedServer {
        state: Mutex<ScriptState>,
        /// The dev request log: one JSON line per request.
        log: Option<std::path::PathBuf>,
    }

    #[derive(Default)]
    struct ScriptState {
        turns: VecDeque<ScriptedTurn>,
        current: VecDeque<ScriptedReply>,
        requests: Vec<Request>,
        answered: HashMap<String, Result<TurnReply, ServerError>>,
        handles: Vec<String>,
    }

    impl ScriptedServer {
        pub fn new(turns: Vec<ScriptedTurn>) -> Self {
            Self { state: Mutex::new(ScriptState { turns: turns.into(), ..ScriptState::default() }), log: None }
        }

        #[cfg(test)]
        pub fn requests(&self) -> Vec<Request> {
            self.state.lock().unwrap().requests.clone()
        }

        fn record(&self, state: &mut ScriptState, request: Request) {
            if let Some(path) = &self.log {
                let line = without_sound(&request) + "\n";
                let written = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut file| {
                    use std::io::Write;
                    file.write_all(line.as_bytes())
                });
                if let Err(e) = written {
                    eprintln!("Assistant fake log unwritable: {e}");
                }
            }
            state.requests.push(request);
        }

        /// The reply to `request`, and how long the script holds it back.
        fn answer(&self, request: &Request) -> (Duration, Result<TurnReply, ServerError>) {
            let mut state = self.state.lock().unwrap();
            let key = without_sound(request);
            self.record(&mut state, request.clone());
            if let Some(earlier) = state.answered.get(&key) {
                return (Duration::ZERO, earlier.clone());
            }
            match request {
                Request::StartTurn(_) => state.current = state.turns.pop_front().unwrap_or_default().replies.into(),
                Request::SubmitToolResults(results) => {
                    for result in &results.results {
                        collect_handles(&result.result_json, &mut state.handles);
                    }
                }
                Request::CancelTurn(_) => {
                    state.current.clear();
                    return (Duration::ZERO, Ok(cancelled(request)));
                }
            }
            let mut delay = Duration::ZERO;
            while let Some(ScriptedReply::DelayMs(ms)) = state.current.front() {
                delay += Duration::from_millis(*ms);
                state.current.pop_front();
            }
            let reply = match state.current.pop_front() {
                Some(ScriptedReply::Reply(mut reply)) => {
                    for call in &mut reply.tool_calls {
                        for (index, handle) in state.handles.iter().enumerate() {
                            call.arguments_json = call.arguments_json.replace(&format!("{{{{h{index}}}}}"), handle);
                        }
                    }
                    reply.turn_id = request.turn_id().to_vec();
                    reply.step = request.step() + 1;
                    Ok(reply)
                }
                Some(ScriptedReply::Refuse(reason)) => Err(ServerError::Refused(reason)),
                Some(ScriptedReply::Unreachable) => return (delay, Err(ServerError::Unreachable)),
                Some(ScriptedReply::DelayMs(_)) => unreachable!("delays were taken above"),
                None => Err(ServerError::Refused("ai_unavailable".into())),
            };
            state.answered.insert(key, reply.clone());
            (delay, reply)
        }
    }

    /// `request` as JSON, without the bytes of a recording.
    fn without_sound(request: &Request) -> String {
        let mut request = request.clone();
        if let Request::StartTurn(start) = &mut request {
            start.attachments.iter_mut().for_each(|attachment| attachment.data = Vec::new());
        }
        serde_json::to_string(&request).unwrap_or_default()
    }

    fn cancelled(request: &Request) -> TurnReply {
        TurnReply {
            turn_id: request.turn_id().to_vec(),
            status: TurnStatus::Cancelled,
            step: 0,
            assistant_message: String::new(),
            tool_calls: Vec::new(),
            failure_reason: String::new(),
            transcript: String::new(),
            expires_at: 0,
        }
    }

    fn collect_handles(json: &str, handles: &mut Vec<String>) {
        for word in json.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if crate::assistant_tools::looks_like_handle(word) && !handles.iter().any(|h| h == word) {
                handles.push(word.to_owned());
            }
        }
    }

    impl AssistantServer for ScriptedServer {
        fn send<'a>(&'a self, _: &'a str, request: &'a Request, _: Duration) -> Reply<'a> {
            let (delay, reply) = self.answer(request);
            Box::pin(async move {
                if !delay.is_zero() {
                    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(delay)).await;
                }
                reply
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_log_never_gets_the_sound() {
            let attachment = proto::AssistantAttachment { mime_type: "audio/webm".into(), data: vec![201, 202, 203] };
            let request = Request::StartTurn(proto::StartTurnRequest { attachments: vec![attachment], ..Default::default() });
            let line = without_sound(&request);
            assert!(line.contains("audio/webm") && !line.contains("201"), "{line}");
        }

        /// O-3: `{"delayMs": N}` entries hold the next reply back, and add up.
        #[test]
        fn a_delay_holds_back_the_next_reply() {
            let script = r#"[{"replies":[{"delayMs":1500},{"delayMs":500},{"refuse":"ai_disabled"}]}]"#;
            let server = ScriptedServer::new(serde_json::from_str(script).unwrap());
            let (delay, reply) = server.answer(&Request::StartTurn(proto::StartTurnRequest::default()));
            assert_eq!(delay, Duration::from_millis(2000));
            assert!(matches!(reply, Err(ServerError::Refused(reason)) if reason == "ai_disabled"));
        }
    }

    /// The dev fake, if `DENTAL_AI_FAKE_SCRIPT` names a usable script.
    #[cfg(debug_assertions)]
    pub(super) fn from_env() -> Option<ScriptedServer> {
        let script = std::env::var_os("DENTAL_AI_FAKE_SCRIPT")?;
        let turns = std::fs::read_to_string(&script)
            .map_err(|e| e.to_string())
            .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()));
        match turns {
            Ok(turns) => Some(ScriptedServer { log: std::env::var_os("DENTAL_AI_FAKE_LOG").map(Into::into), ..ScriptedServer::new(turns) }),
            Err(e) => {
                eprintln!("Assistant fake script unusable: {e}");
                None
            }
        }
    }
}

/// A stand-in for dental-server on loopback, for the tests of what really goes over the connection.
/// It keeps the contract's rule for repeats: the same request again gets the stored reply, other
/// content under the same turn id and step is refused.
#[cfg(test)]
pub mod loopback {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    use prost::Message as _;

    #[derive(Clone)]
    pub enum Answer {
        Turn(proto::AssistantTurn),
        /// A Connect error: its code and reason.
        Error(&'static str, String),
        /// The connection closes without an answer, before the server took the request.
        Drop,
        /// The server took the request and stored its reply, but the answer is lost on the way.
        LoseReply(proto::AssistantTurn),
        /// Any other message, for calls outside a turn.
        Message(Vec<u8>),
        /// The connection stays open without an answer.
        Silence,
    }

    pub struct Received {
        pub method: String,
        pub authorization: String,
        pub body: Vec<u8>,
    }

    #[derive(Default)]
    struct State {
        script: VecDeque<Answer>,
        received: Vec<Received>,
        /// Request body and reply per method, turn id and step.
        stored: HashMap<(String, Vec<u8>, u32), (Vec<u8>, proto::AssistantTurn)>,
        /// Connections left open without an answer.
        silent: Vec<TcpStream>,
    }

    pub struct Loopback {
        pub api: Api,
        state: Arc<Mutex<State>>,
    }

    impl Loopback {
        pub fn new(script: Vec<Answer>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let api = Api::new(format!("http://{}", listener.local_addr().unwrap()));
            let state = Arc::new(Mutex::new(State { script: script.into(), ..State::default() }));
            let shared = Arc::clone(&state);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    serve(stream.unwrap(), &shared);
                }
            });
            Self { api, state }
        }

        pub fn server(&self) -> impl AssistantServer {
            Gateway(self.api.clone())
        }

        /// Adds the next answer of the script.
        pub fn push(&self, answer: Answer) {
            self.state.lock().unwrap().script.push_back(answer);
        }

        /// What arrived so far, oldest first.
        pub fn received(&self) -> Vec<Received> {
            std::mem::take(&mut self.state.lock().unwrap().received)
        }

        /// How many answers of the script are left: a repeat takes none.
        pub fn left(&self) -> usize {
            self.state.lock().unwrap().script.len()
        }
    }

    fn serve(mut stream: TcpStream, state: &Mutex<State>) {
        let request = read_request(&stream);
        let key = key_of(&request);
        let body = request.body.clone();
        let mut state = state.lock().unwrap();
        state.received.push(request);
        let known = key.as_ref().and_then(|key| state.stored.get(key)).cloned();
        let answer = match known {
            Some((earlier, turn)) if earlier == body => Answer::Turn(turn),
            Some(_) => Answer::Error("already_exists", "ai_turn_id_conflict".into()),
            None => state.script.pop_front().unwrap_or(Answer::Error("unavailable", "unavailable".into())),
        };
        if let (Answer::Turn(turn) | Answer::LoseReply(turn), Some(key)) = (&answer, key) {
            state.stored.insert(key, (body, turn.clone()));
        }
        match answer {
            // The three responses have the turn as field 1, so one message encodes them all.
            Answer::Turn(turn) => respond(&mut stream, "200 OK", "application/proto", &proto::StartTurnResponse { turn: Some(turn) }.encode_to_vec()),
            Answer::Message(bytes) => respond(&mut stream, "200 OK", "application/proto", &bytes),
            Answer::Error(code, reason) => {
                let body = serde_json::json!({ "code": code, "message": reason }).to_string();
                respond(&mut stream, "400 Bad Request", "application/json", body.as_bytes());
            }
            Answer::Drop | Answer::LoseReply(_) => {}
            Answer::Silence => state.silent.push(stream),
        }
    }

    fn key_of(request: &Received) -> Option<(String, Vec<u8>, u32)> {
        let (turn_id, step) = match request.method.as_str() {
            "StartTurn" => (proto::StartTurnRequest::decode(request.body.as_slice()).unwrap().turn_id, 0),
            "SubmitToolResults" => {
                let results = proto::SubmitToolResultsRequest::decode(request.body.as_slice()).unwrap();
                (results.turn_id, results.step)
            }
            _ => return None,
        };
        Some((request.method.clone(), turn_id, step))
    }

    fn read_request(stream: &TcpStream) -> Received {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let services = ["/dental.v1.AssistantService/", "/dental.v1.BillingService/", "/dental.v1.InstallationService/"];
        let service = |path| services.iter().find_map(|&name| str::strip_prefix(path, name));
        let method = line.split_whitespace().nth(1).and_then(service).unwrap().to_owned();
        let (mut length, mut authorization) = (0, String::new());
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let Some((name, value)) = header.trim_end().split_once(": ") else { break };
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap(),
                "authorization" => authorization = value.to_owned(),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        Received { method, authorization, body }
    }

    fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
        let head = format!("HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        // The app may have stopped waiting.
        let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
    }
}

#[cfg(test)]
mod tests {
    use super::loopback::{Answer, Loopback};
    use super::*;
    use std::time::Instant;

    const TOKEN: &str = "session-token";
    const TURN: [u8; 16] = [7; 16];

    fn ask(server: &dyn AssistantServer, request: &Request, timeout: Duration) -> Result<TurnReply, ServerError> {
        tauri::async_runtime::block_on(server.send(TOKEN, request, timeout))
    }

    fn turn(status: proto::AssistantTurnStatus) -> proto::AssistantTurn {
        proto::AssistantTurn { turn_id: TURN.to_vec(), status: status.into(), step: 1, ..Default::default() }
    }

    fn call(call_id: &str) -> ToolCall {
        ToolCall { call_id: call_id.into(), name: "list_doctors".into(), arguments_json: "{}".into() }
    }

    /// N-7: a cancel names its turn, in the session's name, and never waits long.
    #[test]
    fn a_cancel_reaches_the_server_and_gives_up_soon() {
        let fake = Loopback::new(vec![Answer::Turn(turn(proto::AssistantTurnStatus::Cancelled)), Answer::Silence]);
        let server = fake.server();
        tauri::async_runtime::block_on(cancel_turn(&server, TOKEN, TURN));
        let received = fake.received();
        assert_eq!((received.len(), received[0].method.as_str()), (1, "CancelTurn"));
        assert_eq!(received[0].authorization, format!("Bearer {TOKEN}"));
        let sent = <proto::CancelTurnRequest as prost::Message>::decode(received[0].body.as_slice()).unwrap();
        assert_eq!(sent.turn_id, TURN);

        let started = Instant::now();
        tauri::async_runtime::block_on(cancel_turn(&server, TOKEN, TURN));
        assert!(started.elapsed() < CANCEL_TIMEOUT * 2);
    }

    /// A turn stopped while its request is about to be sent sends nothing but the cancel, and one that is
    /// already over nothing at all: no paid call runs for nobody.
    #[test]
    fn a_turn_stopped_before_its_request_leaves_sends_only_the_cancel() {
        let server = Arc::new(ScriptedServer::new(Vec::new()));
        let link = Link::new(Arc::clone(&server) as Arc<dyn AssistantServer>);
        let token = Zeroizing::new(TOKEN.to_owned());
        let start = Request::StartTurn(proto::StartTurnRequest { turn_id: TURN.to_vec(), ..Default::default() });
        let time = Duration::from_secs(5);
        async_runtime::block_on(async {
            assert_eq!(link.ask(Some(&token), &start, || Ok(None)).await.unwrap(), None);
            assert!(server.requests().is_empty());

            let mut cancels = Vec::new();
            let stopped = link.ask(Some(&token), &start, || {
                cancels = link.cancel(Some(&token), [TURN]);
                Ok(Some(time))
            });
            assert_eq!(stopped.await.unwrap(), Some(Err(ServerError::Unreachable)));
            for cancel in cancels {
                cancel.await.unwrap();
            }
            assert_eq!(server.requests(), [Request::cancel(TURN)]);

            link.ask(Some(&token), &start, || Ok(Some(time))).await.unwrap();
            assert_eq!(server.requests(), [Request::cancel(TURN), start.clone()]);
        });
        assert!(link.waiting.lock().unwrap().is_empty());
    }

    /// AC-62: no answer in time, a closed connection and a failing server all allow a retry.
    #[test]
    fn no_answer_is_unreachable() {
        let failing = |code| Answer::Error(code, "internal".into());
        let fake = Loopback::new(vec![Answer::Silence, Answer::Drop, failing("internal"), failing("unavailable"), failing("deadline_exceeded")]);
        let server = fake.server();
        for _ in 0..5 {
            assert_eq!(ask(&server, &Request::cancel(TURN), Duration::from_millis(500)), Err(ServerError::Unreachable));
        }
        assert_eq!(fake.left(), 0);
        let nobody = Gateway(Api::new("http://127.0.0.1:9"));
        assert_eq!(ask(&nobody, &Request::cancel(TURN), Duration::from_secs(5)), Err(ServerError::Unreachable));
    }

    #[test]
    fn refusals_keep_their_reason() {
        let cases = [
            ("resource_exhausted", "ai_balance_empty", ServerError::Refused("ai_balance_empty".into())),
            ("failed_precondition", "ai_disabled", ServerError::Refused("ai_disabled".into())),
            ("unauthenticated", UNAUTHENTICATED, ServerError::SessionRejected),
        ];
        for (code, reason, expected) in cases {
            let fake = Loopback::new(vec![Answer::Error(code, reason.into())]);
            assert_eq!(ask(&fake.server(), &Request::cancel(TURN), REQUEST_TIMEOUT), Err(expected), "{reason}");
        }
    }

    /// A reply that breaks the contract runs nothing.
    #[test]
    fn replies_are_checked() {
        let calls = |tool_calls| proto::AssistantTurn { tool_calls, ..turn(proto::AssistantTurnStatus::ToolCallsRequired) };
        let bad = [
            turn(proto::AssistantTurnStatus::Unspecified),
            proto::AssistantTurn { status: 99, ..turn(proto::AssistantTurnStatus::Completed) },
            calls(vec![call("a"), call("a")]),
            calls(vec![call("")]),
            calls(vec![call(&"x".repeat(MAX_CALL_ID_CHARS + 1))]),
            calls((0..=MAX_STEP_CALLS).map(|i| call(&i.to_string())).collect()),
        ];
        for turn in bad {
            assert_eq!(TurnReply::try_from(turn), Err(ServerError::Refused(INVALID_REPLY.into())));
        }
        let mut good = calls(vec![call("a"), call("b")]);
        assert_eq!(TurnReply::try_from(good.clone()).unwrap().expires_at, 0, "no expiry: no write");
        good.expires_at = Some(prost_types::Timestamp { seconds: 12, nanos: 345_000_000 });
        assert_eq!(TurnReply::try_from(good).unwrap().expires_at, 12_345);
    }

    #[test]
    fn the_log_gets_codes_only() {
        assert_eq!(log_text(&ServerError::Refused("ai_turn_not_found".into())), "ai_turn_not_found");
        assert_eq!(log_text(&ServerError::Refused("text: «سارا» is too long".into())), "refused");
    }
}

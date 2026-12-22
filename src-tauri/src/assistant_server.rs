//! The desktop's side of the assistant's turn contract with the server
//! (`AssistantService`: StartTurn, SubmitToolResults, CancelTurn; contract draft rev. 3 in
//! company/projects/dental-server/ai-gateway/proto-contract-draft.md).
//!
//! The gateway is not built yet and its proto is not in dental-server, so the types here
//! mirror the draft by hand and every call goes through `AssistantServer`. Tests and dev
//! builds use `ScriptedServer`, which release builds do not contain; the real client
//! (api.rs, prost types) replaces `NoServer` in `server()` when the proto lands.

#[cfg(any(test, debug_assertions))]
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
#[cfg(any(test, debug_assertions))]
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextRole {
    User,
    Assistant,
}

/// A recent message of the conversation, text only, assistant text in handle form (FR-43).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMessage {
    pub role: ContextRole,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextCalendar {
    Persian,
    Gregorian,
    Islamic,
}

/// The desktop's clock and calendar for the model; the server does no date logic with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientContext {
    /// "YYYY-MM-DDTHH:MM", Gregorian, local.
    pub local_date_time: String,
    pub utc_offset_minutes: i32,
    /// IANA name from the web view, a hint only; may be empty.
    pub time_zone: String,
    /// 1 Monday .. 7 Sunday.
    pub iso_weekday: u32,
    pub calendar: ContextCalendar,
    /// Today in `calendar`, "YYYY-MM-DD".
    pub calendar_date: String,
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartTurn {
    pub turn_id: [u8; 16],
    pub conversation_id: [u8; 16],
    pub text: String,
    pub context: Vec<ContextMessage>,
    pub allowed_tools: Vec<String>,
    pub tool_catalog_version: u32,
    /// "manager", "staff" or 32 hex digits; audit only. No role name (SEC-008 R6).
    pub role_id: String,
    pub client_context: ClientContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnStatus {
    Completed,
    ToolCallsRequired,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments_json: String,
}

/// The state of a turn after its latest step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnReply {
    pub status: TurnStatus,
    pub step: u32,
    #[serde(default)]
    pub assistant_message: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub failure_reason: String,
    #[serde(default)]
    pub transcript: String,
    /// Unix milliseconds, server time: no confirmed write after this, minus a margin.
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResultStatus {
    Succeeded,
    Denied,
    ConfirmationRequired,
    Cancelled,
    Failed,
}

/// One call's result: no patient field, ever (contract 1.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub call_id: String,
    pub status: ResultStatus,
    /// Only for `Succeeded`: a JSON object of the tool's result schema.
    pub result_json: String,
    /// A permission key for `Denied`, "skipped", "unknown_handle", ...
    pub error_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResults {
    pub turn_id: [u8; 16],
    pub step: u32,
    pub results: Vec<ToolResult>,
}

/// Why a call to the server gave no turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerError {
    /// No connection, or no answer in time: the same request may be sent again.
    Unreachable,
    /// A refusal with the server's stable reason ("ai_turn_expired", "subscription_required", ...).
    Refused(String),
}

pub type Reply<'a> = Pin<Box<dyn Future<Output = Result<TurnReply, ServerError>> + Send + 'a>>;

/// The server's `AssistantService` as the desktop uses it.
pub trait AssistantServer: Send + Sync {
    fn start_turn<'a>(&'a self, request: &'a StartTurn) -> Reply<'a>;
    fn submit_tool_results<'a>(&'a self, request: &'a ToolResults) -> Reply<'a>;
    fn cancel_turn<'a>(&'a self, turn_id: [u8; 16]) -> Reply<'a>;
}

/// A request to the server: what the caller sends next, and what tests and the dev log record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "rpc", rename_all = "camelCase")]
pub enum Request {
    StartTurn(StartTurn),
    SubmitToolResults(ToolResults),
    CancelTurn { turn_id: [u8; 16] },
}

#[cfg(test)]
pub use scripted::{ScriptedReply, ScriptedServer, ScriptedTurn};

/// The server the app talks to: none until the gateway exists. In dev builds only,
/// `DENTAL_AI_FAKE_SCRIPT` names a script (a JSON list of `ScriptedTurn`) and
/// `DENTAL_AI_FAKE_LOG` a file that gets every request as one JSON line (QA H-1, Q-4).
pub fn server() -> Arc<dyn AssistantServer> {
    #[cfg(debug_assertions)]
    if let Some(fake) = scripted::from_env() {
        return Arc::new(fake);
    }
    Arc::new(NoServer)
}

#[cfg(any(test, debug_assertions))]
mod scripted {
    use super::*;
    use std::time::Duration;

    /// One scripted turn: its replies in order (the first answers StartTurn). Arguments may
    /// name `{{h0}}`, `{{h1}}`, ...: the handles in the order they first appeared in this
    /// conversation's results, since handles are random.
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
                let line = serde_json::to_string(&request).unwrap_or_default() + "\n";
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
        fn answer(&self, request: Request, first: bool) -> (Duration, Result<TurnReply, ServerError>) {
            let mut state = self.state.lock().unwrap();
            let key = serde_json::to_string(&request).unwrap_or_default();
            self.record(&mut state, request.clone());
            if let Some(earlier) = state.answered.get(&key) {
                return (Duration::ZERO, earlier.clone());
            }
            if let Request::SubmitToolResults(results) = &request {
                for result in &results.results {
                    collect_handles(&result.result_json, &mut state.handles);
                }
            }
            if first {
                state.current = state.turns.pop_front().unwrap_or_default().replies.into();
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

    async fn wait(delay: Duration) {
        if !delay.is_zero() {
            let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(delay)).await;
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
        fn start_turn<'a>(&'a self, request: &'a StartTurn) -> Reply<'a> {
            let (delay, reply) = self.answer(Request::StartTurn(request.clone()), true);
            Box::pin(async move {
                wait(delay).await;
                reply
            })
        }

        fn submit_tool_results<'a>(&'a self, request: &'a ToolResults) -> Reply<'a> {
            let (delay, reply) = self.answer(Request::SubmitToolResults(request.clone()), false);
            Box::pin(async move {
                wait(delay).await;
                reply
            })
        }

        fn cancel_turn<'a>(&'a self, turn_id: [u8; 16]) -> Reply<'a> {
            let mut state = self.state.lock().unwrap();
            self.record(&mut state, Request::CancelTurn { turn_id });
            state.current.clear();
            let reply = TurnReply {
                status: TurnStatus::Cancelled,
                step: 0,
                assistant_message: String::new(),
                tool_calls: Vec::new(),
                failure_reason: String::new(),
                transcript: String::new(),
                expires_at: 0,
            };
            Box::pin(async move { Ok(reply) })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// O-3: `{"delayMs": N}` entries hold the next reply back, and add up.
        #[test]
        fn a_delay_holds_back_the_next_reply() {
            let script = r#"[{"replies":[{"delayMs":1500},{"delayMs":500},{"refuse":"ai_disabled"}]}]"#;
            let server = ScriptedServer::new(serde_json::from_str(script).unwrap());
            let (delay, reply) = server.answer(Request::CancelTurn { turn_id: [1; 16] }, true);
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

/// No server: what a build gets until the gateway exists. Every turn says the assistant is
/// not available, as the real server does for a clinic it is not enabled for.
pub struct NoServer;

impl AssistantServer for NoServer {
    fn start_turn<'a>(&'a self, _: &'a StartTurn) -> Reply<'a> {
        Box::pin(async { Err(ServerError::Refused("ai_disabled".into())) })
    }

    fn submit_tool_results<'a>(&'a self, _: &'a ToolResults) -> Reply<'a> {
        Box::pin(async { Err(ServerError::Refused("ai_disabled".into())) })
    }

    fn cancel_turn<'a>(&'a self, _: [u8; 16]) -> Reply<'a> {
        Box::pin(async { Err(ServerError::Refused("ai_turn_not_found".into())) })
    }
}

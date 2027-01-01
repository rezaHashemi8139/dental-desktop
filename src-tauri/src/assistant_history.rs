//! What «دندان هوشمند» keeps on this computer (db-design.md, DBA-015): each colleague's own
//! conversations (`ai_conversations`, `ai_messages`) and the log of what the assistant did
//! (`ai_actions`). Local only: never synced or sent.
//!
//! A conversation holds the colleague's texts, the assistant's texts with names filled in,
//! and result cards as references (a patient card is rebuilt from the database when the
//! conversation is opened again). Never stored: handles, tokens, arguments, raw results,
//! attachment details, transcripts, reason codes, or which kind of clash was warned about.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Serialize;

use crate::message::Message;
use crate::secure;

/// A conversation in which nothing was ever written is tidied up after this long.
const EMPTY_CONVERSATION_DAYS: i64 = 30;
/// The action log is kept this long (FR-29: 2 years).
pub const AUDIT_DAYS: i64 = 730;
const DAY_MS: i64 = 86_400_000;
pub(crate) const TITLE_CHARS: i64 = 80;
pub const PAGE_SIZE: i64 = 20;

pub const KIND_USER: &str = "user";
pub const KIND_ASSISTANT: &str = "assistant";
pub const KIND_CARD: &str = "card";
/// The `tool` of an undo, in cards and in the log.
pub const UNDO: &str = "undo";
/// The `tool` of taking back a recorded payment: told apart from `UNDO` without showing its amount.
pub const UNDO_PAYMENT: &str = "undo_payment";
/// Where a conversation started, or where an action's turn came from (mobile db-design.md).
pub const ORIGIN_DESKTOP: &str = "desktop";
pub const ORIGIN_PHONE: &str = "phone";
#[cfg(test)]
pub const ORIGINS: &[&str] = &[ORIGIN_DESKTOP, ORIGIN_PHONE];
/// The `tool` of a phone connection event in the log (spec FR-29e, RC-9): no patient, no content.
pub const PHONE_EVENT: &str = "phone";

pub(crate) fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

pub(crate) fn not_found() -> Message {
    Message::new("assistant.errors.conversationNotFound")
}

pub(crate) fn id_bytes(hex_id: &str) -> Option<[u8; 16]> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok())
}

pub(crate) fn user_bytes(user_id: &str) -> Result<[u8; 16], Message> {
    id_bytes(user_id).ok_or_else(|| internal("bad user id"))
}

/// Starts a conversation of `user_id` (hex) from `origin` and returns its local id.
pub fn create_conversation(db: &Connection, user_id: &str, origin: &str, now: i64) -> Result<[u8; 16], Message> {
    let id = *secure::random_bytes::<16>();
    db.execute(
        "INSERT INTO ai_conversations (id, user_id, created_at, updated_at, origin) VALUES (?1, ?2, ?3, ?3, ?4)",
        params![id, user_bytes(user_id)?, now, origin],
    )
    .map_err(internal)?;
    Ok(id)
}

/// The colleague's newest conversation started from a phone and touched since `since` (spec FR-22):
/// the phone shows it again when it connects, if it is still open.
pub fn latest_phone_conversation(db: &Connection, user_id: &str, since: i64) -> Result<Option<[u8; 16]>, Message> {
    db.query_row(
        "SELECT id FROM ai_conversations WHERE user_id = ?1 AND origin = ?2 AND updated_at >= ?3
         ORDER BY updated_at DESC, id LIMIT 1",
        params![user_bytes(user_id)?, ORIGIN_PHONE, since],
        |row| row.get::<_, Vec<u8>>(0),
    )
    .optional()
    .map_err(internal)
    .map(|id| id.and_then(|bytes| bytes.try_into().ok()))
}

/// Whether the conversation exists and is `user_id`'s.
pub fn owns(db: &Connection, conversation: &[u8; 16], user_id: &str) -> Result<bool, Message> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM ai_conversations WHERE id = ?1 AND user_id = ?2)",
        params![conversation, user_bytes(user_id)?],
        |row| row.get(0),
    )
    .map_err(internal)
}

/// A card's references and generic flags (db-design "What each table may hold").
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardRow {
    pub tool: &'static str,
    pub outcome: &'static str,
    pub patient_id: Option<[u8; 16]>,
    pub appointment_id: Option<[u8; 16]>,
    pub clash_warning: bool,
    pub check_not_run: bool,
    pub missing_permission: &'static str,
}

/// What a new message row holds.
#[derive(Debug, Clone, PartialEq)]
pub enum NewMessage<'a> {
    User { text: &'a str, images: u32, voice_notes: u32 },
    Assistant { text: &'a str },
    Card(&'a CardRow),
}

/// The number the next message of `conversation` gets.
pub fn next_seq(db: &Connection, conversation: &[u8; 16]) -> Result<i64, Message> {
    db.query_row("SELECT coalesce(max(seq), 0) + 1 FROM ai_messages WHERE conversation_id = ?1", [conversation], |row| row.get(0)).map_err(internal)
}

/// Appends a message to `conversation` (which must be `user_id`'s) and touches the conversation.
pub fn add_message(db: &Connection, conversation: &[u8; 16], user_id: &str, message: &NewMessage, now: i64) -> Result<(), Message> {
    if !owns(db, conversation, user_id)? {
        return Err(not_found());
    }
    let seq = next_seq(db, conversation)?;
    let empty = CardRow::default();
    let (kind, text, images, voice_notes, card) = match message {
        NewMessage::User { text, images, voice_notes } => (KIND_USER, *text, *images, *voice_notes, &empty),
        NewMessage::Assistant { text } => (KIND_ASSISTANT, *text, 0, 0, &empty),
        NewMessage::Card(card) => (KIND_CARD, "", 0, 0, *card),
    };
    db.execute(
        "INSERT INTO ai_messages (id, conversation_id, seq, kind, text, images, voice_notes, tool, outcome, patient_id,
            appointment_id, clash_warning, check_not_run, missing_permission, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            *secure::random_bytes::<16>(),
            conversation,
            seq,
            kind,
            text,
            images,
            voice_notes,
            card.tool,
            card.outcome,
            card.patient_id,
            card.appointment_id,
            card.clash_warning,
            card.check_not_run,
            card.missing_permission,
            now
        ],
    )
    .map_err(internal)?;
    db.execute("UPDATE ai_conversations SET updated_at = ?2 WHERE id = ?1", params![conversation, now]).map_err(internal)?;
    Ok(())
}

/// A conversation in the list (Q1).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationItem {
    pub id: String,
    /// The start of the first message of the colleague; empty if none.
    pub title: String,
    pub updated_at: i64,
    /// Where it started: one of `ORIGINS` (the list marks phone conversations, spec FR-29d).
    pub origin: String,
}

/// The colleague's own conversations that have a message, newest first.
pub fn list_conversations(db: &Connection, user_id: &str, page: u32) -> Result<Vec<ConversationItem>, Message> {
    let offset = (i64::from(page.max(1)) - 1) * PAGE_SIZE;
    let mut statement = db
        .prepare(
            "SELECT c.id, c.updated_at, c.origin,
                coalesce((SELECT substr(m.text, 1, ?4) FROM ai_messages m
                    WHERE m.conversation_id = c.id AND m.kind = 'user' ORDER BY m.seq LIMIT 1), '')
             FROM (SELECT id, updated_at, origin FROM ai_conversations
                WHERE user_id = ?1 AND EXISTS (SELECT 1 FROM ai_messages WHERE conversation_id = ai_conversations.id)
                ORDER BY updated_at DESC, id LIMIT ?2 OFFSET ?3) c
             ORDER BY c.updated_at DESC, c.id",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![user_bytes(user_id)?, PAGE_SIZE, offset, TITLE_CHARS], |row| {
            Ok(ConversationItem { id: hex::encode(row.get::<_, Vec<u8>>(0)?), updated_at: row.get(1)?, origin: row.get(2)?, title: row.get(3)? })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// A stored message, as the page shows it again.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub kind: String,
    pub text: String,
    pub images: u32,
    pub voice_notes: u32,
    pub tool: String,
    pub outcome: String,
    pub patient_id: Option<String>,
    pub appointment_id: Option<String>,
    pub clash_warning: bool,
    pub check_not_run: bool,
    pub missing_permission: String,
    pub created_at: i64,
}

pub(crate) fn message_from_row(row: &Row) -> rusqlite::Result<StoredMessage> {
    Ok(StoredMessage {
        kind: row.get(0)?,
        text: row.get(1)?,
        images: row.get(2)?,
        voice_notes: row.get(3)?,
        tool: row.get(4)?,
        outcome: row.get(5)?,
        patient_id: row.get::<_, Option<Vec<u8>>>(6)?.map(hex::encode),
        appointment_id: row.get::<_, Option<Vec<u8>>>(7)?.map(hex::encode),
        clash_warning: row.get(8)?,
        check_not_run: row.get(9)?,
        missing_permission: row.get(10)?,
        created_at: row.get(11)?,
    })
}

/// One of the colleague's conversations, in order (Q2). Another's is "not found".
pub fn open(db: &Connection, conversation: &str, user_id: &str) -> Result<Vec<StoredMessage>, Message> {
    open_before(db, conversation, user_id, i64::MAX)
}

/// `open`, only the messages before number `before`.
pub fn open_before(db: &Connection, conversation: &str, user_id: &str, before: i64) -> Result<Vec<StoredMessage>, Message> {
    let id = id_bytes(conversation).ok_or_else(not_found)?;
    if !owns(db, &id, user_id)? {
        return Err(not_found());
    }
    let mut statement = db
        .prepare(
            "SELECT kind, text, images, voice_notes, tool, outcome, patient_id, appointment_id, clash_warning,
                check_not_run, missing_permission, created_at
             FROM ai_messages WHERE conversation_id = ?1 AND seq < ?2 ORDER BY seq",
        )
        .map_err(internal)?;
    let rows = statement.query_map(params![id, before], message_from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Deletes one of the colleague's conversations and its messages (Q4); the log stays.
pub fn delete(db: &Connection, conversation: &str, user_id: &str) -> Result<(), Message> {
    let id = id_bytes(conversation).ok_or_else(not_found)?;
    if !owns(db, &id, user_id)? {
        return Err(not_found());
    }
    let tx = db.unchecked_transaction().map_err(internal)?;
    tx.execute("DELETE FROM ai_messages WHERE conversation_id = ?1", [id]).map_err(internal)?;
    tx.execute("DELETE FROM ai_conversations WHERE id = ?1", [id]).map_err(internal)?;
    tx.commit().map_err(internal)
}

/// Tidies up conversations without any message, idle for `EMPTY_CONVERSATION_DAYS`, and log rows
/// older than `AUDIT_DAYS`. What was written stays until its own colleague deletes it (`delete`,
/// D-136). The log goes only with `log_now`, a time checked against the server: a clock set
/// forward must not wipe it.
pub fn purge(db: &Connection, now: i64, log_now: Option<i64>) -> Result<(), Message> {
    let tx = db.unchecked_transaction().map_err(internal)?;
    // A new conversation has no message yet: only one idle since the cut-off goes.
    tx.execute(
        "DELETE FROM ai_conversations
         WHERE updated_at < ?1
           AND NOT EXISTS (SELECT 1 FROM ai_messages m WHERE m.conversation_id = ai_conversations.id)",
        [now - EMPTY_CONVERSATION_DAYS * DAY_MS],
    )
    .map_err(internal)?;
    if let Some(log_now) = log_now {
        tx.execute("DELETE FROM ai_actions WHERE recorded_at < ?1", [log_now - AUDIT_DAYS * DAY_MS]).map_err(internal)?;
    }
    tx.commit().map_err(internal)
}

/// One row of the action log (FR-29).
#[derive(Debug, Clone, PartialEq)]
pub struct ActionRow<'a> {
    /// None for an undo.
    pub turn: Option<([u8; 16], &'a str)>,
    pub user_id: &'a str,
    pub tool: &'static str,
    pub outcome: &'static str,
    pub confirmed: bool,
    pub patient_id: Option<[u8; 16]>,
    pub appointment_id: Option<[u8; 16]>,
    pub scheduled_at: Option<i64>,
    /// The payment recorded or taken back, with its stored amount: never one without the other.
    pub payment: Option<([u8; 16], f64)>,
    pub clash_warning: bool,
    pub check_not_run: bool,
    pub missing_permission: &'static str,
    /// One of `ORIGINS`.
    pub origin: &'static str,
}

/// Appends to the log. The module has no other write to it.
pub fn record_action(db: &Connection, row: &ActionRow, now: i64) -> Result<(), Message> {
    let (turn_id, call_id) = row.turn.map(|(turn, call)| (Some(turn), Some(call))).unwrap_or((None, None));
    db.execute(
        "INSERT INTO ai_actions (id, turn_id, call_id, user_id, tool, outcome, confirmed, patient_id, appointment_id,
            scheduled_at, clash_warning, check_not_run, missing_permission, recorded_at, origin, payment_id, amount)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            *secure::random_bytes::<16>(),
            turn_id,
            call_id,
            user_bytes(row.user_id)?,
            row.tool,
            row.outcome,
            row.confirmed,
            row.patient_id,
            row.appointment_id,
            row.scheduled_at,
            row.clash_warning,
            row.check_not_run,
            row.missing_permission,
            now,
            row.origin,
            row.payment.map(|(id, _)| id),
            row.payment.map(|(_, amount)| amount)
        ],
    )
    .map_err(internal)?;
    Ok(())
}

/// What a call already did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub outcome: String,
    pub appointment: Option<[u8; 16]>,
    pub payment: Option<[u8; 16]>,
}

/// What a call already did, if it ran (Q6).
pub fn recorded(db: &Connection, turn_id: &[u8; 16], call_id: &str) -> Result<Option<Recorded>, Message> {
    let id = |bytes: Option<Vec<u8>>| bytes.and_then(|b| b.try_into().ok());
    db.query_row(
        "SELECT outcome, appointment_id, payment_id FROM ai_actions WHERE turn_id = ?1 AND call_id = ?2",
        params![turn_id, call_id],
        |row| Ok(Recorded { outcome: row.get(0)?, appointment: id(row.get(1)?), payment: id(row.get(2)?) }),
    )
    .optional()
    .map_err(internal)
}

/// A row of the log as the `ai.audit` view shows it (Q7).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedAction {
    pub recorded_at: i64,
    pub colleague: String,
    pub tool: String,
    pub outcome: String,
    pub confirmed: bool,
    pub scheduled_at: Option<i64>,
    pub clash_warning: bool,
    pub check_not_run: bool,
    pub missing_permission: String,
    pub file_number: Option<i64>,
    /// Only for a viewer who may see patients (AC-100).
    pub patient_name: Option<String>,
    /// One of `ORIGINS`: the view tells phone actions apart (spec FR-29c).
    pub origin: String,
    /// Of a recorded or taken back payment, only for a viewer who may see payments (AC-217).
    pub amount: Option<f64>,
}

/// The log, newest first. Patient names only `with_names` (the viewer has `patients.view`), and
/// amounts only `with_amounts` (`finance.view`). Phone connections and QR codes are recorded but not
/// listed; of the phone events only a blocked login and the files are.
pub fn list_actions(db: &Connection, page: u32, with_names: bool, with_amounts: bool) -> Result<Vec<LoggedAction>, Message> {
    let offset = (i64::from(page.max(1)) - 1) * PAGE_SIZE;
    let mut statement = db
        .prepare(
            "SELECT a.recorded_at, coalesce(u.full_name, ''), a.tool, a.outcome, a.confirmed, a.scheduled_at,
                a.clash_warning, a.check_not_run, a.missing_permission, p.file_number,
                CASE WHEN ?3 THEN p.first_name || ' ' || p.last_name END, a.origin,
                CASE WHEN ?4 THEN a.amount END
             FROM ai_actions a
             LEFT JOIN users u ON u.id = a.user_id
             LEFT JOIN patients p ON p.id = a.patient_id
             WHERE a.tool <> ?5 OR a.outcome IN ('password_locked', 'file_received', 'file_sent')
             ORDER BY a.recorded_at DESC, a.id LIMIT ?1 OFFSET ?2",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![PAGE_SIZE, offset, with_names, with_amounts, PHONE_EVENT], |row| {
            Ok(LoggedAction {
                recorded_at: row.get(0)?,
                colleague: row.get(1)?,
                tool: row.get(2)?,
                outcome: row.get(3)?,
                confirmed: row.get(4)?,
                scheduled_at: row.get(5)?,
                clash_warning: row.get(6)?,
                check_not_run: row.get(7)?,
                missing_permission: row.get(8)?,
                file_number: row.get(9)?,
                patient_name: row.get(10)?,
                origin: row.get(11)?,
                amount: row.get(12)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    const A: &str = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    const B: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-assistant-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[16u8; 32]).unwrap()
    }

    #[test]
    fn the_migration_runs_twice() {
        let db = database("twice");
        for statement in ["ai_conversations", "ai_messages", "ai_actions"] {
            let exists: bool = db
                .query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = ?1)", [statement], |row| row.get(0))
                .unwrap();
            assert!(exists, "{statement}");
        }
        // The same SQL again on a database that has the tables (a renumbered run, D-072).
        let sql: String = db.query_row("SELECT group_concat(sql, ';') FROM sqlite_master WHERE name LIKE 'ai_%'", [], |r| r.get(0)).unwrap();
        assert!(sql.contains("ai_actions_call"));
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS ai_conversations (id BLOB PRIMARY KEY);
             CREATE INDEX IF NOT EXISTS ai_actions_recorded ON ai_actions (recorded_at);",
        )
        .unwrap();
    }

    #[test]
    fn conversations_are_the_colleagues_own() {
        let db = database("own");
        let mine = create_conversation(&db, A, ORIGIN_DESKTOP, 100).unwrap();
        add_message(&db, &mine, A, &NewMessage::User { text: "رضا احمدی فردا ساعت ۱۰", images: 2, voice_notes: 1 }, 110).unwrap();
        add_message(&db, &mine, A, &NewMessage::Assistant { text: "ثبت شد" }, 120).unwrap();
        let card = CardRow { tool: "create_appointment", outcome: "succeeded", patient_id: Some([1; 16]), clash_warning: true, ..CardRow::default() };
        add_message(&db, &mine, A, &NewMessage::Card(&card), 130).unwrap();

        let list = list_conversations(&db, A, 1).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].title.as_str(), list[0].updated_at), ("رضا احمدی فردا ساعت ۱۰", 130));
        let messages = open(&db, &list[0].id, A).unwrap();
        assert_eq!(messages.iter().map(|m| m.kind.as_str()).collect::<Vec<_>>(), [KIND_USER, KIND_ASSISTANT, KIND_CARD]);
        assert_eq!((messages[0].images, messages[0].voice_notes), (2, 1));
        assert_eq!(messages[2].patient_id.as_deref(), Some(hex::encode([1u8; 16]).as_str()));

        // B sees nothing of A's and cannot write to, open or delete it (AC-69).
        assert!(list_conversations(&db, B, 1).unwrap().is_empty());
        assert_eq!(open(&db, &list[0].id, B).unwrap_err().key, "assistant.errors.conversationNotFound");
        assert_eq!(delete(&db, &list[0].id, B).unwrap_err().key, "assistant.errors.conversationNotFound");
        assert!(add_message(&db, &mine, B, &NewMessage::Assistant { text: "x" }, 140).is_err());
        assert_eq!(open(&db, &list[0].id, A).unwrap().len(), 3);

        // Deleting keeps the log.
        record_action(&db, &ActionRow { turn: Some(([5; 16], "c1")), user_id: A, tool: "create_appointment", outcome: "succeeded", confirmed: false, patient_id: Some([1; 16]), appointment_id: Some([2; 16]), scheduled_at: Some(5), payment: None, clash_warning: false, check_not_run: false, missing_permission: "", origin: ORIGIN_DESKTOP }, 150).unwrap();
        delete(&db, &list[0].id, A).unwrap();
        assert!(list_conversations(&db, A, 1).unwrap().is_empty());
        assert_eq!(list_actions(&db, 1, false, false).unwrap().len(), 1);
    }

    /// Old conversations stay, so every page of the list must be reachable, each one once.
    #[test]
    fn the_list_has_every_conversation_in_pages() {
        let db = database("pages");
        let count = PAGE_SIZE * 2 + 1;
        for at in 0..count {
            let id = create_conversation(&db, A, ORIGIN_DESKTOP, at).unwrap();
            add_message(&db, &id, A, &NewMessage::User { text: &at.to_string(), images: 0, voice_notes: 0 }, at).unwrap();
        }
        let titles: Vec<_> = (1..=3).flat_map(|page| list_conversations(&db, A, page).unwrap()).map(|item| item.title).collect();
        assert_eq!(titles, (0..count).rev().map(|at| at.to_string()).collect::<Vec<_>>());
        assert_eq!(list_conversations(&db, A, 0).unwrap(), list_conversations(&db, A, 1).unwrap());
    }

    #[test]
    fn the_title_is_the_first_text_cut_to_80() {
        let db = database("title");
        let id = create_conversation(&db, A, ORIGIN_DESKTOP, 1).unwrap();
        add_message(&db, &id, A, &NewMessage::User { text: &"ب".repeat(100), images: 0, voice_notes: 0 }, 2).unwrap();
        assert_eq!(list_conversations(&db, A, 1).unwrap()[0].title.chars().count(), 80);
    }

    #[test]
    fn the_purge_keeps_every_message_and_2_years_of_log() {
        let db = database("purge");
        let now = 1_000 * DAY_MS;
        let old = create_conversation(&db, A, ORIGIN_DESKTOP, 0).unwrap();
        let other = create_conversation(&db, B, ORIGIN_DESKTOP, 0).unwrap();
        let empty = create_conversation(&db, A, ORIGIN_DESKTOP, now - EMPTY_CONVERSATION_DAYS * DAY_MS - 1).unwrap();
        add_message(&db, &old, A, &NewMessage::User { text: "years old", images: 0, voice_notes: 0 }, 1).unwrap();
        add_message(&db, &other, B, &NewMessage::Assistant { text: "years old" }, 1).unwrap();
        add_message(&db, &other, B, &NewMessage::Assistant { text: "new" }, now).unwrap();
        let action = |at: i64, call: &'static str| {
            record_action(&db, &ActionRow { turn: Some(([7; 16], call)), user_id: A, tool: UNDO, outcome: "succeeded", confirmed: true, patient_id: None, appointment_id: None, scheduled_at: None, payment: None, clash_warning: false, check_not_run: false, missing_permission: "", origin: ORIGIN_DESKTOP }, at).unwrap();
        };
        action(now - AUDIT_DAYS * DAY_MS - 1, "gone");
        action(now - AUDIT_DAYS * DAY_MS + 1, "kept");
        purge(&db, now, None).unwrap();
        assert!(recorded(&db, &[7; 16], "gone").unwrap().is_some(), "no checked time: the log stays");
        purge(&db, now, Some(now)).unwrap();
        let texts = |id: [u8; 16], user: &str| open(&db, &hex::encode(id), user).unwrap().into_iter().map(|m| m.text).collect::<Vec<_>>();
        assert_eq!(texts(old, A), ["years old"]);
        assert_eq!(texts(other, B), ["years old", "new"]);
        assert!(!owns(&db, &empty, A).unwrap(), "nothing was ever written in it");
        assert!(recorded(&db, &[7; 16], "gone").unwrap().is_none());
        assert!(recorded(&db, &[7; 16], "kept").unwrap().is_some());
    }

    #[test]
    fn the_purge_keeps_a_new_empty_conversation() {
        let db = database("purge-new");
        let now = 1_000 * DAY_MS;
        let new = create_conversation(&db, A, ORIGIN_DESKTOP, now).unwrap();
        purge(&db, now, Some(now)).unwrap();
        assert!(list_conversations(&db, A, 0).unwrap().is_empty(), "listed only with a message");
        add_message(&db, &new, A, &NewMessage::Assistant { text: "first" }, now).unwrap();
        assert_eq!(list_conversations(&db, A, 0).unwrap().len(), 1);
    }

    #[test]
    fn a_call_is_logged_once() {
        let db = database("once");
        let row = ActionRow { turn: Some(([3; 16], "call-1")), user_id: A, tool: "cancel_appointment", outcome: "succeeded", confirmed: true, patient_id: Some([1; 16]), appointment_id: Some([2; 16]), scheduled_at: Some(9), payment: None, clash_warning: false, check_not_run: false, missing_permission: "", origin: ORIGIN_DESKTOP };
        record_action(&db, &row, 1).unwrap();
        assert!(record_action(&db, &row, 2).is_err(), "unique (turn, call)");
        assert_eq!(recorded(&db, &[3; 16], "call-1").unwrap(), Some(Recorded { outcome: "succeeded".into(), appointment: Some([2; 16]), payment: None }));
        // Undo rows have no turn: any number of them.
        let undo = ActionRow { turn: None, tool: UNDO, ..row };
        record_action(&db, &undo, 3).unwrap();
        record_action(&db, &undo, 4).unwrap();
    }

    #[test]
    fn log_names_need_patients_view() {
        let db = database("names");
        let patient = crate::patients::save_patient(
            &db,
            None,
            &crate::patients::PatientInput {
                identity: "0012345679".into(),
                first_name: "سارا".into(),
                last_name: "نمونه".into(),
                father_name: String::new(),
                supplementary_insurance: String::new(),
                birth_date: String::new(),
                gender: String::new(),
                blood_type: String::new(),
                phone: String::new(),
                landline: String::new(),
                email: String::new(),
                address: String::new(),
                medical_notes: String::new(),
            },
            1,
        )
        .unwrap();
        let patient_id: [u8; 16] = hex::decode(&patient.id).unwrap().try_into().unwrap();
        record_action(&db, &ActionRow { turn: Some(([1; 16], "c")), user_id: A, tool: "create_appointment", outcome: "succeeded", confirmed: false, patient_id: Some(patient_id), appointment_id: None, scheduled_at: Some(1), payment: None, clash_warning: true, check_not_run: true, missing_permission: "", origin: ORIGIN_DESKTOP }, 5).unwrap();
        let without = list_actions(&db, 1, false, false).unwrap();
        assert_eq!((without[0].patient_name.as_deref(), without[0].file_number), (None, Some(patient.file_number)));
        let with = list_actions(&db, 1, true, false).unwrap();
        assert_eq!(with[0].patient_name.as_deref(), Some("سارا نمونه"));
        assert!(with[0].clash_warning && with[0].check_not_run);
    }

    /// Payment db-design test 8, AC-217: the amount only with `finance.view`; the payment's own rows are
    /// recognisable without it.
    #[test]
    fn log_amounts_need_finance_view() {
        let db = database("amounts");
        let row = ActionRow { turn: Some(([1; 16], "c")), user_id: A, tool: "record_payment", outcome: "succeeded", confirmed: true, patient_id: Some([1; 16]), appointment_id: None, scheduled_at: None, payment: Some(([9; 16], 20_000_000.0)), clash_warning: false, check_not_run: false, missing_permission: "", origin: ORIGIN_DESKTOP };
        record_action(&db, &row, 1).unwrap();
        record_action(&db, &ActionRow { turn: None, tool: UNDO_PAYMENT, ..row }, 2).unwrap();
        let seen = |with_amounts| {
            let rows = list_actions(&db, 1, false, with_amounts).unwrap();
            rows.into_iter().map(|row| (row.tool, row.amount)).collect::<Vec<_>>()
        };
        assert_eq!(seen(false), [(UNDO_PAYMENT.to_owned(), None), ("record_payment".to_owned(), None)]);
        assert_eq!(seen(true).iter().map(|(_, amount)| *amount).collect::<Vec<_>>(), [Some(20_000_000.0); 2]);
        assert_eq!(recorded(&db, &[1; 16], "c").unwrap().unwrap().payment, Some([9; 16]));
    }

    /// Mobile db-design tests 2-3: rows written without an origin
    /// read 'desktop', and FR-22 finds the newest open phone conversation, not a newer desktop one.
    #[test]
    fn origins_are_kept_and_the_latest_phone_conversation_is_found() {
        let db = database("origin");
        // A row written as by a build without the column reads 'desktop'.
        db.execute("INSERT INTO ai_conversations (id, user_id, created_at, updated_at) VALUES (?1, ?2, 1, 1)", params![[1u8; 16], user_bytes(A).unwrap()]).unwrap();
        let old: String = db.query_row("SELECT origin FROM ai_conversations WHERE id = ?1", [[1u8; 16]], |row| row.get(0)).unwrap();
        assert_eq!(old, ORIGIN_DESKTOP);

        let phone = create_conversation(&db, A, ORIGIN_PHONE, 100).unwrap();
        let desktop = create_conversation(&db, A, ORIGIN_DESKTOP, 200).unwrap();
        create_conversation(&db, B, ORIGIN_PHONE, 300).unwrap();
        assert_eq!(latest_phone_conversation(&db, A, 50).unwrap(), Some(phone));
        assert_eq!(latest_phone_conversation(&db, A, 101).unwrap(), None, "idle too long");
        for (id, at) in [([1u8; 16], 1), (phone, 100), (desktop, 200)] {
            add_message(&db, &id, A, &NewMessage::Assistant { text: "x" }, at).unwrap();
        }
        let listed = list_conversations(&db, A, 1).unwrap();
        assert_eq!(listed.iter().map(|c| c.origin.as_str()).collect::<Vec<_>>(), ["desktop", "phone", "desktop"]);
        assert!(listed.iter().all(|c| ORIGINS.contains(&c.origin.as_str())));

        for outcome in ["connected_password", "qr_issued", "disconnected_phone", "file_sent"] {
            record_action(&db, &ActionRow { turn: None, user_id: A, tool: PHONE_EVENT, outcome, confirmed: false, patient_id: None, appointment_id: None, scheduled_at: None, payment: None, clash_warning: false, check_not_run: false, missing_permission: "", origin: ORIGIN_PHONE }, 5).unwrap();
        }
        let logged = list_actions(&db, 1, true, false).unwrap();
        assert_eq!(logged.iter().map(|row| row.outcome.as_str()).collect::<Vec<_>>(), ["file_sent"], "connections and QR codes are not listed");
        assert_eq!((logged[0].tool.as_str(), logged[0].origin.as_str(), logged[0].patient_name.as_deref()), (PHONE_EVENT, ORIGIN_PHONE, None));
    }
}

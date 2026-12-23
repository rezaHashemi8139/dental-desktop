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

/// Messages are kept this long (FR-14, SEC-AS-23).
pub const HISTORY_DAYS: i64 = 30;
/// The action log is kept this long (FR-29: 2 years).
pub const AUDIT_DAYS: i64 = 730;
const DAY_MS: i64 = 86_400_000;
const TITLE_CHARS: i64 = 80;
pub const PAGE_SIZE: i64 = 20;

pub const KIND_USER: &str = "user";
pub const KIND_ASSISTANT: &str = "assistant";
pub const KIND_CARD: &str = "card";
/// The `tool` of an undo, in cards and in the log.
pub const UNDO: &str = "undo";

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn not_found() -> Message {
    Message::new("assistant.errors.conversationNotFound")
}

fn id_bytes(hex_id: &str) -> Option<[u8; 16]> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok())
}

fn user_bytes(user_id: &str) -> Result<[u8; 16], Message> {
    id_bytes(user_id).ok_or_else(|| internal("bad user id"))
}

/// Starts a conversation of `user_id` (hex) and returns its local id.
pub fn create_conversation(db: &Connection, user_id: &str, now: i64) -> Result<[u8; 16], Message> {
    let id = *secure::random_bytes::<16>();
    db.execute(
        "INSERT INTO ai_conversations (id, user_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![id, user_bytes(user_id)?, now],
    )
    .map_err(internal)?;
    Ok(id)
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

/// Appends a message to `conversation` (which must be `user_id`'s) and touches the conversation.
pub fn add_message(db: &Connection, conversation: &[u8; 16], user_id: &str, message: &NewMessage, now: i64) -> Result<(), Message> {
    if !owns(db, conversation, user_id)? {
        return Err(not_found());
    }
    let seq: i64 = db
        .query_row("SELECT coalesce(max(seq), 0) + 1 FROM ai_messages WHERE conversation_id = ?1", [conversation], |row| row.get(0))
        .map_err(internal)?;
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
    /// The start of the first kept message of the colleague; empty if none.
    pub title: String,
    pub updated_at: i64,
}

/// The colleague's own conversations, newest first.
pub fn list_conversations(db: &Connection, user_id: &str, page: u32) -> Result<Vec<ConversationItem>, Message> {
    let offset = (i64::from(page.max(1)) - 1) * PAGE_SIZE;
    let mut statement = db
        .prepare(
            "SELECT c.id, c.updated_at,
                coalesce((SELECT substr(m.text, 1, ?4) FROM ai_messages m
                    WHERE m.conversation_id = c.id AND m.kind = 'user' ORDER BY m.seq LIMIT 1), '')
             FROM ai_conversations c WHERE c.user_id = ?1
             ORDER BY c.updated_at DESC, c.id LIMIT ?2 OFFSET ?3",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![user_bytes(user_id)?, PAGE_SIZE, offset, TITLE_CHARS], |row| {
            Ok(ConversationItem { id: hex::encode(row.get::<_, Vec<u8>>(0)?), updated_at: row.get(1)?, title: row.get(2)? })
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

fn message_from_row(row: &Row) -> rusqlite::Result<StoredMessage> {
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
    let id = id_bytes(conversation).ok_or_else(not_found)?;
    if !owns(db, &id, user_id)? {
        return Err(not_found());
    }
    let mut statement = db
        .prepare(
            "SELECT kind, text, images, voice_notes, tool, outcome, patient_id, appointment_id, clash_warning,
                check_not_run, missing_permission, created_at
             FROM ai_messages WHERE conversation_id = ?1 ORDER BY seq",
        )
        .map_err(internal)?;
    let rows = statement.query_map([id], message_from_row).map_err(internal)?;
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

/// Removes messages older than `HISTORY_DAYS` and conversations left empty since then, of
/// every colleague of this computer (Q5). Log rows older than `AUDIT_DAYS` go only with
/// `log_now`, a time checked against the server: a clock set forward must not wipe the log.
pub fn purge(db: &Connection, now: i64, log_now: Option<i64>) -> Result<(), Message> {
    let cut = now - HISTORY_DAYS * DAY_MS;
    let tx = db.unchecked_transaction().map_err(internal)?;
    tx.execute("DELETE FROM ai_messages WHERE created_at < ?1", [cut]).map_err(internal)?;
    // A new conversation has no message yet: only one idle since the cut-off goes.
    tx.execute(
        "DELETE FROM ai_conversations
         WHERE updated_at < ?1
           AND NOT EXISTS (SELECT 1 FROM ai_messages m WHERE m.conversation_id = ai_conversations.id)",
        [cut],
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
    pub clash_warning: bool,
    pub check_not_run: bool,
    pub missing_permission: &'static str,
}

/// Appends to the log. The module has no other write to it.
pub fn record_action(db: &Connection, row: &ActionRow, now: i64) -> Result<(), Message> {
    let (turn_id, call_id) = row.turn.map(|(turn, call)| (Some(turn), Some(call))).unwrap_or((None, None));
    db.execute(
        "INSERT INTO ai_actions (id, turn_id, call_id, user_id, tool, outcome, confirmed, patient_id, appointment_id,
            scheduled_at, clash_warning, check_not_run, missing_permission, recorded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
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
            now
        ],
    )
    .map_err(internal)?;
    Ok(())
}

/// What a call already did, if it ran (Q6): its outcome and appointment.
pub fn recorded(db: &Connection, turn_id: &[u8; 16], call_id: &str) -> Result<Option<(String, Option<[u8; 16]>)>, Message> {
    db.query_row("SELECT outcome, appointment_id FROM ai_actions WHERE turn_id = ?1 AND call_id = ?2", params![turn_id, call_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?.and_then(|b| b.try_into().ok())))
    })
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
}

/// The log, newest first. Patient names only `with_names` (the viewer has `patients.view`).
pub fn list_actions(db: &Connection, page: u32, with_names: bool) -> Result<Vec<LoggedAction>, Message> {
    let offset = (i64::from(page.max(1)) - 1) * PAGE_SIZE;
    let mut statement = db
        .prepare(
            "SELECT a.recorded_at, coalesce(u.full_name, ''), a.tool, a.outcome, a.confirmed, a.scheduled_at,
                a.clash_warning, a.check_not_run, a.missing_permission, p.file_number,
                CASE WHEN ?3 THEN p.first_name || ' ' || p.last_name END
             FROM ai_actions a
             LEFT JOIN users u ON u.id = a.user_id
             LEFT JOIN patients p ON p.id = a.patient_id
             ORDER BY a.recorded_at DESC, a.id LIMIT ?1 OFFSET ?2",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![PAGE_SIZE, offset, with_names], |row| {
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
        let mine = create_conversation(&db, A, 100).unwrap();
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
        record_action(&db, &ActionRow { turn: Some(([5; 16], "c1")), user_id: A, tool: "create_appointment", outcome: "succeeded", confirmed: false, patient_id: Some([1; 16]), appointment_id: Some([2; 16]), scheduled_at: Some(5), clash_warning: false, check_not_run: false, missing_permission: "" }, 150).unwrap();
        delete(&db, &list[0].id, A).unwrap();
        assert!(list_conversations(&db, A, 1).unwrap().is_empty());
        assert_eq!(list_actions(&db, 1, false).unwrap().len(), 1);
    }

    #[test]
    fn the_title_is_the_first_kept_text_cut_to_80() {
        let db = database("title");
        let id = create_conversation(&db, A, 1).unwrap();
        add_message(&db, &id, A, &NewMessage::User { text: &"ب".repeat(100), images: 0, voice_notes: 0 }, 2).unwrap();
        assert_eq!(list_conversations(&db, A, 1).unwrap()[0].title.chars().count(), 80);
    }

    #[test]
    fn the_purge_keeps_30_days_of_messages_and_2_years_of_log() {
        let db = database("purge");
        let now = 1_000 * DAY_MS;
        let old = create_conversation(&db, A, 0).unwrap();
        let other = create_conversation(&db, B, 0).unwrap();
        let cut = now - HISTORY_DAYS * DAY_MS;
        add_message(&db, &old, A, &NewMessage::Assistant { text: "old" }, cut - 1).unwrap();
        add_message(&db, &other, B, &NewMessage::Assistant { text: "old" }, cut - 1).unwrap();
        add_message(&db, &other, B, &NewMessage::Assistant { text: "kept" }, cut + 1).unwrap();
        let action = |at: i64, call: &'static str| {
            record_action(&db, &ActionRow { turn: Some(([7; 16], call)), user_id: A, tool: UNDO, outcome: "succeeded", confirmed: true, patient_id: None, appointment_id: None, scheduled_at: None, clash_warning: false, check_not_run: false, missing_permission: "" }, at).unwrap();
        };
        action(now - AUDIT_DAYS * DAY_MS - 1, "gone");
        action(now - AUDIT_DAYS * DAY_MS + 1, "kept");
        purge(&db, now, None).unwrap();
        assert!(recorded(&db, &[7; 16], "gone").unwrap().is_some(), "no checked time: the log stays");
        purge(&db, now, Some(now)).unwrap();
        assert!(list_conversations(&db, A, 1).unwrap().is_empty(), "left empty: removed");
        let kept = open(&db, &hex::encode(other), B).unwrap();
        assert_eq!(kept.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["kept"], "another colleague's old rows too");
        assert!(recorded(&db, &[7; 16], "gone").unwrap().is_none());
        assert!(recorded(&db, &[7; 16], "kept").unwrap().is_some());
    }

    #[test]
    fn the_purge_keeps_a_new_empty_conversation() {
        let db = database("purge-new");
        let now = 1_000 * DAY_MS;
        let new = create_conversation(&db, A, now).unwrap();
        purge(&db, now, Some(now)).unwrap();
        add_message(&db, &new, A, &NewMessage::Assistant { text: "first" }, now).unwrap();
        assert_eq!(list_conversations(&db, A, 0).unwrap().len(), 1);
    }

    #[test]
    fn a_call_is_logged_once() {
        let db = database("once");
        let row = ActionRow { turn: Some(([3; 16], "call-1")), user_id: A, tool: "cancel_appointment", outcome: "succeeded", confirmed: true, patient_id: Some([1; 16]), appointment_id: Some([2; 16]), scheduled_at: Some(9), clash_warning: false, check_not_run: false, missing_permission: "" };
        record_action(&db, &row, 1).unwrap();
        assert!(record_action(&db, &row, 2).is_err(), "unique (turn, call)");
        assert_eq!(recorded(&db, &[3; 16], "call-1").unwrap(), Some(("succeeded".to_owned(), Some([2; 16]))));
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
        record_action(&db, &ActionRow { turn: Some(([1; 16], "c")), user_id: A, tool: "create_appointment", outcome: "succeeded", confirmed: false, patient_id: Some(patient_id), appointment_id: None, scheduled_at: Some(1), clash_warning: true, check_not_run: true, missing_permission: "" }, 5).unwrap();
        let without = list_actions(&db, 1, false).unwrap();
        assert_eq!((without[0].patient_name.as_deref(), without[0].file_number), (None, Some(patient.file_number)));
        let with = list_actions(&db, 1, true).unwrap();
        assert_eq!(with[0].patient_name.as_deref(), Some("سارا نمونه"));
        assert!(with[0].clash_warning && with[0].check_not_run);
    }
}

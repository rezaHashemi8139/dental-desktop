//! The colleague's conversations as the phone reads them (mobile spec FR-32, FR-33): the list in pages, newest
//! first, and one conversation in parts, from its newest messages back to the first. The phone keeps none of it.

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::assistant_history::{id_bytes, internal, message_from_row, not_found, owns, user_bytes, StoredMessage, KIND_USER, TITLE_CHARS};
use crate::message::Message;
use crate::phone_channel::ListedAt;

/// Rows of the list in one answer, at most.
const PAGE: usize = 30;
/// Messages in one part, at most.
const MAX_MESSAGES: usize = 100;

/// A row of the list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub id: String,
    /// The start of the colleague's first message; empty if it had no text.
    pub title: String,
    pub updated_at: i64,
}

/// Messages in a row, oldest first.
#[derive(Clone, Serialize)]
pub struct Part {
    pub messages: Vec<StoredMessage>,
    /// The number of the first one (ai_messages.seq).
    pub from: i64,
    /// Whether there are earlier ones.
    pub more: bool,
}

/// The conversations of `user_id` that have a message, after `after` in the list, and whether more follow.
pub fn page(db: &Connection, user_id: &str, after: Option<&ListedAt>) -> Result<(Vec<Listed>, bool), Message> {
    let (updated_at, id) = match after {
        Some(after) => (after.updated_at, id_bytes(&after.id).ok_or_else(not_found)?.to_vec()),
        None => (i64::MAX, Vec::new()),
    };
    let mut statement = db
        .prepare(
            "SELECT c.id, c.updated_at,
                coalesce((SELECT substr(m.text, 1, ?5) FROM ai_messages m
                    WHERE m.conversation_id = c.id AND m.kind = ?6 ORDER BY m.seq LIMIT 1), '')
             FROM (SELECT id, updated_at FROM ai_conversations
                WHERE user_id = ?1 AND updated_at <= ?2 AND (updated_at < ?2 OR id > ?3)
                    AND EXISTS (SELECT 1 FROM ai_messages WHERE conversation_id = ai_conversations.id)
                ORDER BY updated_at DESC, id LIMIT ?4) c
             ORDER BY c.updated_at DESC, c.id",
        )
        .map_err(internal)?;
    let mut rows = statement
        .query_map(params![user_bytes(user_id)?, updated_at, id, PAGE as i64 + 1, TITLE_CHARS, KIND_USER], |row| {
            Ok(Listed { id: hex::encode(row.get::<_, Vec<u8>>(0)?), updated_at: row.get(1)?, title: row.get(2)? })
        })
        .map_err(internal)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(internal)?;
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    Ok((rows, more))
}

/// The newest messages before number `before` in a conversation of `user_id`: as many as fit `max_bytes`
/// as JSON, but one at least. Another colleague's conversation is "not found".
pub fn part(db: &Connection, conversation: &[u8; 16], user_id: &str, before: i64, max_bytes: usize) -> Result<Part, Message> {
    if !owns(db, conversation, user_id)? {
        return Err(not_found());
    }
    let mut statement = db
        .prepare(
            "SELECT kind, text, images, voice_notes, tool, outcome, patient_id, appointment_id, clash_warning,
                check_not_run, missing_permission, created_at, seq
             FROM ai_messages WHERE conversation_id = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![conversation, before, MAX_MESSAGES as i64 + 1], |row| Ok((message_from_row(row)?, row.get::<_, i64>(12)?)))
        .map_err(internal)?;
    let mut part = Part { messages: Vec::new(), from: before, more: false };
    let mut bytes = 0;
    for row in rows {
        let (message, seq) = row.map_err(internal)?;
        // The comma between two messages counts too.
        bytes += serde_json::to_vec(&message).map_or(0, |json| json.len() + 1);
        if part.messages.len() == MAX_MESSAGES || (bytes > max_bytes && !part.messages.is_empty()) {
            part.more = true;
            break;
        }
        part.messages.push(message);
        part.from = seq;
    }
    part.messages.reverse();
    Ok(part)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant_history::{add_message, create_conversation, NewMessage, ORIGIN_DESKTOP, ORIGIN_PHONE};
    use crate::localdb;

    const A: &str = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
    const B: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";
    const NO_LIMIT: usize = usize::MAX;

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-phone-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[16u8; 32]).unwrap()
    }

    fn say(db: &Connection, conversation: &[u8; 16], user: &str, text: &str, at: i64) {
        add_message(db, conversation, user, &NewMessage::User { text, images: 0, voice_notes: 0 }, at).unwrap();
    }

    /// AC-84: every conversation once, newest first, also when several have the same time; none of another
    /// colleague's and none without a message.
    #[test]
    fn the_list_reaches_every_conversation_once() {
        let db = database("list");
        for n in 0..75 {
            let origin = if n % 2 == 0 { ORIGIN_DESKTOP } else { ORIGIN_PHONE };
            let id = create_conversation(&db, A, origin, 1).unwrap();
            say(&db, &id, A, &format!("{n}"), 1_000 + n / 5);
        }
        create_conversation(&db, A, ORIGIN_PHONE, 5_000).unwrap();
        let other = create_conversation(&db, B, ORIGIN_PHONE, 1).unwrap();
        say(&db, &other, B, "B", 9_000);

        let mut read: Vec<Listed> = Vec::new();
        loop {
            let after = read.last().map(|last| ListedAt { updated_at: last.updated_at, id: last.id.clone() });
            let (rows, more) = page(&db, A, after.as_ref()).unwrap();
            read.extend(rows);
            if !more {
                break;
            }
        }
        assert!(read.is_sorted_by_key(|row| -row.updated_at));
        let mut titles: Vec<u32> = read.iter().map(|row| row.title.parse().unwrap()).collect();
        titles.sort_unstable();
        assert_eq!(titles, (0..75).collect::<Vec<_>>());
        assert!(page(&db, A, Some(&ListedAt { updated_at: 1, id: "x".into() })).is_err());
    }

    /// AC-86: 250 messages from the last to the very first, in order, with no gap or repeat.
    #[test]
    fn a_conversation_is_read_to_its_first_message() {
        let db = database("parts");
        let id = create_conversation(&db, A, ORIGIN_DESKTOP, 1).unwrap();
        for n in 0..250 {
            say(&db, &id, A, &n.to_string(), n);
        }
        let (mut texts, mut before) = (Vec::new(), i64::MAX);
        loop {
            let part = part(&db, &id, A, before, NO_LIMIT).unwrap();
            before = part.from;
            texts.splice(0..0, part.messages.into_iter().map(|message| message.text));
            if !part.more {
                break;
            }
        }
        assert_eq!(texts, (0..250).map(|n| n.to_string()).collect::<Vec<_>>());
        assert!(part(&db, &id, A, before, NO_LIMIT).unwrap().messages.is_empty());
        assert_eq!(part(&db, &id, B, i64::MAX, NO_LIMIT).err().unwrap().key, "assistant.errors.conversationNotFound");
    }

    /// SEC N-5: a part never outgrows its bytes, but always goes on.
    #[test]
    fn a_part_is_cut_by_size() {
        let db = database("size");
        let id = create_conversation(&db, A, ORIGIN_DESKTOP, 1).unwrap();
        for n in 0..5 {
            add_message(&db, &id, A, &NewMessage::Assistant { text: &format!("{n} {}", "ب".repeat(5_000)) }, n).unwrap();
        }
        let two = part(&db, &id, A, i64::MAX, 25_000).unwrap();
        assert_eq!((two.messages.len(), two.from, two.more), (2, 4, true));
        assert!(serde_json::to_vec(&two.messages).unwrap().len() <= 25_000);
        let one = part(&db, &id, A, 2, 10).unwrap();
        assert_eq!((one.messages.len(), one.from, one.more), (1, 1, false));
    }
}

//! Messages and files between colleagues on the local network (lan.rs), one to one.
//!
//! Each colleague has their own copy of what they sent and received (`lan_messages`), in the database
//! of the computer they were logged in on: never synced, sent to the server or shared (lan_sync.rs).
//! It stays until they delete the conversation there.
//!
//! A file is a message with its name and size. Its content stays where it is until the receiver chose
//! where to save it (lan_files.rs), and can be fetched as long as the sender is online on the computer
//! they sent it from and the file is still there.

use std::fs::File;
use std::path::{Path, PathBuf};

use phone_protocol::files::is_program;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::lan_files::FileView;
use crate::message::Message;
use crate::phone_files::clean_name;
use crate::proto::PeerCertificate;
use crate::secure;

/// Tells the frontend that its conversations or messages changed.
pub const EVENT: &str = "lan-chat";
/// How a file on its way stands (`FileView`).
pub const FILE_EVENT: &str = "lan-chat-file";
const MAX_TEXT_CHARS: usize = 4000;
const MEGABYTE: u64 = 1024 * 1024;
const MAX_FILE_MEGABYTES: u64 = 500;
/// The most characters of the latest message in the list of conversations.
const PREVIEW_CHARS: i64 = 100;

const PROGRAM: &str = "mobile.files.program";
const UNREADABLE: &str = "mobile.files.unreadable";

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// A user or message id as the frontend and the channel write it.
pub fn id_bytes(id: &str) -> Result<Vec<u8>, Message> {
    hex::decode(id).ok().filter(|bytes| bytes.len() == 16).ok_or_else(|| internal("invalid id"))
}

/// A message on its way between two computers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    /// 16 random bytes in hex, the same in both colleagues' copies.
    pub id: String,
    /// Empty for a file.
    pub text: String,
    pub file: Option<FileInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
}

impl Sent {
    fn new(text: String, file: Option<FileInfo>) -> Self {
        Self { id: hex::encode(*secure::random_bytes::<16>()), text, file }
    }

    /// The text as typed.
    pub fn text(text: &str) -> Result<Self, Message> {
        let message = Self::new(text.trim().to_owned(), None);
        message.check()?;
        Ok(message)
    }

    /// The file at `path`, which stays there.
    pub fn file(path: &Path) -> Result<Self, Message> {
        let unreadable = |_| Message::new(UNREADABLE);
        let name = path.file_name().ok_or_else(|| Message::new(UNREADABLE))?.to_string_lossy().into_owned();
        let about = File::open(path).and_then(|file| file.metadata()).map_err(unreadable)?;
        let message = Self::new(String::new(), Some(FileInfo { name, size: about.len() }));
        message.check()?;
        Ok(message)
    }

    /// Whether it may be sent and taken: checked on both sides.
    fn check(&self) -> Result<(), Message> {
        match &self.file {
            Some(file) if is_program(&file.name) => Err(Message::new(PROGRAM)),
            Some(file) if file.size > MAX_FILE_MEGABYTES * MEGABYTE => {
                Err(Message::new("messages.errors.fileTooLarge").with("max", MAX_FILE_MEGABYTES))
            }
            Some(_) => Ok(()),
            None if self.text.trim().is_empty() => Err(internal("empty message")),
            None if self.text.chars().count() > MAX_TEXT_CHARS => {
                Err(Message::new("messages.errors.tooLong").with("max", MAX_TEXT_CHARS))
            }
            None => Ok(()),
        }
    }
}

/// What the LAN service needs from the app. `owner`: the user the service runs as. Never called while it
/// holds a lock, except `show_file`, which must not wait for the session's lock.
pub trait Host: Send + Sync {
    /// Stores a message from `from`; false if it could not be.
    fn received(&self, owner: &[u8], from: &PeerCertificate, message: Sent) -> bool;
    /// The content of the file that `owner` sent `to` as `message`, and its size; None if it is not there any more.
    fn file_to_send(&self, owner: &[u8], to: &PeerCertificate, message: &str) -> Option<(File, u64)>;
    /// The file of `message` was saved as `path`.
    fn file_saved(&self, owner: &[u8], message: &str, path: &Path);
    fn show_file(&self, file: FileView);
}

/// Keeps `owner`'s copy of a message they sent (the file from `path`) to `peer`.
pub fn store_sent(db: &Connection, owner: &[u8], peer: &PeerCertificate, message: &Sent, path: Option<&Path>, now: i64) -> Result<(), Message> {
    insert(db, owner, peer, message, true, path, now)
}

/// Keeps `owner`'s copy of a message that came from `peer`, unread.
pub fn store_received(db: &Connection, owner: &[u8], peer: &PeerCertificate, mut message: Sent, now: i64) -> Result<(), Message> {
    if let Some(file) = &mut message.file {
        file.name = clean_name(&file.name);
        message.text.clear();
    }
    message.check()?;
    insert(db, owner, peer, &message, false, None, now)
}

fn insert(
    db: &Connection,
    owner: &[u8],
    peer: &PeerCertificate,
    message: &Sent,
    outgoing: bool,
    path: Option<&Path>,
    now: i64,
) -> Result<(), Message> {
    // The same message again (its answer got lost) changes nothing.
    db.execute(
        "INSERT OR IGNORE INTO lan_messages (owner_id, id, colleague_id, colleague_name, installation_id, outgoing, unread, text,
            file_name, file_size, file_path, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            owner,
            id_bytes(&message.id)?,
            peer.user_id,
            peer.full_name,
            peer.installation_id,
            outgoing,
            !outgoing,
            message.text,
            message.file.as_ref().map(|file| &file.name),
            message.file.as_ref().map(|file| file.size as i64),
            path.map(|path| path.to_string_lossy()),
            now
        ],
    )
    .map_err(internal)?;
    Ok(())
}

/// A conversation in the user's list (src/lib/lan-chat.ts).
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub user_id: String,
    pub full_name: String,
    /// The beginning of the latest message, or its file's name.
    pub preview: String,
    pub is_file: bool,
    pub outgoing: bool,
    /// Unix milliseconds.
    pub at: i64,
    pub unread: i64,
}

/// `owner`'s conversations, the one with the latest message first.
pub fn conversations(db: &Connection, owner: &[u8]) -> Result<Vec<Conversation>, Message> {
    // SQLite takes the other columns from the row that has the max().
    let mut statement = db
        .prepare_cached(
            "SELECT colleague_id, colleague_name, coalesce(file_name, substr(text, 1, ?2)), file_name IS NOT NULL, outgoing, max(at), sum(unread)
             FROM lan_messages WHERE owner_id = ?1 GROUP BY colleague_id ORDER BY max(at) DESC",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![owner, PREVIEW_CHARS], |row| {
            Ok(Conversation {
                user_id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                full_name: row.get(1)?,
                preview: row.get(2)?,
                is_file: row.get(3)?,
                outgoing: row.get(4)?,
                at: row.get(5)?,
                unread: row.get(6)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// A message as the page shows it.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub outgoing: bool,
    pub text: String,
    pub file: Option<ShownFile>,
    /// Unix milliseconds, by this computer's clock.
    pub at: i64,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownFile {
    pub name: String,
    pub size: i64,
    /// Whether this computer knows where it is: sent from here, or received and saved.
    pub here: bool,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPage {
    /// Oldest first.
    pub messages: Vec<ChatMessage>,
    /// Whether there are messages before these.
    pub older: bool,
}

/// The latest `limit` messages between `owner` and `colleague`.
pub fn messages(db: &Connection, owner: &[u8], colleague: &[u8], limit: u32) -> Result<ChatPage, Message> {
    let mut statement = db
        .prepare_cached(
            "SELECT id, outgoing, text, file_name, file_size, file_path IS NOT NULL, at FROM lan_messages
             WHERE owner_id = ?1 AND colleague_id = ?2 ORDER BY at DESC, rowid DESC LIMIT ?3",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![owner, colleague, i64::from(limit) + 1], |row| {
            let name: Option<String> = row.get(3)?;
            let file = match name {
                Some(name) => Some(ShownFile { name, size: row.get(4)?, here: row.get(5)? }),
                None => None,
            };
            Ok(ChatMessage { id: hex::encode(row.get::<_, Vec<u8>>(0)?), outgoing: row.get(1)?, text: row.get(2)?, file, at: row.get(6)? })
        })
        .map_err(internal)?;
    let mut messages: Vec<_> = rows.collect::<rusqlite::Result<_>>().map_err(internal)?;
    let older = messages.len() > limit as usize;
    messages.truncate(limit as usize);
    messages.reverse();
    Ok(ChatPage { messages, older })
}

/// `owner` has seen what `colleague` sent. Returns whether anything was unread.
pub fn mark_read(db: &Connection, owner: &[u8], colleague: &[u8]) -> Result<bool, Message> {
    let read = db.execute("UPDATE lan_messages SET unread = 0 WHERE owner_id = ?1 AND colleague_id = ?2 AND unread = 1", params![owner, colleague]);
    Ok(read.map_err(internal)? > 0)
}

/// Deletes `owner`'s copy of the conversation; the colleague keeps theirs, and saved files stay.
pub fn delete_conversation(db: &Connection, owner: &[u8], colleague: &[u8]) -> Result<(), Message> {
    db.execute("DELETE FROM lan_messages WHERE owner_id = ?1 AND colleague_id = ?2", params![owner, colleague]).map_err(internal)?;
    Ok(())
}

/// A file `owner` received, and where its content is.
#[derive(Debug, PartialEq)]
pub struct OfferedFile {
    pub message: String,
    pub colleague_id: Vec<u8>,
    pub installation_id: Vec<u8>,
    pub size: u64,
}

pub fn offered_file(db: &Connection, owner: &[u8], message: &str) -> Result<OfferedFile, Message> {
    db.query_row(
        "SELECT colleague_id, installation_id, file_size FROM lan_messages
         WHERE owner_id = ?1 AND id = ?2 AND outgoing = 0 AND file_name IS NOT NULL",
        params![owner, id_bytes(message)?],
        |row| {
            Ok(OfferedFile {
                message: message.to_owned(),
                colleague_id: row.get(0)?,
                installation_id: row.get(1)?,
                size: row.get::<_, i64>(2)? as u64,
            })
        },
    )
    .map_err(internal)
}

/// Where the file that `owner` sent `colleague` as `message` is, and the size it had then.
pub fn sent_file(db: &Connection, owner: &[u8], colleague: &[u8], message: &str) -> Result<Option<(PathBuf, u64)>, Message> {
    db.query_row(
        "SELECT file_path, file_size FROM lan_messages
         WHERE owner_id = ?1 AND id = ?2 AND colleague_id = ?3 AND outgoing = 1 AND file_path IS NOT NULL",
        params![owner, id_bytes(message)?, colleague],
        |row| Ok((PathBuf::from(row.get::<_, String>(0)?), row.get::<_, i64>(1)? as u64)),
    )
    .optional()
    .map_err(internal)
}

/// Remembers where `owner` saved the file of `message`.
pub fn note_saved(db: &Connection, owner: &[u8], message: &str, path: &Path) -> Result<(), Message> {
    db.execute(
        "UPDATE lan_messages SET file_path = ?3 WHERE owner_id = ?1 AND id = ?2 AND outgoing = 0",
        params![owner, id_bytes(message)?, path.to_string_lossy()],
    )
    .map_err(internal)?;
    Ok(())
}

/// Where the file of `owner`'s message is on this computer.
pub fn file_path(db: &Connection, owner: &[u8], message: &str) -> Result<PathBuf, Message> {
    db.query_row(
        "SELECT file_path FROM lan_messages WHERE owner_id = ?1 AND id = ?2 AND file_path IS NOT NULL",
        params![owner, id_bytes(message)?],
        |row| row.get::<_, String>(0),
    )
    .map(PathBuf::from)
    .map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    const ALI: [u8; 16] = [1; 16];
    const SARA: [u8; 16] = [2; 16];

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-lan-chat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[14u8; 32]).unwrap()
    }

    fn colleague(user: [u8; 16], name: &str) -> PeerCertificate {
        PeerCertificate { user_id: user.to_vec(), installation_id: vec![9; 16], full_name: name.into(), ..Default::default() }
    }

    fn offer(name: &str, size: u64) -> Sent {
        Sent::new(String::new(), Some(FileInfo { name: name.into(), size }))
    }

    #[test]
    fn each_colleague_sees_only_their_own_messages() {
        let db = database("owners");
        let hello = Sent::text(" hello ").unwrap();
        // Both use this computer: each has their own copy of the same message.
        store_sent(&db, &ALI, &colleague(SARA, "Sara"), &hello, None, 10).unwrap();
        store_received(&db, &SARA, &colleague(ALI, "Ali"), hello.clone(), 11).unwrap();
        store_received(&db, &SARA, &colleague(ALI, "Ali"), hello, 12).unwrap();

        let of_sara = conversations(&db, &SARA).unwrap();
        assert_eq!(of_sara.len(), 1);
        assert_eq!((of_sara[0].full_name.as_str(), of_sara[0].preview.as_str(), of_sara[0].unread, of_sara[0].at), ("Ali", "hello", 1, 11));
        assert_eq!(conversations(&db, &ALI).unwrap()[0].unread, 0);
        assert!(conversations(&db, &[3; 16]).unwrap().is_empty());

        assert!(mark_read(&db, &SARA, &ALI).unwrap());
        assert!(!mark_read(&db, &SARA, &ALI).unwrap());
        delete_conversation(&db, &SARA, &ALI).unwrap();
        assert!(conversations(&db, &SARA).unwrap().is_empty());
        assert_eq!(messages(&db, &ALI, &SARA, 10).unwrap().messages.len(), 1, "Ali's copy stays");
    }

    #[test]
    fn the_latest_messages_come_oldest_first() {
        let db = database("pages");
        for at in 1..=5 {
            store_received(&db, &ALI, &colleague(SARA, "Sara"), Sent::text(&at.to_string()).unwrap(), at).unwrap();
        }
        let page = messages(&db, &ALI, &SARA, 3).unwrap();
        let texts: Vec<_> = page.messages.iter().map(|message| message.text.as_str()).collect();
        assert_eq!((texts, page.older), (vec!["3", "4", "5"], true));
        assert!(!messages(&db, &ALI, &SARA, 5).unwrap().older);
    }

    #[test]
    fn a_file_is_given_only_to_whom_it_was_sent() {
        let db = database("files");
        let sent = offer("scan.pdf", 7);
        store_sent(&db, &ALI, &colleague(SARA, "Sara"), &sent, Some(Path::new("C:/scan.pdf")), 1).unwrap();
        assert_eq!(sent_file(&db, &ALI, &SARA, &sent.id).unwrap(), Some((PathBuf::from("C:/scan.pdf"), 7)));
        assert_eq!(sent_file(&db, &ALI, &[3; 16], &sent.id).unwrap(), None);
        assert_eq!(sent_file(&db, &SARA, &SARA, &sent.id).unwrap(), None);

        // Received: never a source for others, whatever its path is.
        store_received(&db, &SARA, &colleague(ALI, "Ali"), sent.clone(), 2).unwrap();
        note_saved(&db, &SARA, &sent.id, Path::new("D:/scan.pdf")).unwrap();
        assert_eq!(sent_file(&db, &SARA, &ALI, &sent.id).unwrap(), None);
        assert_eq!(file_path(&db, &SARA, &sent.id).unwrap(), PathBuf::from("D:/scan.pdf"));
        assert_eq!(offered_file(&db, &SARA, &sent.id).unwrap().size, 7);
        assert!(offered_file(&db, &ALI, &sent.id).is_err());
    }

    #[test]
    fn what_may_not_be_sent_is_not_taken_either() {
        let db = database("limits");
        let from = colleague(SARA, "Sara");
        let key = |message: Sent| store_received(&db, &ALI, &from, message, 1).unwrap_err().key;
        assert_eq!(key(offer("setup.exe", 1)), PROGRAM);
        assert_eq!(key(offer("scan.zip", MAX_FILE_MEGABYTES * MEGABYTE + 1)), "messages.errors.fileTooLarge");
        assert_eq!(key(Sent::new("a".repeat(MAX_TEXT_CHARS + 1), None)), "messages.errors.tooLong");
        assert!(store_received(&db, &ALI, &from, Sent::new("  ".into(), None), 1).is_err());

        store_received(&db, &ALI, &from, offer("..\\..\\a:b.pdf", 1), 1).unwrap();
        let shown = messages(&db, &ALI, &SARA, 1).unwrap().messages.remove(0).file.unwrap();
        assert_eq!(shown, ShownFile { name: "a_b.pdf".into(), size: 1, here: false });
    }
}

//! The content of a file between two colleagues' computers (lan_chat.rs), once the receiver chose where to
//! save it: in pieces over their channel (lan.rs), a few ahead of what the receiver has written, so neither
//! side holds a file in memory. The unfinished file is deleted when its transfer ends early.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use phone_protocol::media::{PIECES_AHEAD, PIECE_BYTES};
use serde::Serialize;

use crate::lan_chat::Host;
use crate::message::Message;
use crate::phone_files::PartFile;

/// How often a transfer on its way is shown.
const SHOW_EVERY: Duration = Duration::from_millis(200);
const NOT_SAVED: &str = "mobile.files.failed";
const INTERRUPTED: &str = "messages.errors.interrupted";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FileState {
    Moving,
    Saved,
    /// `FileView::message` says why.
    Failed,
    /// The receiver stopped it.
    Stopped,
}

/// How a file being received stands, for the frontend (src/lib/lan-chat.ts).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    /// The message it came as.
    pub id: String,
    pub size: u64,
    pub done: u64,
    pub state: FileState,
    pub message: Option<Message>,
}

/// What became of a piece.
pub enum Written {
    /// This many bytes are written so far.
    More(u64),
    /// All of it is saved here.
    Saved(PathBuf),
    /// The transfer is over; the sender should stop.
    Over,
}

/// A file being received.
pub struct Incoming {
    host: Arc<dyn Host>,
    message: String,
    size: u64,
    done: u64,
    part: PartFile,
    shown: Instant,
    over: bool,
}

impl Incoming {
    pub fn start(host: Arc<dyn Host>, message: String, size: u64, target: PathBuf) -> Result<Self, Message> {
        let part = PartFile::create(target).map_err(|_| Message::new(NOT_SAVED))?;
        let incoming = Self { host, message, size, done: 0, part, shown: Instant::now(), over: false };
        incoming.show(FileState::Moving, None);
        Ok(incoming)
    }

    /// Adds the next piece.
    pub fn write(&mut self, bytes: &[u8]) -> Written {
        if self.over {
            return Written::Over;
        }
        self.done += bytes.len() as u64;
        if self.done > self.size || self.part.write(bytes).is_err() {
            self.fail(NOT_SAVED);
            return Written::Over;
        }
        if self.done < self.size {
            if self.shown.elapsed() >= SHOW_EVERY {
                self.shown = Instant::now();
                self.show(FileState::Moving, None);
            }
            return Written::More(self.done);
        }
        if self.part.finish().and_then(|()| self.part.save()).is_err() {
            self.fail(NOT_SAVED);
            return Written::Over;
        }
        self.end(FileState::Saved, None);
        Written::Saved(self.part.target.clone())
    }

    pub fn fail(&mut self, reason: &str) {
        self.end(FileState::Failed, Some(Message::new(reason)));
    }

    pub fn stop(&mut self) {
        self.end(FileState::Stopped, None);
    }

    fn end(&mut self, state: FileState, message: Option<Message>) {
        if !std::mem::replace(&mut self.over, true) {
            self.show(state, message);
        }
    }

    fn show(&self, state: FileState, message: Option<Message>) {
        self.host.show_file(FileView { id: self.message.clone(), size: self.size, done: self.done, state, message });
    }
}

impl Drop for Incoming {
    /// The channel ended first.
    fn drop(&mut self) {
        self.fail(INTERRUPTED);
    }
}

/// Sends exactly `size` bytes of `source`, waiting for `received`: how many bytes the receiver has written.
/// Ends early when that closes (the transfer is over). An error: the file cannot be read, or not all of it.
pub fn send(mut source: File, size: u64, received: &mpsc::Receiver<u64>, send_piece: impl Fn(Vec<u8>)) -> io::Result<()> {
    let (mut sent, mut arrived) = (0, 0);
    while arrived < size {
        while sent < size && sent - arrived < (PIECES_AHEAD * PIECE_BYTES) as u64 {
            let mut piece = vec![0; (size - sent).min(PIECE_BYTES as u64) as usize];
            source.read_exact(&mut piece)?;
            sent += piece.len() as u64;
            send_piece(piece);
        }
        let Ok(bytes) = received.recv() else { return Ok(()) };
        if bytes < arrived || bytes > sent {
            return Err(io::ErrorKind::InvalidData.into());
        }
        arrived = bytes;
    }
    Ok(())
}

//! Files the colleague sends between the phone and this computer (the flow: `phone_protocol::files`): one at a
//! time in each direction, any size, never more than a few pieces in memory. The reading thread of the phone's
//! link only takes and hands on; one thread per transfer reads or writes the disk.
//!
//! - A file from the phone goes to a `.part` file beside the place the colleague chose, and is renamed only when
//!   all of it is there. Nothing is stored before he chose.
//! - A transfer lives as long as it is in `Files`: whoever takes it out ends it, tells the phone and shows why.
//!   Its thread notices that its channel closed, and the `.part` file is deleted.
//! - A dropped link ends the transfers on it (`PhoneSession::drop_files`); nothing is resumed. Only an offer to the
//!   phone waits for the next link (`Files::move_offer`).
//!
//! The lock of `Files` is held while showing a transfer (`Host::show_file`), so the last word about it stays the
//! last. It is taken before the outbox's lock, never after it.

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use phone_protocol::files::{is_program, FileEnd, OfferedFile};
use phone_protocol::media::{piece_frame, Piece, PIECES_AHEAD, PIECE_BYTES};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::message::Message;
use crate::phone_bridge::{Event, Host, Phone, PhoneSession};
use crate::phone_channel::{FromPhone, ToPhone};
use crate::phone_media::{Broken, UNEXPECTED};

/// What the phone or this computer shows about a transfer.
const PROGRAM: &str = "mobile.files.program";
const BUSY: &str = "mobile.files.busy";
const DECLINED: &str = "mobile.files.declined";
const DECLINED_ON_PHONE: &str = "mobile.files.declinedOnPhone";
const CANCELLED: &str = "mobile.files.cancelled";
const FAILED: &str = "mobile.files.failed";
const FAILED_ON_PHONE: &str = "mobile.files.failedOnPhone";
const UNREADABLE: &str = "mobile.files.unreadable";
const BROKEN: &str = "mobile.files.broken";
const AWAY: &str = "mobile.files.away";

/// How often a transfer on its way is shown, and the permission to send looked at again.
const SHOW_EVERY: Duration = Duration::from_millis(200);
/// The most characters of a name that comes from the phone.
const MAX_NAME_CHARS: usize = 120;
/// The name of a file that comes without a usable one.
const UNNAMED: &str = "file";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    FromPhone,
    ToPhone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FileState {
    /// The receiver has not chosen yet where to save it.
    Asking,
    Moving,
    Saved,
    /// `FileView::message` says why.
    Failed,
    /// The colleague ended it here: nothing more to show.
    Closed,
}

/// A transfer as the app's window shows it (src/lib/mobile.ts).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub direction: Direction,
    /// Its number among those of its direction in this phone session.
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub done: u64,
    pub state: FileState,
    pub message: Option<Message>,
}

/// The transfers of a phone session.
#[derive(Default)]
pub struct Files {
    /// The request of the newest file from the phone: its pieces still on their way after its end are ignored.
    last_request: Option<u64>,
    last_offer: u64,
    from_phone: Option<Transfer<Coming>>,
    to_phone: Option<Transfer<Going>>,
}

struct Transfer<T> {
    /// The request of a file from the phone, the number of an offered one.
    id: u64,
    /// The phone's link it runs on.
    link: u64,
    name: String,
    size: u64,
    done: u64,
    stage: T,
}

enum Coming {
    Asking,
    Writing {
        pieces: mpsc::Sender<Piece>,
        /// Pieces not written yet.
        waiting: usize,
        /// Closes when the `.part` file is saved or deleted.
        settled: mpsc::Receiver<()>,
    },
}

enum Going {
    Asking(File),
    /// Takes how many bytes the phone has written.
    Sending(mpsc::Sender<u64>),
}

impl Files {
    /// The offer that still waits for the phone's answer, which may come on `link` from now on.
    pub fn move_offer(&mut self, link: u64) -> Option<OfferedFile> {
        let going = self.to_phone.as_mut().filter(|going| going.waits())?;
        going.link = link;
        Some(OfferedFile { file: going.id, name: going.name.clone(), size: going.size })
    }
}

impl Transfer<Going> {
    /// Whether the phone has not answered the offer yet.
    fn waits(&self) -> bool {
        matches!(self.stage, Going::Asking(_))
    }
}

impl<T> Transfer<T> {
    fn is(&self, link: u64, id: u64) -> bool {
        self.link == link && self.id == id
    }

    fn view(&self, direction: Direction, state: FileState, message: Option<Message>) -> FileView {
        FileView { direction, id: self.id, name: self.name.clone(), size: self.size, done: self.done, state, message }
    }
}

/// The file being received, under its temporary name: deleted when dropped before `save`.
pub(crate) struct PartFile {
    /// None once it is closed.
    file: Option<File>,
    path: PathBuf,
    pub(crate) target: PathBuf,
}

impl PartFile {
    /// Under the first name that is free: another file there is not ours to overwrite.
    pub(crate) fn create(target: PathBuf) -> io::Result<Self> {
        let mut number = 1;
        loop {
            let mut path = target.as_os_str().to_owned();
            path.push(if number == 1 { ".part".into() } else { format!(".{number}.part") });
            let path = PathBuf::from(path);
            match File::create_new(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
                file => return Ok(Self { file: Some(file?), path, target }),
            }
        }
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), |file| file.write_all(bytes))
    }

    /// Everything is on the disk.
    pub(crate) fn finish(&mut self) -> io::Result<()> {
        self.file.take().map_or(Ok(()), |file| file.sync_all())
    }

    pub(crate) fn save(&self) -> io::Result<()> {
        crate::backup::rename_when_free(&self.path, &self.target)
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        self.file.take();
        // Fails when it was saved: it no longer has this name.
        let _ = fs::remove_file(&self.path);
    }
}

/// A file name from the phone or another computer as Windows can save it: without folders, characters it does not allow, or those that
/// turn the text around and hide the real extension.
pub(crate) fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let turns_text = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let cleaned: String = base
        .chars()
        .filter(|c| !turns_text(*c))
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    let cleaned = cleaned.trim_start().trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let (stem, extension) = match cleaned.rfind('.') {
        Some(dot) if dot > 0 && cleaned[dot..].chars().count() <= MAX_NAME_CHARS / 2 => cleaned.split_at(dot),
        _ => (cleaned, ""),
    };
    let stem: String = stem.chars().take(MAX_NAME_CHARS - extension.chars().count()).collect();
    if stem.is_empty() {
        return UNNAMED.into();
    }
    let device = stem.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |prefix| device.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    format!("{}{stem}{extension}", if reserved { "_" } else { "" })
}

impl PhoneSession {
    /// Ends every transfer, as `end`.
    pub fn end_files(&self, host: &dyn Host) -> Option<mpsc::Receiver<()>> {
        self.end(host, |_| true, |_| true)
    }

    /// Ends the transfers whose link is `of`, as `end`, except an offer that waits for its answer.
    pub fn drop_files(&self, host: &dyn Host, of: impl Fn(u64) -> bool) {
        self.end(host, |going| of(going.link) && !going.waits(), |coming| of(coming.link));
    }

    /// Ends the chosen transfers without a word to the phone, which ends them itself. Returns what closes when the
    /// unfinished file is gone from the disk.
    fn end(
        &self,
        host: &dyn Host,
        to_phone: impl Fn(&Transfer<Going>) -> bool,
        from_phone: impl Fn(&Transfer<Coming>) -> bool,
    ) -> Option<mpsc::Receiver<()>> {
        let mut files = self.files.lock().unwrap();
        let broken = || Some(Message::new(BROKEN));
        if let Some(going) = files.to_phone.take_if(|going| to_phone(going)) {
            host.show_file(&going.view(Direction::ToPhone, FileState::Failed, broken()));
        }
        let coming = files.from_phone.take_if(|coming| from_phone(coming))?;
        host.show_file(&coming.view(Direction::FromPhone, FileState::Failed, broken()));
        match coming.stage {
            Coming::Writing { settled, .. } => Some(settled),
            Coming::Asking => None,
        }
    }
}

/// Whether `frame` is for `Phone::file_frame`.
pub fn is_about_file(frame: &FromPhone) -> bool {
    matches!(
        frame,
        FromPhone::SendFile { .. } | FromPhone::StopFile { .. } | FromPhone::TakeFile { .. } | FromPhone::FileReceived { .. } | FromPhone::FileEnded { .. }
    )
}

/// What the app and the phone's link do with files. Never while holding the session's lock.
impl Phone {
    /// A frame about files that came on `link`; false when that breaks the link.
    pub fn file_frame(&self, link: u64, id: u64, frame: FromPhone) -> bool {
        match frame {
            FromPhone::SendFile { name, size } => return self.file_announced(link, id, &name, size),
            FromPhone::StopFile { request } => self.file_stopped(link, request),
            FromPhone::TakeFile { file } => self.file_taken(link, file),
            FromPhone::FileReceived { file, bytes } => {
                let mut files = self.files().lock().unwrap();
                if let Some(going) = files.to_phone.as_mut().filter(|going| going.is(link, file)) {
                    going.done = bytes.min(going.size);
                    if let Going::Sending(received) = &going.stage {
                        // Fails when its thread is ending the transfer already.
                        let _ = received.send(bytes);
                    }
                }
            }
            FromPhone::FileEnded { file, end } => self.file_ended(link, file, end),
            _ => {}
        }
        true
    }

    fn file_announced(&self, link: u64, request: u64, name: &str, size: u64) -> bool {
        if !self.host().mobile_allowed() {
            self.end_for_role();
            return true;
        }
        if !self.note_request(link, request) {
            return false;
        }
        let name = clean_name(name);
        {
            let mut files = self.files().lock().unwrap();
            let refusal = if is_program(&name) { Some(PROGRAM) } else { files.from_phone.is_some().then_some(BUSY) };
            if let Some(key) = refusal {
                self.send(ToPhone::Failed { request, message: Message::new(key) });
                return true;
            }
            files.last_request = Some(request);
            let coming = Transfer { id: request, link, name, size, done: 0, stage: Coming::Asking };
            self.host().show_file(&coming.view(Direction::FromPhone, FileState::Asking, None));
            files.from_phone = Some(coming);
        }
        self.host().call_attention();
        true
    }

    /// The colleague chose to save file `request` from the phone as `target`. While that place cannot be written, he
    /// may choose another.
    pub fn save_file(&self, request: u64, target: PathBuf) -> Result<(), Message> {
        let is_asked = |coming: &&mut Transfer<Coming>| coming.id == request && matches!(coming.stage, Coming::Asking);
        if self.files().lock().unwrap().from_phone.as_mut().filter(is_asked).is_none() {
            return Err(Message::new(BROKEN));
        }
        let part = PartFile::create(target).map_err(|_| Message::new(FAILED))?;
        let mut files = self.files().lock().unwrap();
        // Taken back or cut off meanwhile: `part` goes again.
        let coming = files.from_phone.as_mut().filter(is_asked).ok_or_else(|| Message::new(BROKEN))?;
        let (pieces, received) = mpsc::channel();
        let (settling, settled) = mpsc::channel();
        let (phone, link, size) = (self.clone(), coming.link, coming.size);
        thread::Builder::new()
            .name("phone-file-in".into())
            .spawn(move || {
                phone.write_file(request, link, size, part, &received);
                drop(settling);
            })
            .map_err(|_| Message::new(FAILED))?;
        coming.stage = Coming::Writing { pieces, waiting: 0, settled };
        self.host().show_file(&coming.view(Direction::FromPhone, FileState::Moving, None));
        self.tell_on(link, &ToPhone::FileAccepted { request });
        Ok(())
    }

    /// Hands a piece on `link` to its file's thread. Returns it when it belongs to an attachment instead.
    pub fn file_piece(&self, link: u64, piece: Piece) -> Result<Option<Piece>, Broken> {
        let mut files = self.files().lock().unwrap();
        if files.last_request != Some(piece.request) {
            return Ok(Some(piece));
        }
        let Some(coming) = files.from_phone.as_mut().filter(|coming| coming.is(link, piece.request)) else { return Ok(None) };
        match &mut coming.stage {
            Coming::Writing { pieces, waiting, .. } if *waiting < PIECES_AHEAD => {
                *waiting += 1;
                // Fails when its thread is ending the transfer already.
                let _ = pieces.send(piece);
                Ok(None)
            }
            _ => Err(Broken),
        }
    }

    /// The thread of a file from the phone.
    fn write_file(&self, request: u64, link: u64, size: u64, mut part: PartFile, pieces: &mpsc::Receiver<Piece>) {
        let mut shown = Instant::now();
        let mut written = 0;
        let complete = loop {
            if written == size {
                break part.finish().is_ok();
            }
            let Ok(piece) = pieces.recv() else { return };
            let bytes = piece.bytes();
            written += bytes.len() as u64;
            if written > size || part.write(bytes).is_err() {
                break false;
            }
            let mut files = self.files().lock().unwrap();
            let Some(coming) = files.from_phone.as_mut().filter(|coming| coming.is(link, request)) else { return };
            coming.done = written;
            if let Coming::Writing { waiting, .. } = &mut coming.stage {
                *waiting -= 1;
            }
            self.tell_on(link, &ToPhone::Received { request, bytes: written as usize });
            if shown.elapsed() >= SHOW_EVERY {
                shown = Instant::now();
                self.host().show_file(&coming.view(Direction::FromPhone, FileState::Moving, None));
            }
        };
        let mut files = self.files().lock().unwrap();
        let Some(coming) = files.from_phone.take_if(|coming| coming.is(link, request)) else { return };
        if complete && part.save().is_ok() {
            self.send(ToPhone::Done { request });
            self.host().show_file(&coming.view(Direction::FromPhone, FileState::Saved, None));
            drop(files);
            self.record(Event::FileReceived);
        } else {
            self.send(ToPhone::Failed { request, message: Message::new(FAILED) });
            self.host().show_file(&coming.view(Direction::FromPhone, FileState::Failed, Some(Message::new(FAILED))));
        }
    }

    /// The colleague took back file `request` on the phone.
    fn file_stopped(&self, link: u64, request: u64) {
        let mut files = self.files().lock().unwrap();
        let Some(coming) = files.from_phone.take_if(|coming| coming.is(link, request)) else { return };
        let cancelled = Message::new(CANCELLED);
        self.send(ToPhone::Failed { request, message: cancelled.clone() });
        self.host().show_file(&coming.view(Direction::FromPhone, FileState::Failed, Some(cancelled)));
    }

    /// Offers the phone the file at `path`.
    pub fn offer_file(&self, path: &Path) -> Result<(), Message> {
        let name = path.file_name().ok_or_else(|| Message::new(UNREADABLE))?.to_string_lossy().into_owned();
        if is_program(&name) {
            return Err(Message::new(PROGRAM));
        }
        let unreadable = |_| Message::new(UNREADABLE);
        let source = File::open(path).map_err(unreadable)?;
        let size = source.metadata().map_err(unreadable)?.len();
        let mut files = self.files().lock().unwrap();
        if files.to_phone.is_some() {
            return Err(Message::new(BUSY));
        }
        let id = files.last_offer + 1;
        let link = self.link().filter(|link| self.tell_on(*link, &ToPhone::FileOffer(OfferedFile { file: id, name: name.clone(), size })));
        let link = link.ok_or_else(|| Message::new(AWAY))?;
        files.last_offer = id;
        let going = Transfer { id, link, name, size, done: 0, stage: Going::Asking(source) };
        self.host().show_file(&going.view(Direction::ToPhone, FileState::Asking, None));
        files.to_phone = Some(going);
        Ok(())
    }

    /// The colleague chose on the phone where to save the offered file.
    fn file_taken(&self, link: u64, file: u64) {
        if !self.host().files_allowed() {
            return self.withdraw(file, files_not_allowed());
        }
        let mut files = self.files().lock().unwrap();
        let Some(going) = files.to_phone.as_mut().filter(|going| going.is(link, file)) else { return };
        let (progress, received) = mpsc::channel();
        let Going::Asking(source) = std::mem::replace(&mut going.stage, Going::Sending(progress)) else {
            // Taken twice: the thread that sends it notices that its channel closed.
            drop(files);
            return self.withdraw(file, Message::new(UNEXPECTED));
        };
        self.host().show_file(&going.view(Direction::ToPhone, FileState::Moving, None));
        let (phone, size) = (self.clone(), going.size);
        drop(files);
        let sending = thread::Builder::new().name("phone-file-out".into()).spawn(move || {
            if let Err(message) = phone.read_file(file, link, size, source, &received) {
                phone.withdraw(file, message);
            }
        });
        if sending.is_err() {
            self.withdraw(file, Message::new(UNREADABLE));
        }
    }

    /// The thread of a file to the phone: sends exactly `size` bytes, a few pieces ahead of what the phone has written.
    /// Returns why the computer has to end it, if it does.
    fn read_file(&self, file: u64, link: u64, size: u64, mut source: File, received: &mpsc::Receiver<u64>) -> Result<(), Message> {
        let mut buffer = Zeroizing::new(vec![0; PIECE_BYTES]);
        let mut shown = Instant::now();
        let (mut sent, mut arrived) = (0, 0);
        loop {
            while sent < size && sent - arrived < (PIECES_AHEAD * PIECE_BYTES) as u64 {
                let piece = &mut buffer[..PIECE_BYTES.min(usize::try_from(size - sent).unwrap_or(PIECE_BYTES))];
                source.read_exact(piece).map_err(|_| Message::new(UNREADABLE))?;
                self.send_piece(link, piece_frame(file, piece));
                sent += piece.len() as u64;
            }
            // Closed: the transfer is over.
            let Ok(bytes) = received.recv() else { return Ok(()) };
            if bytes < arrived || bytes > sent {
                return Err(Message::new(UNEXPECTED));
            }
            arrived = bytes;
            if shown.elapsed() >= SHOW_EVERY {
                shown = Instant::now();
                if !self.host().files_allowed() {
                    return Err(files_not_allowed());
                }
                let files = self.files().lock().unwrap();
                if let Some(going) = files.to_phone.as_ref().filter(|going| going.is(link, file)) {
                    self.host().show_file(&going.view(Direction::ToPhone, FileState::Moving, None));
                }
            }
        }
    }

    /// The computer cannot send file `file`, or not the rest of it.
    fn withdraw(&self, file: u64, message: Message) {
        let mut files = self.files().lock().unwrap();
        let Some(going) = files.to_phone.take_if(|going| going.id == file) else { return };
        self.tell_on(going.link, &ToPhone::FileWithdrawn { file, message: message.clone() });
        self.host().show_file(&going.view(Direction::ToPhone, FileState::Failed, Some(message)));
    }

    /// The phone saved the offered file or does not want it (any more).
    fn file_ended(&self, link: u64, file: u64, end: FileEnd) {
        let mut files = self.files().lock().unwrap();
        let Some(going) = files.to_phone.take_if(|going| going.is(link, file)) else { return };
        let reason = match end {
            FileEnd::Saved if matches!(going.stage, Going::Sending(_)) => None,
            FileEnd::Declined => Some(DECLINED_ON_PHONE),
            FileEnd::Cancelled => Some(CANCELLED),
            FileEnd::Saved | FileEnd::Failed => Some(FAILED_ON_PHONE),
        };
        let state = if reason.is_none() { FileState::Saved } else { FileState::Failed };
        self.host().show_file(&going.view(Direction::ToPhone, state, reason.map(Message::new)));
        drop(files);
        if reason.is_none() {
            self.record(Event::FileSent);
        }
    }

    /// The colleague ends file `id` here: does not want it, or stops it on its way.
    pub fn end_file(&self, direction: Direction, id: u64) {
        let mut files = self.files().lock().unwrap();
        match direction {
            Direction::FromPhone => {
                let Some(coming) = files.from_phone.take_if(|coming| coming.id == id) else { return };
                let key = if matches!(coming.stage, Coming::Asking) { DECLINED } else { CANCELLED };
                self.send(ToPhone::Failed { request: id, message: Message::new(key) });
                self.host().show_file(&coming.view(direction, FileState::Closed, None));
            }
            Direction::ToPhone => {
                let Some(going) = files.to_phone.take_if(|going| going.id == id) else { return };
                self.tell_on(going.link, &ToPhone::FileWithdrawn { file: id, message: Message::new(CANCELLED) });
                self.host().show_file(&going.view(direction, FileState::Closed, None));
            }
        }
    }
}

/// The role lost `mobile.files` on the way.
fn files_not_allowed() -> Message {
    Message::new("roles.errors.denied").with("permission", crate::roles::MOBILE_FILES)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use serde_json::{json, Value};

    use super::*;
    use crate::phone_bridge::tests::{bridge, drop_link, secret, wait_for, wanted, FakeHost, TestPhone, PASSWORD};
    use crate::phone_bridge::PhoneBridge;

    /// A phone logged in, and a folder of its own for the files of the test.
    struct Setup {
        bridge: PhoneBridge,
        host: Arc<FakeHost>,
        address: SocketAddr,
        phone: TestPhone,
        secret: String,
        dir: PathBuf,
    }

    impl Setup {
        fn new(name: &str) -> Self {
            let (bridge, host, address) = bridge();
            bridge.apply(Some(wanted(10, 1)));
            let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
            let dir = std::env::temp_dir().join(format!("dental-phone-files-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self { bridge, host, address, phone, secret: secret(&answer), dir }
        }

        /// The computer's side of the phone.
        fn here(&self) -> Phone {
            self.bridge.phone().unwrap()
        }

        fn shown(&self) -> FileView {
            self.host.files.lock().unwrap().last().unwrap().clone()
        }

        fn wait_shown(&self, state: FileState) -> FileView {
            wait_for(|| self.host.files.lock().unwrap().last().is_some_and(|file| file.state == state));
            self.shown()
        }

        fn files(&self) -> Vec<String> {
            let names = fs::read_dir(&self.dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect()
        }

        /// The phone announces a file and the colleague chooses where to save it.
        fn receiving(&mut self, id: u64, size: u64) -> PathBuf {
            self.phone.request(id, FromPhone::SendFile { name: "scan.pdf".into(), size });
            self.wait_shown(FileState::Asking);
            let target = self.dir.join("scan.pdf");
            self.here().save_file(id, target.clone()).unwrap();
            assert_eq!(self.phone.next(), json!({ "type": "fileAccepted", "request": id }));
            target
        }

        /// The computer offers a file of `content` and the phone takes it.
        fn sending(&mut self, content: &[u8]) {
            let source = self.dir.join("letter.pdf");
            fs::write(&source, content).unwrap();
            self.here().offer_file(&source).unwrap();
            assert_eq!(self.phone.next(), json!({ "type": "fileOffer", "file": 1, "name": "letter.pdf", "size": content.len() }));
            self.phone.request(0, FromPhone::TakeFile { file: 1 });
        }

        fn failed(&mut self, id: u64, key: &str) {
            let failed = self.phone.next();
            assert_eq!((&failed["type"], &failed["request"], &failed["message"]["key"]), (&json!("failed"), &json!(id), &json!(key)));
        }

        fn is_alive(&mut self) {
            self.phone.request(0, FromPhone::Ping);
            assert_eq!(self.phone.next()["type"], "pong");
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn content(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn a_file_from_the_phone_is_saved_where_the_colleague_wants_it() {
        let mut setup = Setup::new("receive");
        let content = content(PIECE_BYTES * 2 + 10);
        setup.phone.request(1, FromPhone::SendFile { name: "../x/scan.pdf".into(), size: content.len() as u64 });
        let asked = setup.wait_shown(FileState::Asking);
        assert_eq!((asked.direction, asked.id, asked.name.as_str(), asked.size), (Direction::FromPhone, 1, "scan.pdf", content.len() as u64));
        assert!(setup.files().is_empty(), "nothing is stored before the colleague chose");
        wait_for(|| setup.host.attention.load(Ordering::SeqCst) == 1);

        // A place that cannot be written leaves the choice open.
        let nowhere = setup.dir.join("missing").join("scan.pdf");
        assert_eq!(setup.here().save_file(1, nowhere).unwrap_err().key, FAILED);
        let target = setup.dir.join("scan.pdf");
        fs::write(&target, "an earlier one").unwrap();
        setup.here().save_file(1, target.clone()).unwrap();
        assert_eq!(setup.phone.next(), json!({ "type": "fileAccepted", "request": 1 }));
        let mut sent = 0;
        for piece in content.chunks(PIECE_BYTES) {
            setup.phone.piece(1, piece);
            sent += piece.len();
            assert_eq!(setup.phone.next(), json!({ "type": "received", "request": 1, "bytes": sent }));
        }
        let done = setup.phone.next();
        assert_eq!((&done["type"], &done["request"]), (&json!("done"), &json!(1)));
        assert_eq!(fs::read(&target).unwrap(), content);
        assert_eq!(setup.files(), ["scan.pdf"]);
        assert_eq!(setup.wait_shown(FileState::Saved).done, content.len() as u64);
        wait_for(|| setup.host.events.lock().unwrap().contains(&Event::FileReceived));
    }

    #[test]
    fn an_empty_file_has_no_pieces() {
        let mut setup = Setup::new("empty");
        let target = setup.receiving(1, 0);
        assert_eq!(setup.phone.next()["type"], "done");
        assert_eq!(fs::read(target).unwrap(), b"");

        setup.sending(b"");
        setup.phone.request(0, FromPhone::FileEnded { file: 1, end: FileEnd::Saved });
        assert_eq!(setup.wait_shown(FileState::Saved).direction, Direction::ToPhone);
    }

    #[test]
    fn programs_and_a_second_file_are_refused() {
        let mut setup = Setup::new("refused");
        setup.phone.request(1, FromPhone::SendFile { name: "photo.jpg.exe .".into(), size: 5 });
        setup.failed(1, PROGRAM);
        assert!(setup.host.files.lock().unwrap().is_empty());
        setup.phone.request(2, FromPhone::SendFile { name: "a.pdf".into(), size: 5 });
        setup.phone.request(3, FromPhone::SendFile { name: "b.pdf".into(), size: 5 });
        setup.failed(3, BUSY);
        setup.here().end_file(Direction::FromPhone, 2);
        setup.failed(2, DECLINED);
        assert_eq!(setup.shown().state, FileState::Closed);
        assert_eq!(setup.here().save_file(2, setup.dir.join("a.pdf")).unwrap_err().key, BROKEN);
        assert!(setup.files().is_empty());

        let program = setup.dir.join("setup.EXE");
        fs::write(&program, "x").unwrap();
        assert_eq!(setup.here().offer_file(&program).unwrap_err().key, PROGRAM);
        assert_eq!(setup.here().offer_file(&setup.dir.join("none.pdf")).unwrap_err().key, UNREADABLE);
    }

    /// Whoever stops it, the unfinished file goes, and what was still on its way does no harm.
    #[test]
    fn a_stopped_file_leaves_nothing_behind() {
        let mut setup = Setup::new("stopped");
        setup.receiving(1, 1000);
        assert_eq!(setup.files(), ["scan.pdf.part"]);
        setup.phone.request(0, FromPhone::StopFile { request: 1 });
        setup.failed(1, CANCELLED);
        wait_for(|| setup.files().is_empty());
        setup.phone.piece(1, b"late");
        setup.is_alive();

        setup.receiving(2, 1000);
        setup.here().end_file(Direction::FromPhone, 2);
        setup.failed(2, CANCELLED);
        wait_for(|| setup.files().is_empty());

        // More than announced.
        setup.receiving(3, 3);
        setup.phone.piece(3, b"four");
        setup.failed(3, FAILED);
        wait_for(|| setup.files().is_empty());
        setup.is_alive();
        assert!(!setup.host.events.lock().unwrap().contains(&Event::FileReceived));
    }

    /// A file that has the temporary name already is someone else's: neither overwritten nor deleted.
    #[test]
    fn a_file_with_the_temporary_name_stays() {
        let mut setup = Setup::new("taken-name");
        let theirs = setup.dir.join("scan.pdf.part");
        fs::write(&theirs, "theirs").unwrap();
        setup.receiving(1, 1000);
        assert!(setup.files().contains(&"scan.pdf.2.part".into()));
        setup.phone.request(0, FromPhone::StopFile { request: 1 });
        setup.failed(1, CANCELLED);
        wait_for(|| setup.files() == ["scan.pdf.part"]);

        let target = setup.receiving(2, 4);
        setup.phone.piece(2, b"ours");
        assert_eq!(setup.phone.next()["type"], "received");
        assert_eq!(setup.phone.next()["type"], "done");
        assert_eq!((fs::read(target).unwrap(), fs::read(theirs).unwrap()), (b"ours".to_vec(), b"theirs".to_vec()));
        assert_eq!(setup.files().len(), 2);
    }

    #[test]
    fn pieces_nobody_asked_for_break_the_link() {
        let mut setup = Setup::new("unasked");
        setup.phone.request(1, FromPhone::SendFile { name: "a.pdf".into(), size: 5 });
        setup.wait_shown(FileState::Asking);
        setup.phone.piece(1, b"early");
        assert_eq!(setup.wait_shown(FileState::Failed).message.unwrap().key, BROKEN);
    }

    #[test]
    fn a_dropped_link_ends_files_in_both_directions() {
        let mut setup = Setup::new("dropped");
        setup.receiving(1, 1000);
        setup.sending(&content(10));
        wait_for(|| setup.host.files.lock().unwrap().iter().filter(|file| file.state == FileState::Moving).count() == 2);
        let phone = std::mem::replace(&mut setup.phone, TestPhone::login(bridge_of_another(), "user10", PASSWORD).0);
        drop_link(&setup.bridge, phone);
        wait_for(|| setup.host.files.lock().unwrap().iter().filter(|file| file.state == FileState::Failed).count() == 2);
        wait_for(|| setup.files() == ["letter.pdf"]);
        assert_eq!(setup.here().offer_file(&setup.dir.join("letter.pdf")).unwrap_err().key, AWAY);

        let (phone, answer) = TestPhone::resume(setup.address, &setup.secret, 0);
        setup.phone = phone;
        assert_eq!((&answer["resumed"], &answer["running"], &answer["lastRequest"]), (&json!(true), &json!([]), &json!(1)));
        setup.receiving(2, 1000);
        // Locked: the same at once.
        setup.bridge.apply(None);
        assert_eq!(setup.shown().message.unwrap().key, BROKEN);
        wait_for(|| setup.files() == ["letter.pdf"]);
    }

    /// Android cuts the network while the colleague chooses where to save the file.
    #[test]
    fn an_offer_waits_for_the_next_link() {
        let mut setup = Setup::new("offer-waits");
        let source = setup.dir.join("letter.pdf");
        fs::write(&source, b"letter").unwrap();
        let come_back = |setup: &mut Setup| {
            let phone = std::mem::replace(&mut setup.phone, TestPhone::login(bridge_of_another(), "user10", PASSWORD).0);
            drop_link(&setup.bridge, phone);
            let (phone, answer) = TestPhone::resume(setup.address, &setup.secret, 0);
            setup.phone = phone;
            setup.secret = secret(&answer);
            answer["fileOffer"].clone()
        };
        assert_eq!(come_back(&mut setup), Value::Null);
        setup.here().offer_file(&source).unwrap();
        assert_eq!(setup.phone.next()["type"], "fileOffer");
        let offer = json!({ "file": 1, "name": "letter.pdf", "size": 6 });
        assert_eq!((come_back(&mut setup), come_back(&mut setup)), (offer.clone(), offer));
        assert_eq!(setup.shown().state, FileState::Asking);

        // Taken on the new link, it is on its way and ends with that one.
        setup.phone.request(0, FromPhone::TakeFile { file: 1 });
        assert_eq!(setup.phone.next_piece(1), b"letter");
        assert_eq!(come_back(&mut setup), Value::Null);
        assert_eq!(setup.wait_shown(FileState::Failed).message.unwrap().key, BROKEN);

        // Cancelled here while the phone is away.
        setup.here().offer_file(&source).unwrap();
        assert_eq!(setup.phone.next()["file"], 2);
        let phone = std::mem::replace(&mut setup.phone, TestPhone::login(bridge_of_another(), "user10", PASSWORD).0);
        drop_link(&setup.bridge, phone);
        setup.here().end_file(Direction::ToPhone, 2);
        let (phone, answer) = TestPhone::resume(setup.address, &setup.secret, 0);
        setup.phone = phone;
        assert_eq!(answer["fileOffer"], Value::Null);

        // It never outlives the session.
        setup.here().offer_file(&source).unwrap();
        setup.bridge.apply(None);
        assert_eq!(setup.shown().message.unwrap().key, BROKEN);
    }

    /// The address of another computer, for a phone that only takes the place of the one a test drops.
    fn bridge_of_another() -> SocketAddr {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        std::mem::forget(bridge);
        address
    }

    #[test]
    fn a_file_goes_to_the_phone_as_fast_as_it_writes() {
        let mut setup = Setup::new("send");
        let content = content(PIECE_BYTES * 3 + 10);
        setup.sending(&content);
        let mut arrived = [setup.phone.next_piece(1), setup.phone.next_piece(1)].concat();
        // No third before the phone wrote one.
        setup.is_alive();
        assert_eq!(setup.here().offer_file(&setup.dir.join("letter.pdf")).unwrap_err().key, BUSY);
        for written in [1, 2] {
            setup.phone.request(0, FromPhone::FileReceived { file: 1, bytes: (written * PIECE_BYTES) as u64 });
            arrived.extend(setup.phone.next_piece(1));
        }
        assert_eq!(arrived, content);
        setup.phone.request(0, FromPhone::FileReceived { file: 1, bytes: content.len() as u64 });
        setup.phone.request(0, FromPhone::FileEnded { file: 1, end: FileEnd::Saved });
        let saved = setup.wait_shown(FileState::Saved);
        assert_eq!((saved.direction, saved.done), (Direction::ToPhone, content.len() as u64));
        wait_for(|| setup.host.events.lock().unwrap().contains(&Event::FileSent));
    }

    #[test]
    fn a_file_to_the_phone_can_be_refused_stopped_and_forbidden() {
        let mut setup = Setup::new("withdrawn");
        let source = setup.dir.join("letter.pdf");
        fs::write(&source, content(PIECE_BYTES * 4)).unwrap();
        let withdrawn = |setup: &mut Setup, file: u64, key: &str| {
            let frame: Value = setup.phone.next();
            assert_eq!((&frame["type"], &frame["file"], &frame["message"]["key"]), (&json!("fileWithdrawn"), &json!(file), &json!(key)));
        };
        let offer = |setup: &mut Setup| {
            setup.here().offer_file(&source).unwrap();
            setup.phone.next()["file"].as_u64().unwrap()
        };

        let first = offer(&mut setup);
        setup.phone.request(0, FromPhone::FileEnded { file: first, end: FileEnd::Declined });
        assert_eq!(setup.wait_shown(FileState::Failed).message.unwrap().key, DECLINED_ON_PHONE);

        let second = offer(&mut setup);
        assert_eq!(second, first + 1);
        setup.here().end_file(Direction::ToPhone, second);
        withdrawn(&mut setup, second, CANCELLED);
        assert_eq!(setup.shown().state, FileState::Closed);
        setup.phone.request(0, FromPhone::TakeFile { file: second });
        setup.is_alive();

        // The role lost `mobile.files` between the offer and the answer.
        let third = offer(&mut setup);
        setup.host.files_denied.store(true, Ordering::SeqCst);
        setup.phone.request(0, FromPhone::TakeFile { file: third });
        withdrawn(&mut setup, third, "roles.errors.denied");
        setup.host.files_denied.store(false, Ordering::SeqCst);

        // It got shorter since it was offered.
        let fourth = offer(&mut setup);
        fs::write(&source, "short").unwrap();
        setup.phone.request(0, FromPhone::TakeFile { file: fourth });
        withdrawn(&mut setup, fourth, UNREADABLE);
        setup.is_alive();
    }

    #[test]
    fn names_from_the_phone_are_made_safe() {
        for (name, clean) in [
            ("scan.pdf", "scan.pdf"),
            ("عکس بیمار\u{200c}ها.jpg", "عکس بیمار\u{200c}ها.jpg"),
            ("..\\..\\Windows\\a.txt", "a.txt"),
            ("/etc/passwd", "passwd"),
            ("a:b?.txt", "a_b_.txt"),
            ("a\u{202e}fdp.exe", "afdp.exe"),
            ("a.pdf. .", "a.pdf"),
            ("con.txt", "_con.txt"),
            ("LPT1", "_LPT1"),
            ("console.txt", "console.txt"),
            ("", "file"),
            ("..", "file"),
            ("x/", "file"),
        ] {
            assert_eq!(clean_name(name), clean, "{name:?}");
        }
        let long = clean_name(&format!("{}.pdf", "ن".repeat(500)));
        assert!(long.chars().count() == MAX_NAME_CHARS && long.ends_with(".pdf"));
        assert!(clean_name(&format!("a.{}", "x".repeat(500))).chars().count() <= MAX_NAME_CHARS);
    }
}

//! The phone bridge (mobile spec FR-1..FR-20): lets the phone app use «دندان هوشمند» in the session
//! of the colleague logged in here, over an encrypted link (phone_channel.rs). It has its own
//! listener and lifecycle, apart from LAN messaging (`messages.use`, lan.rs): it listens while the
//! app runs, and completes a handshake only while a colleague is logged in and unlocked.
//!
//! - One phone per computer session (FR-16): a new connection replaces the old one.
//! - The connection ends at once when the session locks, logs out, switches user or ends, when the
//!   role loses `mobile.use` (FR-17, `apply`), or when either side disconnects it (FR-18, FR-31). A dropped
//!   link does not end it: the phone, locked or out of reach for hours, comes back with a single-use resume secret
//!   (FR-19, RC-5) and gets the frames it missed, numbered and kept in memory (`Outbox`), or its
//!   conversation anew. Away for 5 minutes, it lets go of its conversation (FR-29d). What it attached and did
//!   not use goes with the link (phone_media.rs).
//! - Phone password attempts and QR codes follow phone_guard.rs. A QR code is only for a phone that logged in here
//!   with the password before (phone_keys.rs), until the colleague removes it from their phones.
//! - Before a phone is connected: at most `MAX_UNCONNECTED` links, small frames, 10 s for the handshake
//!   and the first request together (RC-6).
//!
//! The bridge never calls the app (`Host`) while holding its own lock, so the app may call the
//! bridge while holding the session's.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use phone_protocol::media::{Kind, Piece};
use zeroize::Zeroizing;

use crate::lan_channel::ChannelError;
use crate::message::Message;
use crate::peer_identity::PeerIdentity;
use crate::phone_channel::{
    self, AboutPhone, Conversation, FromPhone, Incoming, Numbered, Password, PhoneKey, Receiver, Request, ResumeSecret, Sender, Status, ToPhone, HANDSHAKE_TIMEOUT,
};
use crate::phone_files::{self, FileView, Files};
use crate::phone_guard::{self, LoginGuard, QrFailure, QrGuard};
use crate::phone_keys::{self, Device, NewKey, StoredId};
use crate::phone_link::{Link, LAST_FRAME_TIME};
use crate::phone_media::{self, Added, Attachment, Attachments, Broken};
use crate::secure;

/// The TCP port of the bridge when it is free (otherwise any: the presence record carries it).
const PORT: u16 = 47616;
/// Links not connected yet, at most (RC-6).
const MAX_UNCONNECTED: usize = 8;
/// A phone away this long lets go of its idle conversation (FR-29d, `PHONE_HOLD_MINUTES`).
const HOLD_LIMIT: Duration = Duration::from_secs(5 * 60);
/// A connected phone pings every 10 s; silent this long, its link counts as dropped.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
/// How often the listener and a link waiting for a QR scan look at the state.
const POLL: Duration = Duration::from_millis(250);
const QR_POLL: Duration = Duration::from_secs(1);
const RESUME_SECRET_BYTES: usize = 32;
/// Frames kept for a phone whose link drops. A phone further behind gets its conversation anew instead.
const KEPT_FRAMES: usize = 256;
/// Requests of one phone running at the same time, at most.
const MAX_RUNNING_REQUESTS: usize = 8;
/// The answer to a request over that limit.
const BUSY: &str = "assistant.errors.busy";
/// The presence record's service type (FR-1): its instance and host names are random, it carries no
/// name, username or clinic, only the port.
pub const SERVICE_TYPE: &str = "_dentalphone._tcp.local.";

/// Locale keys the phone shows (spec "Languages and text").
pub const NOT_OPEN: &str = "mobile.errors.notOpen";
pub const WRONG_PASSWORD: &str = "mobile.errors.wrongPassword";
pub const TOO_MANY_ATTEMPTS: &str = "mobile.errors.tooManyAttempts";
pub const ROLE_NOT_ALLOWED: &str = "mobile.errors.roleNotAllowed";
pub const QR_BUSY: &str = "mobile.errors.qrBusy";
pub const QR_INVALID: &str = "mobile.errors.qrInvalid";
pub const QR_CANCELLED: &str = "mobile.errors.qrCancelled";
/// The phone asked for a QR code with a key unknown here: it logs in with the password first.
pub const PHONE_UNKNOWN: &str = "mobile.errors.phoneUnknown";
pub const ENDED_LOCKED: &str = "mobile.ended.locked";
pub const ENDED_LOST: &str = "mobile.ended.lost";
pub const ENDED_REPLACED: &str = "mobile.ended.replaced";
pub const ENDED_BY_COMPUTER: &str = "mobile.ended.byComputer";

/// The role message of FR-7, naming the permission (AC-53, AC-54).
pub fn role_not_allowed() -> Message {
    Message::new(ROLE_NOT_ALLOWED).with("permission", crate::roles::MOBILE_USE)
}

/// The colleague logged in and unlocked here, whom the bridge serves.
#[derive(Clone)]
pub struct Wanted {
    /// Its certificate's signed username is the one a phone login must match (RC-1).
    pub identity: PeerIdentity,
    pub user_id: String,
    pub full_name: String,
    /// The session's data epoch: a restore or merge ends the phone session like a new login.
    pub epoch: u64,
    /// Whether the colleague's stored role has `mobile.use` now; without it a phone session ends (FR-17).
    pub mobile_allowed: bool,
}

impl Wanted {
    fn binding(&self) -> Binding {
        Binding { user_id: self.user_id.clone(), epoch: self.epoch, public_key: self.identity.public_key() }
    }
}

/// What a phone session is bound to (RC-5): this computer's colleague, session and certified key.
#[derive(Clone, PartialEq, Eq)]
struct Binding {
    user_id: String,
    epoch: u64,
    public_key: [u8; 32],
}

/// How a phone connected, for the log (RC-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Password,
    Qr,
}

/// A connection event for the log (FR-29e, RC-9): no password, no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Connected(Method),
    /// «قطع اتصال» on the phone.
    DisconnectedByPhone,
    /// «قطع اتصال گوشی» on the computer (FR-31).
    DisconnectedByComputer,
    /// The desktop session locked, logged out, switched user or ended.
    DisconnectedSessionEnded,
    /// `mobile.use` was removed while connected.
    DisconnectedRole,
    Replaced,
    PasswordLocked,
    QrIssued,
    /// A file from the phone was saved here.
    FileReceived,
    /// The phone saved a file from here.
    FileSent,
}

impl Event {
    /// The `outcome` of its log row.
    pub fn outcome(self) -> &'static str {
        match self {
            Event::Connected(Method::Password) => "connected_password",
            Event::Connected(Method::Qr) => "connected_qr",
            Event::DisconnectedByPhone => "disconnected_phone",
            Event::DisconnectedByComputer => "disconnected_computer",
            Event::DisconnectedSessionEnded => "disconnected_session",
            Event::DisconnectedRole => "disconnected_role",
            Event::Replaced => "replaced",
            Event::PasswordLocked => "password_locked",
            Event::QrIssued => "qr_issued",
            Event::FileReceived => "file_received",
            Event::FileSent => "file_sent",
        }
    }
}

/// The QR screen to show over the app window (FR-11), or None to close it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrScreen {
    /// The text to draw as a QR code.
    pub text: String,
    pub full_name: String,
    pub seconds: u64,
}

/// What a phone starts with after a login, or when it comes back holding nothing.
#[derive(Default)]
pub struct Opened {
    /// The conversation it shows (FR-22), already its own (`Phone::show`) unless it is busy here.
    pub conversation: Option<Conversation>,
    /// The last frame `conversation` holds already (`Phone::last_seq`, read with it).
    pub seen: u64,
}

/// What the bridge needs from the app (lib.rs).
pub trait Host: Send + Sync + 'static {
    /// Checks `password` against the open session of `user` (never the desktop's counting path).
    fn verify_password(&self, user: &Wanted, password: &str) -> Result<(), Message>;
    /// Whether the session's colleague has `mobile.use` now, read from the stored role.
    fn mobile_allowed(&self) -> bool;
    /// Remembers a phone that logged in as `user_id` with the password: its key from now on, if it could be stored.
    fn remember_phone(&self, user_id: &str, device: &Device) -> Option<NewKey>;
    /// Whether `key` belongs to the phone `about`, which logged in as `user_id` before; `Err` if that cannot be told now.
    fn knows_phone(&self, user_id: &str, key: &PhoneKey, about: Option<&AboutPhone>) -> Result<bool, Message>;
    /// Notes that the remembered phone `stored` connects again without the password; false if it was removed meanwhile.
    fn phone_came(&self, user_id: &str, stored: &StoredId, about: Option<&AboutPhone>) -> Result<bool, Message>;
    /// The connected phone's link opened or ended. Called without any lock of the bridge.
    fn link_changed(&self);
    /// Whether the session's colleague has `mobile.files` now: a file from here may go to the phone.
    fn files_allowed(&self) -> bool;
    /// The phone logged in, or came back holding nothing: what it shows.
    fn connected(&self, phone: &Phone) -> Opened;
    /// What the phone's screen needs to know of the session now.
    fn status(&self) -> Status;
    /// A request of the connected phone (the assistant's commands). What it shows, then its `Done`
    /// or `Failed`, go through `Phone::send`.
    /// It runs while `running` lives.
    fn request(&self, phone: Phone, request: Request, running: Running);
    /// Writes a connection event of `user_id` to the log.
    fn record(&self, user_id: &str, event: Event);
    /// Shows or closes the QR screen. Must not wait for the main thread, which may be in `apply`.
    fn show_qr(&self, screen: Option<QrScreen>);
    /// Brings the window with the QR screen to the front, or makes its taskbar button flash (FR-11).
    fn call_attention(&self);
    /// Shows how a file on its way stands. Called under the lock of `phone_files::Files`: it must not call the bridge
    /// or wait for the session's lock.
    fn show_file(&self, file: &FileView);
    /// The phone let go of `conversation` (it disconnected, was away too long or shows another): the
    /// desktop may continue it, and a card still waiting there is dropped (FR-29b, FR-29d).
    fn detached(&self, conversation: [u8; 16]);
    /// Whether no turn runs in `conversation` and no card waits there that can still be answered.
    fn is_idle(&self, conversation: [u8; 16]) -> bool;
    /// The phone shows `Phone::shown`, which is not its own: it gets it unless the desktop is busy in it.
    fn take_over(&self, phone: &Phone);
}

/// The phone connected to this computer's session, as the app talks to it.
#[derive(Clone)]
pub struct Phone {
    session: Arc<PhoneSession>,
    shared: Arc<Shared>,
}

impl Phone {
    /// Queues a frame for the phone, or keeps it for the resume while its link is down. Never waits
    /// for the network.
    pub fn send(&self, frame: ToPhone) {
        self.session.send(frame);
    }

    /// Queues a frame that a newer one soon replaces: a phone whose link is down never gets it.
    pub fn send_passing(&self, frame: &ToPhone) {
        self.session.tell_now(&mut self.session.outbox.lock().unwrap(), frame);
    }

    /// What the requests `attached` brought, in that order, and forgets every other attachment; refused when one of them
    /// is not here (any more).
    pub fn take_attachments(&self, attached: &[u64]) -> Result<Vec<Attachment>, Message> {
        self.session.outbox.lock().unwrap().attachments.take(attached).ok_or_else(|| Message::new(phone_media::UNEXPECTED))
    }

    /// Whether this phone's connection is still open and belongs to the session of `user_id` at
    /// `epoch`: a request that outlived its connection never runs in another colleague's session.
    pub fn serves(&self, user_id: &str, epoch: u64) -> bool {
        let binding = &self.session.binding;
        !self.session.over.load(Ordering::SeqCst) && binding.user_id == user_id && binding.epoch == epoch
    }

    /// The conversation the phone has: the desktop only reads it (FR-29d).
    pub fn conversation(&self) -> Option<[u8; 16]> {
        self.session.shown.lock().unwrap().filter(|shown| shown.held).map(|shown| shown.conversation)
    }

    /// The conversation on the phone's screen, its own or not.
    pub fn shown(&self) -> Option<[u8; 16]> {
        self.session.shown.lock().unwrap().map(|shown| shown.conversation)
    }

    /// The phone shows `conversation` from now on, as its own when `held`, or nothing. Returns the one it had
    /// and lets go of, for `let_go`. Calls nobody: safe while holding the session's lock.
    #[must_use]
    pub fn show(&self, conversation: Option<[u8; 16]>, held: bool) -> Option<[u8; 16]> {
        let next = conversation.map(|conversation| Shown { conversation, held });
        let previous = std::mem::replace(&mut *self.session.shown.lock().unwrap(), next);
        previous.filter(|previous| previous.held && next != Some(*previous)).map(|previous| previous.conversation)
    }

    /// Tells the host that the phone no longer has `conversation`. Never while holding the session's lock.
    pub fn let_go(&self, conversation: Option<[u8; 16]>) {
        if let Some(conversation) = conversation {
            self.shared.host.detached(conversation);
        }
    }

    /// Makes `conversation` the phone's own; the previous one is let go of. Never while holding the
    /// session's lock.
    pub fn attach(&self, conversation: [u8; 16]) {
        self.let_go(self.show(Some(conversation), true));
    }

    /// The number of the last frame so far.
    pub fn last_seq(&self) -> u64 {
        self.session.outbox.lock().unwrap().last_seq
    }

    pub fn host(&self) -> &dyn Host {
        &*self.shared.host
    }

    pub fn files(&self) -> &Mutex<Files> {
        &self.session.files
    }

    /// The remembered phone it is, if it could be stored.
    pub fn stored(&self) -> Option<&StoredId> {
        self.session.stored.get()
    }

    /// The link the phone is here on, if it is.
    pub fn link(&self) -> Option<u64> {
        self.session.outbox.lock().unwrap().link.as_ref().map(|(number, _)| *number)
    }

    /// Sends a frame that counts only on `link`; false when the phone is no longer on it.
    pub fn tell_on(&self, link: u64, frame: &ToPhone) -> bool {
        self.session.on_link(link, |link| link.send(frame))
    }

    /// Sends a piece of a file on `link`, if the phone is still on it.
    pub fn send_piece(&self, link: u64, piece: Zeroizing<Vec<u8>>) {
        self.session.on_link(link, |link| link.queue(piece));
    }

    /// Notes request `id` of a file that came on `link`. It ends with its link, so it is never among those a phone that
    /// comes back still waits for. False when that link is no longer the phone's.
    pub fn note_request(&self, link: u64, id: u64) -> bool {
        self.session.outbox.lock().unwrap().note_request(link, id)
    }

    pub fn record(&self, event: Event) {
        self.shared.host.record(&self.session.binding.user_id, event);
    }

    /// Lets go of the conversation of a phone away for `HOLD_LIMIT`, and gives a phone that is here the
    /// conversation it waits for (FR-29d, FR-33).
    fn follow(&self, now: Instant) {
        let Some(shown) = *self.session.shown.lock().unwrap() else { return };
        match (shown.held, self.session.is_away(now)) {
            (true, true) if self.shared.host.is_idle(shown.conversation) => self.let_go(self.session.release(now)),
            (false, false) => self.shared.host.take_over(self),
            _ => {}
        }
    }

    /// Ends the connection because `mobile.use` was removed (AC-54).
    pub fn end_for_role(&self) {
        self.shared.end_session(self.session.id, Some(role_not_allowed()), Event::DisconnectedRole);
    }
}

pub struct PhoneSession {
    id: u64,
    binding: Binding,
    stored: OnceLock<StoredId>,
    outbox: Mutex<Outbox>,
    pub files: Mutex<Files>,
    /// Since when its link is down; None while connected.
    dropped_at: Mutex<Option<Instant>>,
    secrets: Mutex<Secrets>,
    shown: Mutex<Option<Shown>>,
    /// The connection ended (`Shared::finish`): nothing of this phone runs any more.
    over: AtomicBool,
    running: AtomicUsize,
}

/// The conversation on a phone's screen.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Shown {
    conversation: [u8; 16],
    /// Whether it is the phone's own; otherwise the desktop has it.
    held: bool,
}

type Secret = Zeroizing<[u8; RESUME_SECRET_BYTES]>;

/// What a phone comes back with (RC-5).
struct Secrets {
    current: Secret,
    /// The link that carries `current` to the phone; 0: the one of the login.
    link: u64,
    /// The one that opened `link`: still good until the phone is heard on it, because the answer may be lost
    /// with it (FR-19, AC-82). Never after.
    previous: Option<Secret>,
}

impl Secrets {
    /// The secret that `submitted` is, if it still works.
    fn matching(&self, submitted: &[u8]) -> Option<&Secret> {
        self.previous.iter().chain([&self.current]).find(|secret| phone_guard::same_secret(submitted, secret.as_slice()))
    }
}

/// A request of a phone that is running, for `MAX_RUNNING_REQUESTS`: counted until dropped.
pub struct Running(Arc<PhoneSession>);

impl Running {
    fn start(session: &Arc<PhoneSession>) -> Option<Self> {
        let running = Self(Arc::clone(session));
        (session.running.fetch_add(1, Ordering::SeqCst) < MAX_RUNNING_REQUESTS).then_some(running)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What goes to the phone: its link, and the numbered frames it may have missed.
#[derive(Default)]
struct Outbox {
    /// The link's number and its queue; None while dropped.
    link: Option<(u64, Link)>,
    /// The number of the newest link: requests of an earlier one are no longer taken.
    newest_link: u64,
    last_seq: u64,
    kept: VecDeque<(u64, ToPhone)>,
    /// The last frame that was dropped because too many were kept.
    lost_seq: u64,
    /// The last request taken from the phone, and those not ended yet.
    last_request: u64,
    running: Vec<u64>,
    /// What came on the newest link for a message not sent yet.
    attachments: Attachments,
    /// The last frame, once the connection ended: a link opened after that gets only this.
    ended: Option<ToPhone>,
}

impl Outbox {
    /// Keeps `frame` and queues it on the link; false when the link is broken. What the phone only reads is
    /// not kept: it asks again.
    fn push(&mut self, frame: ToPhone) -> bool {
        if self.ended.is_some() {
            return true;
        }
        if matches!(frame, ToPhone::Conversations { .. } | ToPhone::Messages { .. } | ToPhone::Suggestions { .. }) {
            return self.link.as_ref().is_none_or(|(_, link)| link.send(&frame));
        }
        if let ToPhone::Done { request } | ToPhone::Failed { request, .. } = &frame {
            self.running.retain(|running| running != request);
        }
        if matches!(frame, ToPhone::Conversation(_)) {
            // It replaces everything shown so far, so of that only answers are still needed.
            self.kept.retain(|(_, frame)| is_answer(frame));
        }
        self.last_seq += 1;
        if self.kept.len() == KEPT_FRAMES {
            self.lost_seq = self.kept.pop_front().map_or(0, |(seq, _)| seq);
        }
        self.kept.push_back((self.last_seq, frame));
        let (seq, frame) = self.kept.back().expect("just pushed");
        self.link.as_ref().is_none_or(|(_, link)| link.send(&Numbered { seq: *seq, frame }))
    }

    /// Takes request `id` that came on `link`; false when the phone has a newer link already and was told that
    /// this one never arrived.
    fn take_request(&mut self, link: u64, id: u64) -> bool {
        let taken = self.note_request(link, id);
        if taken {
            self.running.push(id);
        }
        taken
    }

    /// `take_request` for one that does not outlive its link.
    fn note_request(&mut self, link: u64, id: u64) -> bool {
        if self.ended.is_some() || self.newest_link != link {
            return false;
        }
        self.last_request = self.last_request.max(id);
        true
    }

    /// Forgets what the phone attached; what was still coming fails.
    fn drop_attachments(&mut self) -> bool {
        let coming = self.attachments.clear();
        coming.is_none_or(|request| self.push(ToPhone::Failed { request, message: Message::new(phone_media::UNEXPECTED) }))
    }

    /// Whether every frame after `seq` that is still needed is kept.
    fn reaches_back_to(&self, seq: u64) -> bool {
        (self.lost_seq..=self.last_seq).contains(&seq)
    }
}

/// Whether `frame` ends a request of the phone, or is what that request was for.
fn is_answer(frame: &ToPhone) -> bool {
    matches!(frame, ToPhone::Done { .. } | ToPhone::Failed { .. } | ToPhone::Transcript { .. })
}

impl PhoneSession {
    fn new(id: u64, binding: Binding) -> Self {
        Self {
            id,
            binding,
            stored: OnceLock::new(),
            outbox: Mutex::default(),
            files: Mutex::default(),
            dropped_at: Mutex::default(),
            secrets: Mutex::new(Secrets { current: secure::random_bytes(), link: 0, previous: None }),
            shown: Mutex::default(),
            over: AtomicBool::new(false),
            running: AtomicUsize::new(0),
        }
    }

    /// Opens link `number` to the phone: `hello` first, then the frames after `seen`, and to a phone that
    /// shows its conversation anew also every answer kept. An earlier link is cut. A session that ended
    /// meanwhile only says so.
    fn open(&self, number: u64, sender: Sender, hello: Hello) -> std::io::Result<()> {
        let link = Link::start(sender)?;
        let mut files = self.files.lock().unwrap();
        let mut outbox = self.outbox.lock().unwrap();
        if let Some(ended) = &outbox.ended {
            link.end_with(ended);
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        // The phone tried again meanwhile and has a newer secret: this link would only cut that one.
        let secret_link = self.secrets.lock().unwrap().link;
        if secret_link != 0 && secret_link != number {
            link.cut();
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        outbox.drop_attachments();
        link.send(&ToPhone::Connected {
            full_name: hello.full_name,
            computer: hello.computer,
            resume_secret: hello.resume_secret,
            resumed: hello.resumed,
            last_seq: hello.opened.seen,
            last_request: outbox.last_request,
            running: outbox.running.clone(),
            status: hello.status,
            conversation: hello.opened.conversation,
            file_offer: files.move_offer(number),
            phone_key: hello.phone_key,
            suggestions: true,
        });
        for (seq, frame) in outbox.kept.iter().filter(|(seq, frame)| *seq > hello.opened.seen || (!hello.resumed && is_answer(frame))) {
            link.send(&Numbered { seq: *seq, frame });
        }
        outbox.newest_link = number;
        *self.dropped_at.lock().unwrap() = None;
        if let Some((_, earlier)) = outbox.link.replace((number, link)) {
            earlier.cut();
        }
        Ok(())
    }

    /// Link `link` ended at `at` without the connection ending (FR-19). Nothing happens if the phone
    /// came back on another link already.
    fn dropped(&self, link: u64, at: Instant) {
        let mut outbox = self.outbox.lock().unwrap();
        if outbox.ended.is_some() || outbox.link.as_ref().is_some_and(|(current, _)| *current != link) {
            return;
        }
        if let Some((_, link)) = outbox.link.take() {
            link.cut();
        }
        outbox.drop_attachments();
        // An earlier time stays: the link was found broken before its reading half ended.
        self.dropped_at.lock().unwrap().get_or_insert(at);
    }

    /// Whether its link has been down for `HOLD_LIMIT`.
    fn is_away(&self, now: Instant) -> bool {
        self.dropped_at.lock().unwrap().is_some_and(|at| now.duration_since(at) >= HOLD_LIMIT)
    }

    /// The conversation of a phone still away is no longer its own; it stays the one it shows. Under the lock
    /// of `dropped_at`, so not while the phone comes back (`renew_secret`).
    fn release(&self, now: Instant) -> Option<[u8; 16]> {
        let dropped_at = self.dropped_at.lock().unwrap();
        dropped_at.filter(|at| now.duration_since(*at) >= HOLD_LIMIT)?;
        let mut shown = self.shown.lock().unwrap();
        let held = shown.as_mut().filter(|shown| shown.held)?;
        held.held = false;
        Some(held.conversation)
    }

    fn take_request(&self, link: u64, id: u64) -> bool {
        self.outbox.lock().unwrap().take_request(link, id)
    }

    /// The phone announces an attachment on `link`; false when that breaks the link.
    fn announce(&self, link: u64, id: u64, kind: Kind, size: usize, status: &Status) -> bool {
        let mut outbox = self.outbox.lock().unwrap();
        if !outbox.take_request(link, id) {
            return false;
        }
        match outbox.attachments.announce(id, kind, size, status) {
            Ok(None) => {}
            Ok(Some(message)) => self.push(&mut outbox, ToPhone::Failed { request: id, message }),
            Err(Broken) => return false,
        }
        true
    }

    /// Adds a piece that came on `link`; false when that breaks the link.
    fn add_piece(&self, link: u64, piece: &Piece) -> bool {
        let mut outbox = self.outbox.lock().unwrap();
        if outbox.newest_link != link {
            return false;
        }
        let request = piece.request;
        match outbox.attachments.add(piece) {
            Ok(Added::Part(bytes)) => self.tell_now(&mut outbox, &ToPhone::Received { request, bytes }),
            Ok(Added::Complete) => self.push(&mut outbox, ToPhone::Done { request }),
            Ok(Added::WrongContent) => self.push(&mut outbox, ToPhone::Failed { request, message: Message::new(phone_media::UNEXPECTED) }),
            Ok(Added::Ignored) => {}
            Err(Broken) => return false,
        }
        true
    }

    /// The phone stopped sending what it attached, as request `id`; false when `link` is no longer its link.
    fn drop_attachments(&self, link: u64, id: u64) -> bool {
        let mut outbox = self.outbox.lock().unwrap();
        if !outbox.take_request(link, id) {
            return false;
        }
        outbox.drop_attachments();
        self.push(&mut outbox, ToPhone::Done { request: id });
        true
    }

    fn send(&self, frame: ToPhone) {
        self.push(&mut self.outbox.lock().unwrap(), frame);
    }

    fn push(&self, outbox: &mut Outbox, frame: ToPhone) {
        if !outbox.push(frame) {
            self.link_broken(outbox);
        }
    }

    /// Sends a frame that counts only on this link: not numbered, a resuming phone does not need it.
    fn tell_now(&self, outbox: &mut Outbox, frame: &ToPhone) {
        if outbox.link.as_ref().is_some_and(|(_, link)| !link.send(frame)) {
            self.link_broken(outbox);
        }
    }

    /// Queues something on `link`; false when the phone is no longer on it.
    fn on_link(&self, link: u64, queue: impl FnOnce(&Link) -> bool) -> bool {
        let mut outbox = self.outbox.lock().unwrap();
        let Some((_, open)) = outbox.link.as_ref().filter(|(number, _)| *number == link) else { return false };
        let queued = queue(open);
        if !queued {
            self.link_broken(&mut outbox);
        }
        queued
    }

    fn pong(&self) {
        self.tell_now(&mut self.outbox.lock().unwrap(), &ToPhone::Pong);
    }

    /// The open link takes no more frames: the phone counts as dropped from now on, without waiting
    /// for the reading half to notice (up to `SILENCE_LIMIT`).
    fn link_broken(&self, outbox: &mut Outbox) {
        if let Some((_, link)) = outbox.link.take() {
            link.cut();
        }
        self.dropped_at.lock().unwrap().get_or_insert(Instant::now());
    }

    /// Ends the link, telling the phone why (None: it asked), without waiting for the network. Returns
    /// the ending link, if one was open.
    fn close(&self, message: Option<Message>) -> Option<Link> {
        let ended = ToPhone::Ended { message };
        let mut outbox = self.outbox.lock().unwrap();
        let link = outbox.link.take().map(|(_, link)| link);
        if let Some(link) = &link {
            link.end_with(&ended);
        }
        outbox.kept.clear();
        outbox.attachments.clear();
        outbox.ended = Some(ended);
        link
    }

    fn resume_secret(&self) -> String {
        hex::encode(self.secrets.lock().unwrap().current.as_slice())
    }

    /// The phone comes back on `link`: the next secret if `submitted` still works (RC-5).
    fn renew_secret(&self, submitted: &[u8], link: u64) -> Option<String> {
        let mut secrets = self.secrets.lock().unwrap();
        let used = secrets.matching(submitted)?.clone();
        *secrets = Secrets { current: secure::random_bytes(), link, previous: Some(used) };
        // Back from now on: its conversation is not taken away while its link opens.
        *self.dropped_at.lock().unwrap() = None;
        Some(hex::encode(secrets.current.as_slice()))
    }

    /// The phone was heard on `link`, so it has the secret that link brought: only that one works now.
    fn confirm_secret(&self, link: u64) {
        let mut secrets = self.secrets.lock().unwrap();
        if secrets.link == link {
            secrets.previous = None;
        }
    }
}

/// The first frame of a link, but for what only the outbox knows.
struct Hello {
    full_name: String,
    computer: String,
    resume_secret: String,
    /// The phone keeps its screen; otherwise it shows `opened`.
    resumed: bool,
    status: Status,
    opened: Opened,
    phone_key: Option<String>,
}

#[derive(Default)]
struct State {
    wanted: Option<Wanted>,
    logins: LoginGuard,
    qr: QrGuard,
    /// The link whose QR code «انصراف» burnt, until it is told.
    qr_cancelled_link: Option<u64>,
    session: Option<Arc<PhoneSession>>,
    /// The session that ended last, and why: a phone that was away learns it (FR-17).
    last_ended: Option<(Arc<PhoneSession>, Option<Message>)>,
}

struct Shared {
    host: Arc<dyn Host>,
    computer: String,
    state: Mutex<State>,
    /// Held from the attempt check to the counting of a wrong password: one password check at a
    /// time, so parallel links get no more guesses than one (RC-3).
    password_check: Mutex<()>,
    /// Held while the QR screen opens or closes, so it never opens after its code was burnt.
    qr_screen: Mutex<()>,
    unconnected: AtomicUsize,
    next_id: AtomicU64,
}

/// The bridge, for the whole app.
pub struct PhoneBridge {
    shared: Arc<Shared>,
    port: u16,
    /// Advertises the presence record while it lives.
    _presence: Option<mdns_sd::ServiceDaemon>,
}

impl PhoneBridge {
    /// Starts listening for phones; `computer`: the Windows hostname shown on the phone (FR-6).
    pub fn start(host: Arc<dyn Host>, computer: String) -> std::io::Result<Self> {
        // Unit tests stay on this computer: listening for others may raise a Windows firewall prompt.
        let listener = if cfg!(test) {
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        } else {
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)).or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))?
        };
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            host,
            computer,
            state: Mutex::new(State::default()),
            password_check: Mutex::new(()),
            qr_screen: Mutex::new(()),
            unconnected: AtomicUsize::new(0),
            next_id: AtomicU64::new(1),
        });
        let accepting = Arc::clone(&shared);
        thread::Builder::new().name("phone-bridge".into()).spawn(move || accepting.accept_loop(&listener))?;
        // Unit tests run many bridges on loopback: no multicast from them.
        let presence = if cfg!(test) { None } else { advertise(port).inspect_err(|e| eprintln!("Phone bridge: no presence record: {e}")).ok() };
        Ok(Self { shared, port, _presence: presence })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Matches the bridge to the open session (None: logged out or locked). A session that is no
    /// longer the same, or whose role lost `mobile.use`, ends at once (FR-17), as does the QR screen. Called
    /// every second, it also closes an expired QR code and moves conversations between the phone and the
    /// desktop (`Phone::follow`). Never waits for a phone's network. Calls the host, so never while holding
    /// the session's lock.
    pub fn apply(&self, wanted: Option<Wanted>) {
        self.apply_at(wanted, Instant::now());
    }

    fn apply_at(&self, wanted: Option<Wanted>, now: Instant) {
        let (ended, not_allowed, qr_closed) = {
            let mut state = self.shared.state.lock().unwrap();
            let binding = wanted.as_ref().map(Wanted::binding);
            let ended = state.session.take_if(|session| binding.as_ref() != Some(&session.binding));
            let not_allowed = state.session.take_if(|_| wanted.as_ref().is_some_and(|wanted| !wanted.mobile_allowed));
            let same_user = matches!((&state.wanted, &wanted), (Some(old), Some(new)) if old.binding() == new.binding());
            let qr_closed = if same_user { state.qr.expire(now) } else { state.qr.burn() };
            state.wanted = wanted;
            (ended, not_allowed, qr_closed)
        };
        if let Some(session) = ended {
            self.shared.finish(&session, Some(Message::new(ENDED_LOCKED)), Event::DisconnectedSessionEnded);
        }
        if let Some(session) = not_allowed {
            self.shared.finish(&session, Some(role_not_allowed()), Event::DisconnectedRole);
        }
        if qr_closed {
            self.shared.close_qr_screen();
        }
        if let Some(phone) = self.phone() {
            phone.follow(now);
        }
    }

    /// The app closes: the phone is told that the connection is gone (AC-41). Waits for that frame and for an
    /// unfinished file to be deleted, `LAST_FRAME_TIME` each at most: the process ends right after.
    pub fn close(&self) {
        let session = self.shared.state.lock().unwrap().session.take();
        let unfinished = session.as_ref().and_then(|session| session.end_files(&*self.shared.host));
        let link = session.and_then(|session| {
            self.shared.finish(&session, Some(Message::new(ENDED_LOST)), Event::DisconnectedSessionEnded)
        });
        self.apply(None);
        if let Some(link) = link {
            link.wait_done();
        }
        if let Some(unfinished) = unfinished {
            // Fails when it closes: the unfinished file is deleted.
            let _ = unfinished.recv_timeout(LAST_FRAME_TIME);
        }
    }

    /// The phone of the open session, if any, also while it is away.
    pub fn phone(&self) -> Option<Phone> {
        let session = self.shared.state.lock().unwrap().session.clone()?;
        Some(Phone { session, shared: Arc::clone(&self.shared) })
    }

    /// «قطع اتصال گوشی» on the computer (FR-31): linked or away, the phone comes back only with a login.
    pub fn disconnect(&self) {
        if let Some(phone) = self.phone() {
            self.shared.end_session(phone.session.id, Some(Message::new(ENDED_BY_COMPUTER)), Event::DisconnectedByComputer);
        }
    }

    /// Ends the connection of the remembered phone `stored`, if it is the one connected.
    pub fn disconnect_stored(&self, stored: &StoredId) {
        if self.phone().is_some_and(|phone| phone.stored() == Some(stored)) {
            self.disconnect();
        }
    }

    /// «انصراف» on the computer's QR screen (FR-13).
    pub fn cancel_qr(&self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.qr_cancelled_link = state.qr.link();
            state.qr.cancel(Instant::now());
        }
        self.shared.close_qr_screen();
    }
}

impl Shared {
    fn accept_loop(self: Arc<Self>, listener: &TcpListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) => self.take(stream),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(e) => {
                    eprintln!("Phone bridge: accept failed: {e}");
                    thread::sleep(POLL);
                }
            }
        }
    }

    fn take(self: &Arc<Self>, stream: TcpStream) {
        if self.unconnected.fetch_add(1, Ordering::SeqCst) >= MAX_UNCONNECTED {
            self.unconnected.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let shared = Arc::clone(self);
        let spawned = thread::Builder::new().name("phone-link".into()).spawn(move || {
            let mut counted = Unconnected(Some(&shared.unconnected));
            if let Err(e) = shared.serve(stream, &mut counted) {
                if !matches!(e, ChannelError::Io(_)) {
                    eprintln!("Phone link closed: {e}");
                }
            }
        });
        if spawned.is_err() {
            self.unconnected.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn wanted(&self) -> Option<Wanted> {
        self.state.lock().unwrap().wanted.clone()
    }

    /// One link: handshake, one pre-login request, then the connection if it succeeds. The handshake
    /// and the request share one deadline (RC-6).
    fn serve(self: &Arc<Self>, stream: TcpStream, counted: &mut Unconnected) -> Result<(), ChannelError> {
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        stream.set_nonblocking(false)?;
        let wanted = self.wanted();
        let (mut sender, mut receiver) = phone_channel::accept(stream, wanted.as_ref().map(|w| &w.identity), deadline)?;
        let wanted = wanted.expect("accept refuses without a session");
        let mobile_allowed = self.host.mobile_allowed();
        sender.send(&ToPhone::Welcome { computer: self.computer.clone(), mobile_allowed })?;
        let link = self.next_id.fetch_add(1, Ordering::SeqCst);
        let request: FromPhone = receiver.receive_by(deadline)?;
        let (connected, came) = match request {
            FromPhone::Login { username, password, device, key, phone } => {
                (self.login(&wanted, &username, &password), Came::WithPassword(Device { model: device, key, about: phone }))
            }
            FromPhone::QrRequest { key, phone } => {
                (self.qr(&wanted, &key, phone.as_ref(), link, &mut sender, &mut receiver), Came::WithCode(phone_keys::stored_id(&key)))
            }
            FromPhone::Resume { secret, last_seq } => return self.resume(&wanted, &secret, last_seq, link, sender, receiver, counted),
            _ => return Err(ChannelError::Refused("not a pre-login request")),
        };
        match connected {
            Ok(method) => self.connect(&wanted, method, came, link, sender, receiver, counted),
            Err(message) => {
                let _ = sender.send(&ToPhone::Refused { message });
                sender.shutdown();
                Ok(())
            }
        }
    }

    /// Method (a) (FR-4, FR-9).
    fn login(&self, wanted: &Wanted, username: &str, password: &Password) -> Result<Method, Message> {
        if !phone_guard::same_username(username, &wanted.identity.certificate.username) {
            return Err(Message::new(NOT_OPEN));
        }
        let _one_at_a_time = self.password_check.lock().unwrap();
        let locked = self.state.lock().unwrap().logins.check(&wanted.user_id, Instant::now());
        if let Err(locked) = locked {
            return Err(Message::new(TOO_MANY_ATTEMPTS).with("minutes", locked.minutes()));
        }
        match self.host.verify_password(wanted, password.expose()) {
            Ok(()) if !self.host.mobile_allowed() => Err(role_not_allowed()),
            Ok(()) => Ok(Method::Password),
            Err(e) if e.key == crate::auth::WRONG_PASSWORD => {
                let lock = self.state.lock().unwrap().logins.wrong(&wanted.user_id, Instant::now());
                if lock.is_some() {
                    self.host.record(&wanted.user_id, Event::PasswordLocked);
                }
                thread::sleep(phone_guard::WRONG_ANSWER_DELAY);
                Err(Message::new(WRONG_PASSWORD))
            }
            Err(e) => Err(e),
        }
    }

    /// Method (b) (FR-11..FR-13): shows the code, then waits on this link for its scan.
    fn qr(
        &self,
        wanted: &Wanted,
        key: &PhoneKey,
        about: Option<&AboutPhone>,
        link: u64,
        sender: &mut Sender,
        receiver: &mut Receiver,
    ) -> Result<Method, Message> {
        if !self.host.mobile_allowed() {
            return Err(role_not_allowed());
        }
        // Before a code is issued: a strange phone neither opens the screen nor uses up the requests.
        let known = self.host.knows_phone(&wanted.user_id, key, about)?;
        let Some(stored) = phone_keys::stored_id(key).filter(|_| known) else {
            return Err(Message::new(PHONE_UNKNOWN));
        };
        let fingerprint = phone_guard::key_fingerprint(&wanted.identity.public_key());
        let issued = self.state.lock().unwrap().qr.issue(link, &fingerprint, Instant::now());
        let text = issued.map_err(|_| Message::new(QR_BUSY))?;
        self.host.record(&wanted.user_id, Event::QrIssued);
        if !self.open_qr_screen(link, QrScreen { text, full_name: wanted.full_name.clone(), seconds: phone_guard::QR_CODE_SECONDS }) {
            return Err(self.qr_gone(link).unwrap_or_else(|| Message::new(QR_INVALID)));
        }
        self.host.call_attention();
        if sender.send(&ToPhone::QrShown).is_err() {
            self.qr_link_closed(link);
            return Err(Message::new(QR_INVALID));
        }
        loop {
            match receiver.wait(QR_POLL) {
                Ok(false) => {
                    if let Some(message) = self.qr_gone(link) {
                        return Err(message);
                    }
                }
                Ok(true) => break,
                Err(_) => {
                    self.qr_link_closed(link);
                    return Err(Message::new(QR_INVALID));
                }
            }
        }
        let Ok(FromPhone::QrSubmit { code }) = receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT) else {
            self.qr_link_closed(link);
            return Err(Message::new(QR_INVALID));
        };
        let result = self.state.lock().unwrap().qr.submit(link, &code, Instant::now());
        self.close_qr_screen();
        match result {
            // Not if the colleague removed the phone while its code was on screen.
            Ok(()) if self.host.phone_came(&wanted.user_id, &stored, about)? => Ok(Method::Qr),
            Ok(()) => Err(Message::new(PHONE_UNKNOWN)),
            Err(QrFailure::Invalid | QrFailure::OtherPhone) => Err(Message::new(QR_INVALID)),
        }
    }

    /// Why the code of `link` is no longer on screen, if it is not (expired, cancelled, locked).
    fn qr_gone(&self, link: u64) -> Option<Message> {
        let (expired, cancelled, gone) = {
            let mut state = self.state.lock().unwrap();
            let expired = state.qr.expire(Instant::now());
            let cancelled = state.qr_cancelled_link.take_if(|cancelled| *cancelled == link).is_some();
            (expired, cancelled, state.qr.link() != Some(link))
        };
        if expired {
            self.close_qr_screen();
        }
        match (gone, cancelled) {
            (false, _) => None,
            (true, true) => Some(Message::new(QR_CANCELLED)),
            (true, false) => Some(Message::new(QR_INVALID)),
        }
    }

    /// The phone left the scanner: its code is burnt and the screen closes (FR-13).
    fn qr_link_closed(&self, link: u64) {
        let closed = self.state.lock().unwrap().qr.link_closed(link);
        if closed {
            self.close_qr_screen();
        }
    }

    /// Shows the code of `link`, unless it was burnt since it was issued; whether it shows.
    fn open_qr_screen(&self, link: u64, screen: QrScreen) -> bool {
        let _one_at_a_time = self.qr_screen.lock().unwrap();
        let issued = self.state.lock().unwrap().qr.link() == Some(link);
        if issued {
            self.host.show_qr(Some(screen));
        }
        issued
    }

    /// Closes the QR screen after its code was used or burnt, unless another phone's code took its place.
    fn close_qr_screen(&self) {
        let _one_at_a_time = self.qr_screen.lock().unwrap();
        let another = self.state.lock().unwrap().qr.link().is_some();
        if !another {
            self.host.show_qr(None);
        }
    }

    /// FR-19: the phone comes back with its secret, however long it was away. Its earlier link may still
    /// look open here: the phone notices a lost Wi-Fi first.
    #[allow(clippy::too_many_arguments)]
    fn resume(
        self: &Arc<Self>,
        wanted: &Wanted,
        secret: &ResumeSecret,
        last_seq: Option<u64>,
        link: u64,
        mut sender: Sender,
        receiver: Receiver,
        counted: &mut Unconnected,
    ) -> Result<(), ChannelError> {
        let submitted = Zeroizing::new(hex::decode(secret.expose()).unwrap_or_default());
        let session = self.state.lock().unwrap().session.clone().filter(|session| session.binding == wanted.binding());
        let Some((session, resume_secret)) = session.and_then(|session| session.renew_secret(&submitted, link).map(|next| (session, next))) else {
            let _ = sender.send(&ToPhone::Refused { message: self.end_reason(&submitted) });
            sender.shutdown();
            return Ok(());
        };
        let refused = if !self.host.mobile_allowed() {
            Some((role_not_allowed(), Event::DisconnectedRole))
        } else if session.stored.get().is_some_and(|stored| matches!(self.host.phone_came(&wanted.user_id, stored, None), Ok(false))) {
            Some((Message::new(ENDED_BY_COMPUTER), Event::DisconnectedByComputer))
        } else {
            None
        };
        if let Some((message, event)) = refused {
            // Removed while the phone was away, its role's permission or the phone itself: it gets none of what it missed.
            self.end_session(session.id, Some(message.clone()), event);
            let _ = sender.send(&ToPhone::Refused { message });
            sender.shutdown();
            return Ok(());
        }
        let phone = Phone { session, shared: Arc::clone(self) };
        // Too far behind, or holding nothing any more: its conversation anew.
        let seen = last_seq.filter(|seen| phone.session.outbox.lock().unwrap().reaches_back_to(*seen));
        let opened = seen.map_or_else(|| self.host.connected(&phone), |seen| Opened { seen, ..Opened::default() });
        let hello = self.hello(wanted, resume_secret, seen.is_some(), opened);
        self.serve_phone(&phone, link, sender, receiver, counted, hello)
    }

    /// Why the session of a phone with this secret ended, as far as this computer still knows.
    fn end_reason(&self, submitted: &[u8]) -> Message {
        let state = self.state.lock().unwrap();
        let ended = state.last_ended.as_ref().filter(|(session, _)| session.secrets.lock().unwrap().matching(submitted).is_some());
        ended.and_then(|(_, reason)| reason.clone()).unwrap_or_else(|| Message::new(ENDED_LOST))
    }

    /// A phone logged in: replaces the session's earlier phone (FR-16) and serves it.
    #[allow(clippy::too_many_arguments)]
    fn connect(
        self: &Arc<Self>,
        wanted: &Wanted,
        method: Method,
        came: Came,
        link: u64,
        mut sender: Sender,
        receiver: Receiver,
        counted: &mut Unconnected,
    ) -> Result<(), ChannelError> {
        let session = Arc::new(PhoneSession::new(self.next_id.fetch_add(1, Ordering::SeqCst), wanted.binding()));
        let replaced = {
            let mut state = self.state.lock().unwrap();
            // Not after the session locked, ended or changed while the password or code was checked.
            if state.wanted.as_ref().is_some_and(|w| w.binding() == session.binding) {
                state.logins.succeeded(&wanted.user_id);
                Ok(state.session.replace(Arc::clone(&session)))
            } else {
                Err(Message::new(NOT_OPEN))
            }
        };
        let replaced = match replaced {
            Ok(replaced) => replaced,
            Err(message) => {
                let _ = sender.send(&ToPhone::Refused { message });
                sender.shutdown();
                return Ok(());
            }
        };
        if let Some(replaced) = replaced {
            self.finish(&replaced, Some(Message::new(ENDED_REPLACED)), Event::Replaced);
        }
        let (stored, phone_key) = match came {
            Came::WithPassword(device) => self.host.remember_phone(&wanted.user_id, &device).map(|new| (new.stored, new.key)).unzip(),
            Came::WithCode(stored) => (stored, None),
        };
        if let Some(stored) = stored {
            let _ = session.stored.set(stored);
        }
        self.host.record(&wanted.user_id, Event::Connected(method));
        let phone = Phone { session, shared: Arc::clone(self) };
        let opened = self.host.connected(&phone);
        let hello = Hello { phone_key, ..self.hello(wanted, phone.session.resume_secret(), false, opened) };
        self.serve_phone(&phone, link, sender, receiver, counted, hello)
    }

    fn hello(&self, wanted: &Wanted, resume_secret: String, resumed: bool, opened: Opened) -> Hello {
        let (full_name, computer) = (wanted.full_name.clone(), self.computer.clone());
        Hello { full_name, computer, resume_secret, resumed, status: self.host.status(), opened, phone_key: None }
    }

    /// Serves a connected phone on `link` until the link ends. Dropped without an end, the phone
    /// session stays (FR-19).
    fn serve_phone(
        &self,
        phone: &Phone,
        link: u64,
        sender: Sender,
        mut receiver: Receiver,
        counted: &mut Unconnected,
        hello: Hello,
    ) -> Result<(), ChannelError> {
        receiver.connected();
        counted.release();
        if let Err(e) = phone.session.open(link, sender, hello) {
            phone.session.dropped(link, Instant::now());
            return Err(e.into());
        }
        self.host.link_changed();
        phone.session.drop_files(&*self.host, |of| of != link);
        if let Some(dropped_at) = self.read_loop(phone, link, receiver) {
            phone.session.dropped(link, dropped_at);
        }
        phone.session.drop_files(&*self.host, |of| of == link);
        self.host.link_changed();
        Ok(())
    }

    /// Runs a connected phone's requests until its link ends; returns when the link dropped, None if
    /// the phone disconnected.
    fn read_loop(&self, phone: &Phone, link: u64, mut receiver: Receiver) -> Option<Instant> {
        let mut heard = Instant::now();
        loop {
            let received = receiver.receive_incoming_by::<Request>(heard + SILENCE_LIMIT);
            if received.is_ok() {
                phone.session.confirm_secret(link);
            }
            let received = match received {
                Ok(Incoming::Frame(request)) => Ok(request),
                Ok(Incoming::Piece(piece)) => {
                    let taken = phone.file_piece(link, piece).is_ok_and(|other| other.is_none_or(|piece| phone.session.add_piece(link, &piece)));
                    if !taken {
                        return Some(Instant::now());
                    }
                    heard = Instant::now();
                    continue;
                }
                Err(e) => Err(e),
            };
            match received {
                Ok(Request { frame: FromPhone::Ping, .. }) => phone.session.pong(),
                Ok(Request { frame: FromPhone::Disconnect, .. }) => {
                    self.end_session(phone.session.id, None, Event::DisconnectedByPhone);
                    return None;
                }
                Ok(Request { id, frame: FromPhone::Attach { kind, size } }) => {
                    if !self.host.mobile_allowed() {
                        phone.end_for_role();
                        return None;
                    }
                    if !phone.session.announce(link, id, kind, size, &self.host.status()) {
                        return Some(Instant::now());
                    }
                }
                Ok(Request { id, frame: FromPhone::DropAttachments }) => {
                    if !phone.session.drop_attachments(link, id) {
                        return Some(Instant::now());
                    }
                }
                Ok(Request { id, frame }) if phone_files::is_about_file(&frame) => {
                    if !phone.file_frame(link, id, frame) {
                        return Some(Instant::now());
                    }
                }
                Ok(request) if request.frame.is_pre_login() || !phone.session.take_request(link, request.id) => return Some(Instant::now()),
                Ok(request) => match Running::start(&phone.session) {
                    Some(running) => self.host.request(phone.clone(), request, running),
                    None => phone.send(ToPhone::Failed { request: request.id, message: Message::new(BUSY) }),
                },
                // Silent for `SILENCE_LIMIT`: gone since it was last heard.
                Err(ChannelError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => return Some(heard),
                Err(_) => return Some(Instant::now()),
            }
            heard = Instant::now();
        }
    }

    /// Ends the phone session `id` if it is still the current one.
    fn end_session(&self, id: u64, message: Option<Message>, event: Event) {
        let session = self.state.lock().unwrap().session.take_if(|session| session.id == id);
        if let Some(session) = session {
            self.finish(&session, message, event);
        }
    }

    /// Closes a session already taken out of the state: tells the phone, logs, lets go of its
    /// conversation. Returns its link, still ending.
    fn finish(&self, session: &Arc<PhoneSession>, message: Option<Message>, event: Event) -> Option<Link> {
        session.over.store(true, Ordering::SeqCst);
        self.state.lock().unwrap().last_ended = Some((Arc::clone(session), message.clone()));
        let link = session.close(message);
        session.end_files(&*self.host);
        self.host.record(&session.binding.user_id, event);
        let shown = session.shown.lock().unwrap().take();
        if let Some(shown) = shown.filter(|shown| shown.held) {
            self.host.detached(shown.conversation);
        }
        link
    }
}

/// Advertises the bare presence record (FR-1): random names, the port, nothing else. The phone
/// uses it only to tell "no computer found" from "found, but no account open".
fn advertise(port: u16) -> Result<mdns_sd::ServiceDaemon, mdns_sd::Error> {
    let daemon = mdns_sd::ServiceDaemon::new()?;
    let name = hex::encode(*secure::random_bytes::<8>());
    let host = format!("{name}.local.");
    let info = mdns_sd::ServiceInfo::new(SERVICE_TYPE, &name, &host, "", port, None::<std::collections::HashMap<String, String>>)?
        .enable_addr_auto();
    daemon.register(info)?;
    Ok(daemon)
}

/// How a phone logged in.
enum Came {
    WithPassword(Device),
    /// A QR code, as the remembered phone.
    WithCode(Option<StoredId>),
}

/// Counts a link among the unconnected ones until it connects or ends (RC-6).
struct Unconnected<'a>(Option<&'a AtomicUsize>);

impl Unconnected<'_> {
    fn release(&mut self) {
        if let Some(counter) = self.0.take() {
            counter.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Unconnected<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::Read as _;
    use std::net::SocketAddr;

    use super::*;
    use crate::lan_channel::tests::{identity, server_key, CLINIC};
    use crate::phone_channel::phone::{connect, Answer};
    use crate::phone_channel::{SpeechModel, BRIDGE_VERSION};

    pub const PASSWORD: &str = "Passw0rd-user10";

    #[derive(Default)]
    pub struct FakeHost {
        denied: AtomicBool,
        pub files_denied: AtomicBool,
        pub files: Mutex<Vec<FileView>>,
        checked: AtomicUsize,
        pub events: Mutex<Vec<Event>>,
        screens: Mutex<Vec<Option<QrScreen>>>,
        requests: Mutex<Vec<Request>>,
        detached: Mutex<Vec<[u8; 16]>>,
        /// With `hold`, requests keep running until this is cleared.
        hold: AtomicBool,
        running: Mutex<Vec<Running>>,
        pub attention: AtomicUsize,
        /// A turn runs or a card waits in the phone's conversation.
        busy: AtomicBool,
        status: Mutex<Status>,
        taken_over: AtomicUsize,
        /// The keys of the phones it knows, each with its user.
        keys: Mutex<Vec<(String, String)>>,
        /// Phones cannot be stored.
        forgetful: AtomicBool,
    }

    impl Host for FakeHost {
        fn verify_password(&self, _: &Wanted, password: &str) -> Result<(), Message> {
            self.checked.fetch_add(1, Ordering::SeqCst);
            if password == PASSWORD { Ok(()) } else { Err(Message::new(crate::auth::WRONG_PASSWORD)) }
        }
        fn remember_phone(&self, user_id: &str, _: &Device) -> Option<NewKey> {
            if self.forgetful.load(Ordering::SeqCst) {
                return None;
            }
            let key = hex::encode(secure::random_bytes::<32>().as_slice());
            self.keys.lock().unwrap().push((user_id.to_owned(), key.clone()));
            Some(NewKey { stored: phone_keys::stored_id(&key.as_str().into()).unwrap(), key })
        }
        fn knows_phone(&self, user_id: &str, key: &PhoneKey, _: Option<&AboutPhone>) -> Result<bool, Message> {
            Ok(self.keys.lock().unwrap().iter().any(|(user, known)| user == user_id && known == key.expose()))
        }
        fn phone_came(&self, user_id: &str, stored: &StoredId, _: Option<&AboutPhone>) -> Result<bool, Message> {
            let keys = self.keys.lock().unwrap();
            Ok(keys.iter().any(|(user, known)| user == user_id && phone_keys::stored_id(&known.as_str().into()).as_ref() == Some(stored)))
        }
        fn link_changed(&self) {}
        fn mobile_allowed(&self) -> bool {
            !self.denied.load(Ordering::SeqCst)
        }
        fn files_allowed(&self) -> bool {
            !self.files_denied.load(Ordering::SeqCst)
        }
        fn connected(&self, phone: &Phone) -> Opened {
            phone.attach([4; 16]);
            Opened { conversation: Some(Conversation::empty("04".repeat(16))), seen: phone.last_seq() }
        }
        fn status(&self) -> Status {
            self.status.lock().unwrap().clone()
        }
        fn request(&self, phone: Phone, request: Request, running: Running) {
            if self.hold.load(Ordering::SeqCst) {
                self.running.lock().unwrap().push(running);
            }
            phone.send(ToPhone::Done { request: request.id });
            self.requests.lock().unwrap().push(request);
        }
        fn record(&self, _: &str, event: Event) {
            self.events.lock().unwrap().push(event);
        }
        fn show_qr(&self, screen: Option<QrScreen>) {
            self.screens.lock().unwrap().push(screen);
        }
        fn call_attention(&self) {
            self.attention.fetch_add(1, Ordering::SeqCst);
        }
        fn show_file(&self, file: &FileView) {
            self.files.lock().unwrap().push(file.clone());
        }
        fn detached(&self, conversation: [u8; 16]) {
            self.detached.lock().unwrap().push(conversation);
        }
        fn is_idle(&self, _: [u8; 16]) -> bool {
            !self.busy.load(Ordering::SeqCst)
        }
        fn take_over(&self, phone: &Phone) {
            self.taken_over.fetch_add(1, Ordering::SeqCst);
            phone.attach(phone.shown().unwrap());
        }
    }

    pub fn wanted(user: u8, epoch: u64) -> Wanted {
        let (server, _) = server_key();
        let identity = identity(&server, CLINIC, 1, user, 2000);
        Wanted {
            full_name: identity.certificate.full_name.clone(),
            user_id: hex::encode(&identity.certificate.user_id),
            identity,
            epoch,
            mobile_allowed: true,
        }
    }

    pub fn bridge() -> (PhoneBridge, Arc<FakeHost>, SocketAddr) {
        let host = Arc::new(FakeHost::default());
        let bridge = PhoneBridge::start(Arc::clone(&host) as Arc<dyn Host>, "DESKTOP-TEST".into()).unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], bridge.port()));
        (bridge, host, address)
    }

    pub struct TestPhone {
        sender: Sender,
        receiver: Receiver,
    }

    impl TestPhone {
        fn open(address: SocketAddr) -> Result<TestPhone, String> {
            let (_, public) = server_key();
            match connect(TcpStream::connect(address).unwrap(), &public, 1000, BRIDGE_VERSION, Instant::now() + HANDSHAKE_TIMEOUT).map_err(|e| e.to_string())? {
                Answer::Open { sender, receiver, .. } => Ok(TestPhone { sender, receiver }),
                other => Err(format!("{other:?}")),
            }
        }
        fn send(&mut self, frame: &FromPhone) {
            self.sender.send(frame).unwrap();
        }
        pub fn request(&mut self, id: u64, frame: FromPhone) {
            self.sender.send(&Request { id, frame }).unwrap();
        }
        pub fn resume(address: SocketAddr, secret: &str, last_seq: impl Into<Option<u64>>) -> (TestPhone, serde_json::Value) {
            let mut phone = Self::open(address).unwrap();
            phone.send(&FromPhone::Resume { secret: secret.into(), last_seq: last_seq.into() });
            let answer = phone.next();
            (phone, answer)
        }
        /// A phone that `host` knows as user 10's asks for a QR code.
        fn ask_for_code(address: SocketAddr, host: &FakeHost) -> TestPhone {
            let key = host.remember_phone(&hex::encode([10; 16]), &Device { model: "Pixel".into(), key: None, about: None }).unwrap().key;
            let mut phone = Self::open(address).unwrap();
            phone.send(&FromPhone::QrRequest { key: key.as_str().into(), phone: None });
            phone
        }
        pub fn next(&mut self) -> serde_json::Value {
            self.receiver.receive(Duration::from_secs(5)).unwrap()
        }
        pub fn piece(&mut self, request: u64, bytes: &[u8]) {
            self.sender.send_plain(&phone_protocol::media::piece_frame(request, bytes)).unwrap();
        }
        /// The next frame, a piece of file `file`.
        pub fn next_piece(&mut self, file: u64) -> Vec<u8> {
            match self.receiver.receive_incoming_by::<serde_json::Value>(Instant::now() + Duration::from_secs(5)).unwrap() {
                Incoming::Piece(piece) if piece.request == file => piece.bytes().to_vec(),
                Incoming::Piece(piece) => panic!("a piece of {}", piece.request),
                Incoming::Frame(frame) => panic!("{frame}"),
            }
        }
        pub fn login(address: SocketAddr, username: &str, password: &str) -> (TestPhone, serde_json::Value) {
            let mut phone = Self::open(address).unwrap();
            phone.send(&FromPhone::Login { username: username.into(), password: password.into(), device: "Pixel".into(), key: None, phone: None });
            let answer = phone.next();
            (phone, answer)
        }
    }

    pub fn wait_for(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(5), "timed out");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn nobody_logged_in_means_no_handshake() {
        let (_bridge, _, address) = bridge();
        assert_eq!(TestPhone::open(address).err().as_deref(), Some("NoAccount"));
    }

    /// AC-1, AC-3, AC-53: right password connects (case-insensitive username), wrong one does not,
    /// a role without mobile.use is told so after the right password.
    #[test]
    fn password_login_connects_only_with_the_right_password_and_role() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));

        let (_, answer) = TestPhone::login(address, "User10", "wrong");
        assert_eq!((answer["type"].as_str(), answer["message"]["key"].as_str()), (Some("refused"), Some(WRONG_PASSWORD)));
        let (_, answer) = TestPhone::login(address, "someone.else", PASSWORD);
        assert_eq!(answer["message"]["key"], NOT_OPEN);

        host.denied.store(true, Ordering::SeqCst);
        let (_, answer) = TestPhone::login(address, "user10", PASSWORD);
        assert_eq!(answer["message"]["key"], ROLE_NOT_ALLOWED);
        assert_eq!(answer["message"]["params"]["permission"], "mobile.use");
        host.denied.store(false, Ordering::SeqCst);

        let (mut phone, answer) = TestPhone::login(address, "USER10", PASSWORD);
        assert_eq!(answer["type"], "connected");
        assert_eq!(answer["fullName"], "User 10");
        assert_eq!(answer["computer"], "DESKTOP-TEST");
        assert_eq!(answer["resumeSecret"].as_str().unwrap().len(), RESUME_SECRET_BYTES * 2);
        assert!(bridge.phone().unwrap().conversation() == Some([4; 16]));
        assert_eq!((answer["resumed"].as_bool(), answer["offline"].as_bool()), (Some(false), Some(false)));
        phone.request(7, FromPhone::Send { text: "hello".into(), time_zone: "Asia/Tehran".into(), photos: Vec::new() });
        let done = phone.next();
        assert_eq!((done["type"].as_str(), done["request"].as_u64(), done["seq"].as_u64()), (Some("done"), Some(7), Some(1)));
        assert_eq!(host.requests.lock().unwrap().len(), 1);
        phone.send(&FromPhone::Ping);
        assert_eq!(phone.next(), serde_json::json!({ "type": "pong" }));
        assert!(host.events.lock().unwrap().contains(&Event::Connected(Method::Password)));
    }

    /// AC-5, AC-6: the phone counter locks phone logins only; the right password is refused meanwhile.
    #[test]
    fn five_wrong_passwords_lock_phone_logins() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let started = Instant::now();
        // In parallel, more links than attempts: still only 5 guesses are checked (SEC D-2).
        let guesses: Vec<_> = (0..phone_guard::PHONE_LOGIN_ATTEMPTS + 2)
            .map(|_| {
                thread::spawn(move || {
                    let mut phone = TestPhone::open(address).unwrap();
                    phone.send(&FromPhone::Login { username: "user10".into(), password: "wrong".into(), device: "Pixel".into(), key: None, phone: None });
                    let answer: serde_json::Value = phone.receiver.receive(Duration::from_secs(20)).unwrap();
                    answer["message"]["key"].as_str().unwrap().to_owned()
                })
            })
            .collect();
        let keys: Vec<String> = guesses.into_iter().map(|guess| guess.join().unwrap()).collect();
        assert_eq!(keys.iter().filter(|key| *key == WRONG_PASSWORD).count(), phone_guard::PHONE_LOGIN_ATTEMPTS as usize, "{keys:?}");
        assert_eq!(keys.iter().filter(|key| *key == TOO_MANY_ATTEMPTS).count(), 2, "{keys:?}");
        assert!(started.elapsed() >= phone_guard::WRONG_ANSWER_DELAY * phone_guard::PHONE_LOGIN_ATTEMPTS, "1 s per wrong answer");
        let (_, answer) = TestPhone::login(address, "user10", PASSWORD);
        assert_eq!(answer["message"]["key"], TOO_MANY_ATTEMPTS);
        assert_eq!(answer["message"]["params"]["minutes"], 5);
        assert!(host.events.lock().unwrap().contains(&Event::PasswordLocked));
    }

    /// AC-40, AC-47, AC-70: a second phone replaces the first; locking the session ends the phone.
    #[test]
    fn one_phone_per_session_and_the_session_end_ends_it() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut first, _) = TestPhone::login(address, "user10", PASSWORD);
        let (mut second, answer) = TestPhone::login(address, "user10", PASSWORD);
        assert_eq!(answer["type"], "connected");
        let ended = first.next();
        assert_eq!((ended["type"].as_str(), ended["message"]["key"].as_str()), (Some("ended"), Some(ENDED_REPLACED)));

        bridge.apply(None);
        let ended = second.next();
        assert_eq!(ended["message"]["key"], ENDED_LOCKED);
        assert!(bridge.phone().is_none());
        let events = host.events.lock().unwrap().clone();
        assert!(events.contains(&Event::Replaced) && events.contains(&Event::DisconnectedSessionEnded));
        assert_eq!(host.detached.lock().unwrap().len(), 2, "both phones let go of their conversation");

        // Another colleague, or the same after a restore (new epoch), is another session.
        bridge.apply(Some(wanted(10, 1)));
        let (mut third, _) = TestPhone::login(address, "user10", PASSWORD);
        bridge.apply(Some(wanted(10, 2)));
        assert_eq!(third.next()["message"]["key"], ENDED_LOCKED);
    }

    /// FR-18: «قطع اتصال» ends the connection; the session stays.
    #[test]
    fn the_phone_disconnects() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut phone, _) = TestPhone::login(address, "user10", PASSWORD);
        phone.send(&FromPhone::Disconnect);
        wait_for(|| bridge.phone().is_none());
        assert!(host.events.lock().unwrap().contains(&Event::DisconnectedByPhone));
    }

    /// RC-1, SEC D-3: a certificate without a signed username (old server) never takes a password.
    #[test]
    fn a_certificate_without_a_username_never_checks_a_password() {
        let (bridge, host, address) = bridge();
        let mut unsigned = wanted(10, 1);
        unsigned.identity.certificate.username.clear();
        bridge.apply(Some(unsigned));
        for typed in ["", "user10"] {
            let (_, answer) = TestPhone::login(address, typed, PASSWORD);
            assert_eq!(answer["message"]["key"], NOT_OPEN, "{typed:?}");
        }
        assert_eq!(host.checked.load(Ordering::SeqCst), 0);
    }

    /// The secret of a `connected` frame.
    pub fn secret(connected: &serde_json::Value) -> String {
        connected["resumeSecret"].as_str().unwrap().to_owned()
    }

    pub fn drop_link(bridge: &PhoneBridge, phone: TestPhone) {
        phone.sender.shutdown();
        wait_for(|| bridge.phone().is_some_and(|p| p.session.dropped_at.lock().unwrap().is_some()));
    }

    /// AC-44, AC-65: a dropped phone resumes with its secret. Once it was heard with the new one, the old one is dead.
    #[test]
    fn a_dropped_phone_resumes_with_its_secret() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let first = secret(&answer);
        drop_link(&bridge, phone);

        let (mut resumed, answer) = TestPhone::resume(address, &first, 0);
        assert_eq!((answer["type"].as_str(), answer["resumed"].as_bool()), (Some("connected"), Some(true)));
        let second = secret(&answer);
        assert_ne!(second, first, "a new secret each time");
        assert!(bridge.phone().unwrap().conversation() == Some([4; 16]), "the same phone session");
        resumed.send(&FromPhone::Ping);
        assert_eq!(resumed.next()["type"], "pong");

        assert_eq!(TestPhone::resume(address, &first, 0).1["message"]["key"], ENDED_LOST);
        assert_eq!(TestPhone::resume(address, &"00".repeat(RESUME_SECRET_BYTES), 0).1["message"]["key"], ENDED_LOST);
        resumed.send(&FromPhone::Ping);
        assert_eq!(resumed.next()["type"], "pong", "neither disturbs the phone");
        assert_eq!(TestPhone::resume(address, &second, 0).1["type"], "connected");
    }

    /// The steps of a download are only for the link that is open: a phone that comes back gets what lasts.
    #[test]
    fn a_passing_frame_is_not_sent_again() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let status = |downloading| {
            ToPhone::Connectivity(Status { speech_model: SpeechModel { downloading, ..SpeechModel::default() }, ..Status::default() })
        };
        let shown = |frame: serde_json::Value| (frame["seq"].as_u64(), frame["speechModel"]["downloading"].as_u64());
        let connected = bridge.phone().unwrap();
        connected.send_passing(&status(Some(5)));
        assert_eq!(shown(phone.next()), (None, Some(5)));

        drop_link(&bridge, phone);
        connected.send_passing(&status(Some(10)));
        connected.send(status(None));
        let (mut resumed, _) = TestPhone::resume(address, &secret(&answer), 0);
        assert_eq!(shown(resumed.next()), (Some(1), None));
    }

    /// AC-82: the link breaks after the computer took the secret, before the phone got the answer: the same
    /// secret works again, and only the last answer counts.
    #[test]
    fn a_lost_answer_does_not_lock_the_phone_out() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let first = secret(&answer);
        drop_link(&bridge, phone);

        let lost = secret(&TestPhone::resume(address, &first, 0).1);
        let (mut resumed, answer) = TestPhone::resume(address, &first, 0);
        assert_eq!(answer["type"], "connected");
        assert_eq!(TestPhone::resume(address, &lost, 0).1["message"]["key"], ENDED_LOST, "nobody confirmed this one");
        resumed.send(&FromPhone::Ping);
        assert_eq!(resumed.next()["type"], "pong");
        assert_eq!(TestPhone::resume(address, &first, 0).1["message"]["key"], ENDED_LOST);
        assert_eq!(TestPhone::resume(address, &secret(&answer), 0).1["type"], "connected");
    }

    /// AC-73, FR-19: no time limit of its own: after 6 hours away the phone comes back, holding nothing, and
    /// gets its conversation anew.
    #[test]
    fn a_phone_comes_back_after_hours() {
        let (bridge, host, address) = bridge();
        let user = wanted(10, 1);
        bridge.apply(Some(user.clone()));
        let (mut phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        phone.request(1, FromPhone::Stop);
        assert_eq!(phone.next()["type"], "done");
        drop_link(&bridge, phone);
        for hours in 1..=6 {
            bridge.apply_at(Some(user.clone()), Instant::now() + Duration::from_secs(hours * 3600));
        }
        let (mut resumed, answer) = TestPhone::resume(address, &secret(&answer), None);
        assert_eq!((answer["type"].as_str(), answer["resumed"].as_bool()), (Some("connected"), Some(false)));
        assert_eq!((answer["conversation"]["state"].as_str(), answer["lastSeq"].as_u64()), (Some("open"), Some(1)));
        assert_eq!((answer["lastRequest"].as_u64(), answer["running"].as_array().unwrap().len()), (Some(1), 0));
        assert_eq!(resumed.next()["request"], 1, "every answer again, in case it was lost");
        let events = host.events.lock().unwrap().clone();
        assert_eq!(events, [Event::Connected(Method::Password)], "drops and returns are not logged (AC-69)");
    }

    /// FR-29d, AC-77: away for 5 minutes, the phone lets go of an idle conversation; not while a turn runs or a card
    /// waits. When it is back, it gets it again.
    #[test]
    fn a_phone_away_for_five_minutes_lets_go_of_its_conversation() {
        let (bridge, host, address) = bridge();
        let user = wanted(10, 1);
        let after = |minutes: u64| bridge.apply_at(Some(user.clone()), Instant::now() + Duration::from_secs(minutes * 60));
        after(0);
        let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        after(60);
        assert!(bridge.phone().unwrap().conversation().is_some(), "connected: never");
        drop_link(&bridge, phone);
        after(4);
        assert!(bridge.phone().unwrap().conversation().is_some());
        host.busy.store(true, Ordering::SeqCst);
        after(6);
        assert!(bridge.phone().unwrap().conversation().is_some());
        host.busy.store(false, Ordering::SeqCst);
        after(6);
        assert_eq!((bridge.phone().unwrap().conversation(), bridge.phone().unwrap().shown()), (None, Some([4; 16])));
        assert_eq!(*host.detached.lock().unwrap(), [[4; 16]]);
        assert_eq!(host.taken_over.load(Ordering::SeqCst), 0, "not while it is away");

        // It kept its screen: the conversation becomes its own again at the next look.
        let _resumed = TestPhone::resume(address, &secret(&answer), 0);
        after(0);
        assert_eq!((host.taken_over.load(Ordering::SeqCst), bridge.phone().unwrap().conversation()), (1, Some([4; 16])));
    }

    /// AC-78, FR-17: what ended the session while the phone was away is told on its next try, only to that phone.
    #[test]
    fn a_phone_learns_why_its_session_ended() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let first = secret(&answer);
        drop_link(&bridge, phone);
        bridge.apply(None);
        assert_eq!(TestPhone::open(address).err().as_deref(), Some("NoAccount"));
        bridge.apply(Some(wanted(10, 1)));
        assert_eq!(TestPhone::resume(address, &first, None).1["message"]["key"], ENDED_LOCKED);
        assert_eq!(TestPhone::resume(address, &"00".repeat(RESUME_SECRET_BYTES), None).1["message"]["key"], ENDED_LOST);

        let (_replaced, answer) = TestPhone::login(address, "user10", PASSWORD);
        let _another = TestPhone::login(address, "user10", PASSWORD);
        assert_eq!(TestPhone::resume(address, &secret(&answer), None).1["message"]["key"], ENDED_REPLACED);
        assert_eq!(TestPhone::resume(address, &first, None).1["message"]["key"], ENDED_LOST, "only the last one is kept");
    }

    /// AC-81: «قطع اتصال گوشی» on the computer ends the phone at once, linked or away; only a login brings it back.
    #[test]
    fn the_computer_disconnects_the_phone() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        bridge.disconnect();
        assert_eq!(phone.next()["message"]["key"], ENDED_BY_COMPUTER);
        assert!(bridge.phone().is_none());
        assert_eq!(*host.detached.lock().unwrap(), [[4; 16]], "the desktop can continue the conversation");
        assert!(host.events.lock().unwrap().contains(&Event::DisconnectedByComputer));
        assert_eq!(TestPhone::resume(address, &secret(&answer), None).1["message"]["key"], ENDED_BY_COMPUTER);
        bridge.disconnect();
        assert_eq!(host.events.lock().unwrap().len(), 2, "nothing to disconnect");
    }

    /// AC-54: saving the role without `mobile.use` ends the phone within the next second, asked or not.
    #[test]
    fn a_role_without_mobile_use_ends_the_phone() {
        let (bridge, host, address) = bridge();
        let user = wanted(10, 1);
        bridge.apply(Some(user.clone()));
        let (mut phone, _) = TestPhone::login(address, "user10", PASSWORD);
        bridge.apply(Some(Wanted { mobile_allowed: false, ..user }));
        assert_eq!(phone.next()["message"]["key"], ROLE_NOT_ALLOWED);
        assert!(bridge.phone().is_none());
        assert!(host.events.lock().unwrap().contains(&Event::DisconnectedRole));
    }

    /// A renewed certificate of the same key keeps the phone (spec-changes-d136, section 5).
    #[test]
    fn a_renewed_certificate_keeps_the_phone() {
        let (bridge, _, address) = bridge();
        let mut user = wanted(10, 1);
        bridge.apply(Some(user.clone()));
        let (mut phone, _) = TestPhone::login(address, "user10", PASSWORD);
        user.identity.certificate.expires_at.as_mut().unwrap().seconds += 86_400;
        user.identity.signed.signature = vec![1; 64];
        bridge.apply(Some(user));
        phone.send(&FromPhone::Ping);
        assert_eq!(phone.next()["type"], "pong");
    }

    /// AC-65: several links with the same secret at the same time, as after a lost answer: one phone stays.
    #[test]
    fn a_resume_secret_leaves_one_link() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let first = secret(&answer);
        let links: Vec<_> = (0..4)
            .map(|_| {
                let secret = first.clone();
                thread::spawn(move || {
                    let mut phone = TestPhone::open(address).unwrap();
                    phone.send(&FromPhone::Resume { secret: secret.as_str().into(), last_seq: Some(0) });
                    // No answer when the next link came first.
                    phone.receiver.receive::<serde_json::Value>(Duration::from_secs(5)).ok().map(|_| phone)
                })
            })
            .collect();
        let mut links: Vec<_> = links.into_iter().filter_map(|link| link.join().unwrap()).collect();
        let served = links.iter_mut().filter_map(|link| {
            link.sender.send(&FromPhone::Ping).ok()?;
            link.receiver.receive::<serde_json::Value>(Duration::from_secs(5)).ok()
        });
        assert_eq!(served.count(), 1);
        assert_eq!(TestPhone::resume(address, &first, 0).1["message"]["key"], ENDED_LOST, "confirmed: never again");
    }

    /// AC-36, AC-45: the phone lost its Wi-Fi before this computer noticed; it resumes at once, gets
    /// only the frames it missed, and its earlier link no longer counts.
    #[test]
    fn a_resuming_phone_gets_what_it_missed() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut lost, answer) = TestPhone::login(address, "user10", PASSWORD);
        let secret = answer["resumeSecret"].as_str().unwrap().to_owned();
        lost.request(1, FromPhone::Stop);
        assert_eq!(lost.next()["seq"], 1);
        // Sent into the dead link: the phone never reads them.
        lost.request(2, FromPhone::Stop);
        lost.request(3, FromPhone::Stop);
        wait_for(|| bridge.phone().unwrap().session.outbox.lock().unwrap().last_seq == 3);

        let (mut resumed, answer) = TestPhone::resume(address, &secret, 1);
        assert_eq!((answer["type"].as_str(), answer["lastRequest"].as_u64()), (Some("connected"), Some(3)));
        for request in [2, 3] {
            let missed = resumed.next();
            assert_eq!((missed["seq"].as_u64(), missed["request"].as_u64()), (Some(request), Some(request)));
        }
        thread::sleep(Duration::from_millis(100));
        assert!(bridge.phone().unwrap().session.dropped_at.lock().unwrap().is_none(), "the old link's end is not a drop");
        resumed.request(4, FromPhone::Stop);
        assert_eq!(resumed.next()["seq"], 4);
    }

    fn attach(phone: &mut TestPhone, id: u64, size: usize) {
        phone.request(id, FromPhone::Attach { kind: Kind::Photo, size });
    }

    fn piece(phone: &mut TestPhone, id: u64, bytes: &[u8]) {
        phone.sender.send_plain(&phone_protocol::media::piece_frame(id, bytes)).unwrap();
    }

    /// FR-37, AC-103, AC-104: a photo arrives in pieces between other frames, only while the clinic takes photos. What is
    /// here and not used goes when the phone says so or its link breaks, and the phone hears that it failed.
    #[test]
    fn a_photo_arrives_in_pieces() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        attach(&mut phone, 1, 5);
        piece(&mut phone, 1, b"\xff\xd8\xff");
        let refused = phone.next();
        assert_eq!((refused["type"].as_str(), refused["message"]["params"]["number"].as_u64()), (Some("failed"), Some(0)));

        *host.status.lock().unwrap() = Status { photos: 3, ..Status::default() };
        attach(&mut phone, 2, 5);
        piece(&mut phone, 2, b"\xff\xd8\xff");
        assert_eq!(phone.next(), serde_json::json!({ "type": "received", "request": 2, "bytes": 3 }));
        phone.send(&FromPhone::Ping);
        assert_eq!(phone.next()["type"], "pong");
        piece(&mut phone, 2, b"\xff\xd9");
        let done = phone.next();
        assert_eq!((done["type"].as_str(), done["request"].as_u64()), (Some("done"), Some(2)));

        attach(&mut phone, 3, 5);
        phone.request(4, FromPhone::DropAttachments);
        assert_eq!((phone.next()["type"].clone(), phone.next()["request"].clone()), ("failed".into(), 4.into()));
        let session = bridge.phone().unwrap().session;
        assert!(session.outbox.lock().unwrap().attachments.take(&[2]).is_none());

        attach(&mut phone, 5, 5);
        piece(&mut phone, 5, b"\xff");
        phone.next();
        drop_link(&bridge, phone);
        let (mut resumed, answer) = TestPhone::resume(address, &secret(&answer), 4);
        assert_eq!((answer["photos"].as_u64(), answer["lastRequest"].as_u64(), answer["running"].as_array().unwrap().len()), (Some(3), Some(5), 0));
        let failed = resumed.next();
        assert_eq!((failed["type"].as_str(), failed["request"].as_u64()), (Some("failed"), Some(5)));
        assert!(host.requests.lock().unwrap().is_empty());

        // Bytes nobody announced.
        piece(&mut resumed, 6, b"\xff");
        assert!(resumed.receiver.receive::<serde_json::Value>(Duration::from_secs(5)).is_err());
    }

    #[test]
    fn the_outbox_knows_how_far_back_it_reaches() {
        let mut outbox = Outbox::default();
        assert!(outbox.reaches_back_to(0) && !outbox.reaches_back_to(1), "a number never sent");
        for request in 0..=KEPT_FRAMES as u64 {
            outbox.push(ToPhone::Done { request });
        }
        assert_eq!(outbox.kept.len(), KEPT_FRAMES);
        assert!(!outbox.reaches_back_to(0) && outbox.reaches_back_to(1));

        // A conversation replaces what was shown before it; the answers stay.
        outbox.push(ToPhone::Connectivity(Status::default()));
        outbox.push(ToPhone::Conversation(Conversation::empty("04".into())));
        assert_eq!(outbox.kept.len(), KEPT_FRAMES);
        assert!(!outbox.kept.iter().any(|(_, frame)| matches!(frame, ToPhone::Connectivity { .. })));
        assert!(outbox.reaches_back_to(outbox.last_seq - 2));
    }

    /// What a phone sent on a link it already replaced never runs: it was told that it did not arrive.
    #[test]
    fn requests_of_an_earlier_link_are_not_taken() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let session = bridge.phone().unwrap().session;
        wait_for(|| session.outbox.lock().unwrap().link.is_some());
        let first = session.outbox.lock().unwrap().newest_link;
        assert!(session.take_request(first, 1));
        let (_resumed, answer) = TestPhone::resume(address, &secret(&answer), 0);
        assert_eq!((answer["lastRequest"].as_u64(), answer["running"][0].as_u64()), (Some(1), Some(1)));
        assert!(!session.take_request(first, 2));
        assert_eq!(session.outbox.lock().unwrap().last_request, 1);
    }

    /// FR-17: a phone still opening its link, or a request still running, when the session ends gets
    /// nothing more, and never acts in the next colleague's session.
    #[test]
    fn an_ended_phone_session_serves_nothing() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_phone, _) = TestPhone::login(address, "user10", PASSWORD);
        let running = bridge.phone().unwrap();
        let user = running.session.binding.user_id.clone();
        assert!(running.serves(&user, 1) && !running.serves(&user, 2) && !running.serves("0b", 1));

        bridge.apply(None);
        assert!(!running.serves(&user, 1));
        running.send(ToPhone::Done { request: 1 });
        assert!(running.session.outbox.lock().unwrap().kept.is_empty(), "nothing kept for an ended phone");

        bridge.apply(Some(wanted(11, 1)));
        let late = TestPhone::open(address).unwrap();
        let hello = bridge.shared.hello(&wanted(10, 1), String::new(), true, Opened::default());
        assert!(running.session.open(99, late.sender, hello).is_err());
        assert!(running.session.outbox.lock().unwrap().link.is_none());
    }

    /// AC-41: closing the app tells the phone that the connection is gone.
    #[test]
    fn closing_the_app_ends_the_phone() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (mut phone, _) = TestPhone::login(address, "user10", PASSWORD);
        bridge.close();
        assert_eq!(phone.next()["message"]["key"], ENDED_LOST);
        assert_eq!(TestPhone::open(address).err().as_deref(), Some("NoAccount"));
    }

    /// AC-12..AC-14: the QR code connects the phone that asked; leaving the scanner burns it.
    #[test]
    fn a_qr_code_connects_the_phone_that_scans_it() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let mut phone = TestPhone::ask_for_code(address, &host);
        assert_eq!(phone.next()["type"], "qrShown");
        let screen = host.screens.lock().unwrap().last().cloned().flatten().unwrap();
        assert_eq!((screen.full_name.as_str(), screen.seconds), ("User 10", phone_guard::QR_CODE_SECONDS));
        assert_eq!(host.attention.load(Ordering::SeqCst), 1);
        let secret = screen.text.split('.').nth(1).unwrap().to_owned();

        // Another phone asking now is refused; the first code still works.
        let mut other = TestPhone::ask_for_code(address, &host);
        assert_eq!(other.next()["message"]["key"], QR_BUSY);

        phone.send(&FromPhone::QrSubmit { code: secret });
        let answer = phone.next();
        assert_eq!((answer["type"].as_str(), answer["phoneKey"].is_null()), (Some("connected"), true));
        assert_eq!(host.screens.lock().unwrap().last(), Some(&None), "the QR screen closed");
        assert!(host.events.lock().unwrap().contains(&Event::Connected(Method::Qr)));

        let mut leaving = TestPhone::ask_for_code(address, &host);
        assert_eq!(leaving.next()["type"], "qrShown");
        leaving.sender.shutdown();
        wait_for(|| host.screens.lock().unwrap().last() == Some(&None));
    }

    /// Only a phone that logged in as this colleague with the password gets a code; a strange one neither opens the
    /// screen nor uses up the requests.
    #[test]
    fn a_qr_code_is_only_for_a_phone_that_logged_in_before() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let others = host.remember_phone(&hex::encode([11; 16]), &Device { model: "Pixel".into(), key: None, about: None }).unwrap().key;
        for key in ["", "00", others.as_str(), &"00".repeat(32)] {
            let mut phone = TestPhone::open(address).unwrap();
            phone.send(&FromPhone::QrRequest { key: key.into(), phone: None });
            let answer = phone.next();
            assert_eq!((answer["type"].as_str(), answer["message"]["key"].as_str()), (Some("refused"), Some(PHONE_UNKNOWN)), "{key}");
        }
        assert!(host.screens.lock().unwrap().is_empty());
        assert!(!host.events.lock().unwrap().contains(&Event::QrIssued));

        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let mut phone = TestPhone::open(address).unwrap();
        phone.send(&FromPhone::QrRequest { key: answer["phoneKey"].as_str().unwrap().into(), phone: None });
        assert_eq!(phone.next()["type"], "qrShown");
    }

    /// The key comes only with a login; a phone that could not be stored is connected all the same.
    #[test]
    fn a_phone_gets_its_key_only_when_it_logs_in() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        assert!(answer["phoneKey"].is_string());
        let (_phone, answer) = TestPhone::resume(address, answer["resumeSecret"].as_str().unwrap(), 0);
        assert_eq!((answer["type"].as_str(), answer["phoneKey"].is_null()), (Some("connected"), true));

        host.forgetful.store(true, Ordering::SeqCst);
        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        assert_eq!((answer["type"].as_str(), answer["phoneKey"].is_null()), (Some("connected"), true));
    }

    /// FR-13: «انصراف» on the computer closes the code and tells the phone.
    #[test]
    fn cancelling_the_qr_screen_tells_the_phone() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let mut phone = TestPhone::ask_for_code(address, &host);
        assert_eq!(phone.next()["type"], "qrShown");
        bridge.cancel_qr();
        assert_eq!(phone.next()["message"]["key"], QR_CANCELLED);
    }

    /// SEC N-1: a code burnt before its screen opened never shows; «انصراف» closes whatever is there.
    #[test]
    fn a_burnt_code_never_opens_its_screen() {
        let (bridge, host, _) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let text = bridge.shared.state.lock().unwrap().qr.issue(1, "ff", Instant::now()).unwrap();
        bridge.apply(None);
        assert_eq!(*host.screens.lock().unwrap(), vec![None], "closed");
        assert!(!bridge.shared.open_qr_screen(1, QrScreen { text, full_name: "User 10".into(), seconds: 1 }));
        assert_eq!(host.screens.lock().unwrap().len(), 1, "not opened after that");
        bridge.cancel_qr();
        assert_eq!(*host.screens.lock().unwrap(), vec![None, None]);
    }

    /// SEC N-3: a phone whose role lost `mobile.use` while it was away does not come back.
    #[test]
    fn a_phone_without_the_role_does_not_resume() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        bridge.phone().unwrap().send(ToPhone::Done { request: 5 });
        host.denied.store(true, Ordering::SeqCst);
        let (_, answer) = TestPhone::resume(address, answer["resumeSecret"].as_str().unwrap(), 0);
        assert_eq!((answer["type"].as_str(), answer["message"]["key"].as_str()), (Some("refused"), Some(ROLE_NOT_ALLOWED)));
        assert!(bridge.phone().is_none());
        assert!(host.events.lock().unwrap().contains(&Event::DisconnectedRole));
    }

    /// SEC N-4: at most 8 requests of a phone run at once; the next is told so and nothing runs for it.
    #[test]
    fn a_phone_runs_at_most_eight_requests_at_once() {
        let (bridge, host, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        host.hold.store(true, Ordering::SeqCst);
        let (mut phone, _) = TestPhone::login(address, "user10", PASSWORD);
        for id in 1..=MAX_RUNNING_REQUESTS as u64 + 1 {
            phone.request(id, FromPhone::Retry);
        }
        for _ in 0..MAX_RUNNING_REQUESTS {
            assert_eq!(phone.next()["type"], "done");
        }
        let refused = phone.next();
        assert_eq!((refused["type"].as_str(), refused["request"].as_u64(), refused["message"]["key"].as_str()), (Some("failed"), Some(9), Some(BUSY)));
        assert_eq!(host.requests.lock().unwrap().len(), MAX_RUNNING_REQUESTS);

        host.running.lock().unwrap().clear();
        phone.request(10, FromPhone::Retry);
        assert_eq!(phone.next()["type"], "done");
    }

    /// The most a caller that ends a phone, or sends to it, may be held up (SEC B-1).
    const AT_ONCE: Duration = Duration::from_secs(1);

    fn timed(work: impl FnOnce()) -> Duration {
        let started = Instant::now();
        work();
        started.elapsed()
    }

    /// Ends a hostile phone both ways, each on its own bridge: locking (`apply`) and closing the app.
    /// `attack` gets the connected phone and runs until its link is gone; by then its writer is blocked.
    /// `stays`: whether the attack keeps its link until then, instead of losing it to a full queue.
    fn ends_at_once(name: &str, stays: bool, attack: impl Fn(TestPhone) + Send + Clone + 'static) {
        for closing in [false, true] {
            let (bridge, _, address) = bridge();
            bridge.apply(Some(wanted(10, 1)));
            let (phone, _) = TestPhone::login(address, "user10", PASSWORD);
            let connected = bridge.phone().unwrap();
            let attack = attack.clone();
            let attacker = thread::spawn(move || attack(phone));
            // Large frames fill the socket, so the writer blocks; the attack's own answers come on top.
            let text = "x".repeat(200_000);
            for _ in 0..60 {
                let took = timed(|| {
                    connected.send(ToPhone::Failed { request: 0, message: Message::new(text.clone()) });
                });
                assert!(took < AT_ONCE, "{name}: sending waited {took:?}");
                thread::sleep(Duration::from_millis(20));
            }
            if stays {
                assert!(connected.session.outbox.lock().unwrap().link.is_some(), "{name}: the link is still open, its writer blocked");
            }
            let took = timed(|| if closing { bridge.close() } else { bridge.apply(None) });
            assert!(took < AT_ONCE, "{name}, closing {closing}: took {took:?}");
            assert!(bridge.phone().is_none());
            let link_ends = timed(|| attacker.join().unwrap());
            assert!(link_ends < Duration::from_secs(5), "{name}: the link lived on for {link_ends:?}");
        }
    }

    /// Sends `frame` as fast as it can, reading nothing, until the computer ends the link.
    fn flood(mut phone: TestPhone, frame: impl Fn(u64) -> Request) {
        for id in 1.. {
            if phone.sender.send(&frame(id)).is_err() {
                return;
            }
        }
    }

    #[test]
    fn a_phone_flooding_pings_ends_at_once() {
        ends_at_once("pings", false, |phone| flood(phone, |_| Request { id: 0, frame: FromPhone::Ping }));
    }

    #[test]
    fn a_phone_flooding_requests_ends_at_once() {
        ends_at_once("requests", false, |phone| flood(phone, |id| Request { id, frame: FromPhone::Retry }));
    }

    #[test]
    fn a_phone_reading_slowly_ends_at_once() {
        ends_at_once("slow reader", true, |mut phone| loop {
            let _ = phone.sender.raw().read(&mut [0u8; 2048]);
            if phone.sender.send(&Request { id: 0, frame: FromPhone::Ping }).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        });
    }

    /// A phone that stops reading loses its link once its queue is full, and may resume.
    #[test]
    fn a_phone_too_far_behind_loses_its_link() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_silent, _) = TestPhone::login(address, "user10", PASSWORD);
        let connected = bridge.phone().unwrap();
        let text = "x".repeat(100_000);
        for _ in 0..KEPT_FRAMES * 2 {
            connected.send(ToPhone::Failed { request: 0, message: Message::new(text.clone()) });
        }
        wait_for(|| connected.session.dropped_at.lock().unwrap().is_some());
        assert!(bridge.phone().is_some(), "it may come back");
    }

    /// AC-66, SEC D-1: a device sending one byte at a time, in the handshake or in its first request,
    /// is cut off at about 10 s in all, not kept per byte.
    #[test]
    fn slow_senders_are_cut_off_at_about_ten_seconds() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let in_handshake = thread::spawn(move || trickle(&mut TcpStream::connect(address).unwrap()));
        let in_request = thread::spawn(move || trickle(TestPhone::open(address).unwrap().sender.raw()));
        for held in [in_handshake.join().unwrap(), in_request.join().unwrap()] {
            assert!(held > HANDSHAKE_TIMEOUT - Duration::from_secs(1) && held < HANDSHAKE_TIMEOUT + Duration::from_secs(3), "{held:?}");
        }
        wait_for(|| bridge.shared.unconnected.load(Ordering::SeqCst) == 0);
    }

    /// Sends a frame of 1,000 bytes one byte at a time until the computer closes the link; returns how long that took.
    fn trickle(stream: &mut TcpStream) -> Duration {
        let started = Instant::now();
        for byte in 1000u32.to_be_bytes().into_iter().chain(std::iter::repeat(7)) {
            if std::io::Write::write_all(stream, &[byte]).is_err() || started.elapsed() > HANDSHAKE_TIMEOUT * 2 {
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
        started.elapsed()
    }

    /// AC-66: a 9th unconnected link is refused.
    #[test]
    fn at_most_eight_links_wait_unconnected() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let idle: Vec<TcpStream> = (0..MAX_UNCONNECTED).map(|_| TcpStream::connect(address).unwrap()).collect();
        wait_for(|| bridge.shared.unconnected.load(Ordering::SeqCst) == MAX_UNCONNECTED);
        let refused = TestPhone::open(address);
        assert!(refused.is_err());
        drop(idle);
    }
}

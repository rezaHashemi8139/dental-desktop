//! The phone bridge (mobile spec FR-1..FR-20): lets the phone app use «دندان هوشمند» in the session
//! of the colleague logged in here, over an encrypted link (phone_channel.rs). It has its own
//! listener and lifecycle, apart from LAN messaging (`messages.use`, lan.rs): it listens while the
//! app runs, and completes a handshake only while a colleague is logged in and unlocked.
//!
//! - One phone per computer session (FR-16): a new connection replaces the old one.
//! - The connection ends at once when the session locks, logs out, switches user or ends (FR-17,
//!   `apply`), when the phone disconnects (FR-18), or 2 minutes after its link dropped (FR-19).
//!   Within those 2 minutes the phone reconnects with a single-use resume secret (RC-5), and gets the
//!   frames it missed: they are numbered and kept in memory (`Outbox`).
//! - Phone password attempts and QR codes follow phone_guard.rs.
//! - Before a phone is connected: at most `MAX_UNCONNECTED` links, small frames, 10 s for the handshake
//!   and the first request together (RC-6).
//!
//! The bridge never calls the app (`Host`) while holding its own lock, so the app may call the
//! bridge while holding the session's.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

use crate::lan_channel::ChannelError;
use crate::message::Message;
use crate::peer_identity::PeerIdentity;
use crate::phone_channel::{self, Conversation, FromPhone, Numbered, Password, Receiver, Request, Sender, Status, ToPhone, HANDSHAKE_TIMEOUT};
use crate::phone_guard::{self, LoginGuard, QrFailure, QrGuard};
use crate::phone_link::Link;
use crate::secure;

/// The TCP port of the bridge when it is free (otherwise any: the presence record carries it).
const PORT: u16 = 47616;
/// Links not connected yet, at most (RC-6).
const MAX_UNCONNECTED: usize = 8;
/// A dropped phone may resume within this (FR-19, `PHONE_RESUME_SECONDS`).
pub const PHONE_RESUME_SECONDS: u64 = 120;
/// A connected phone pings every 10 s; silent this long, its link counts as dropped.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
/// How often the listener and a link waiting for a QR scan look at the state.
const POLL: Duration = Duration::from_millis(250);
const QR_POLL: Duration = Duration::from_secs(1);
const RESUME_SECRET_BYTES: usize = 32;
/// Frames kept for a phone that drops and resumes: far more than the turns of the resume window
/// send. A phone further behind gets its conversation from the history instead.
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
pub const ENDED_LOCKED: &str = "mobile.ended.locked";
pub const ENDED_LOST: &str = "mobile.ended.lost";
pub const ENDED_REPLACED: &str = "mobile.ended.replaced";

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
    /// The desktop session locked, logged out, switched user or ended.
    DisconnectedSessionEnded,
    /// The link dropped and the phone did not resume within 2 minutes.
    DisconnectedLost,
    /// `mobile.use` was removed while connected.
    DisconnectedRole,
    Replaced,
    PasswordLocked,
    QrIssued,
}

impl Event {
    /// The `outcome` of its log row.
    pub fn outcome(self) -> &'static str {
        match self {
            Event::Connected(Method::Password) => "connected_password",
            Event::Connected(Method::Qr) => "connected_qr",
            Event::DisconnectedByPhone => "disconnected_phone",
            Event::DisconnectedSessionEnded => "disconnected_session",
            Event::DisconnectedLost => "disconnected_lost",
            Event::DisconnectedRole => "disconnected_role",
            Event::Replaced => "replaced",
            Event::PasswordLocked => "password_locked",
            Event::QrIssued => "qr_issued",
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

/// What the bridge needs from the app (lib.rs).
pub trait Host: Send + Sync + 'static {
    /// Checks `password` against the open session of `user` (never the desktop's counting path).
    fn verify_password(&self, user: &Wanted, password: &str) -> Result<(), Message>;
    /// Whether the session's colleague has `mobile.use` now, read from the stored role.
    fn mobile_allowed(&self) -> bool;
    /// The phone connected: the conversation it shows (FR-22), attached with `Phone::attach`.
    fn connected(&self, phone: &Phone) -> Option<Conversation>;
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
    /// The phone let go of `conversation` (it disconnected or started another): the desktop may
    /// continue it, and a card still waiting there is dropped (FR-29b, FR-29d).
    fn detached(&self, conversation: [u8; 16]);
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

    /// Whether this phone's connection is still open and belongs to the session of `user_id` at
    /// `epoch`: a request that outlived its connection never runs in another colleague's session.
    pub fn serves(&self, user_id: &str, epoch: u64) -> bool {
        let binding = &self.session.binding;
        !self.session.over.load(Ordering::SeqCst) && binding.user_id == user_id && binding.epoch == epoch
    }

    /// The conversation the phone shows, if any.
    pub fn conversation(&self) -> Option<[u8; 16]> {
        *self.session.conversation.lock().unwrap()
    }

    /// Makes `conversation` the one the phone shows; the previous one is detached. The host is
    /// called: never while holding the session's lock.
    pub fn attach(&self, conversation: [u8; 16]) {
        let previous = self.session.conversation.lock().unwrap().replace(conversation);
        if let Some(previous) = previous.filter(|previous| *previous != conversation) {
            self.shared.host.detached(previous);
        }
    }

    /// Ends the connection because `mobile.use` was removed (AC-54).
    pub fn end_for_role(&self) {
        self.shared.end_session(self.session.id, Some(role_not_allowed()), Event::DisconnectedRole);
    }
}

struct PhoneSession {
    id: u64,
    binding: Binding,
    outbox: Mutex<Outbox>,
    /// When its link dropped, for the resume window; None while connected.
    dropped_at: Mutex<Option<Instant>>,
    resume_secret: Mutex<Zeroizing<[u8; RESUME_SECRET_BYTES]>>,
    conversation: Mutex<Option<[u8; 16]>>,
    /// The connection ended (`Shared::finish`): nothing of this phone runs any more.
    over: AtomicBool,
    running: AtomicUsize,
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
    last_seq: u64,
    kept: VecDeque<(u64, ToPhone)>,
    /// The last frame, once the connection ended: a link opened after that gets only this.
    ended: Option<ToPhone>,
}

impl Outbox {
    /// Keeps `frame` and queues it on the link; false when the link is broken.
    fn push(&mut self, frame: ToPhone) -> bool {
        if self.ended.is_some() {
            return true;
        }
        self.last_seq += 1;
        if self.kept.len() == KEPT_FRAMES {
            self.kept.pop_front();
        }
        self.kept.push_back((self.last_seq, frame));
        let (seq, frame) = self.kept.back().expect("just pushed");
        self.link.as_ref().is_none_or(|(_, link)| link.send(&Numbered { seq: *seq, frame }))
    }

    /// Whether every frame after `seq` is still kept.
    fn reaches_back_to(&self, seq: u64) -> bool {
        self.last_seq.checked_sub(seq).is_some_and(|missed| missed <= self.kept.len() as u64)
    }
}

impl PhoneSession {
    fn new(id: u64, binding: Binding) -> Self {
        Self {
            id,
            binding,
            outbox: Mutex::default(),
            dropped_at: Mutex::default(),
            resume_secret: Mutex::new(secure::random_bytes()),
            conversation: Mutex::default(),
            over: AtomicBool::new(false),
            running: AtomicUsize::new(0),
        }
    }

    /// Opens link `number` to the phone: `connected` first, then the frames after `seen`. An earlier
    /// link is cut. A session that ended meanwhile only says so.
    fn open(&self, number: u64, sender: Sender, connected: &ToPhone, seen: u64) -> std::io::Result<()> {
        let link = Link::start(sender)?;
        let mut outbox = self.outbox.lock().unwrap();
        if let Some(ended) = &outbox.ended {
            link.end_with(ended);
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        link.send(connected);
        for (seq, frame) in outbox.kept.iter().filter(|(seq, _)| *seq > seen) {
            link.send(&Numbered { seq: *seq, frame });
        }
        *self.dropped_at.lock().unwrap() = None;
        if let Some((_, earlier)) = outbox.link.replace((number, link)) {
            earlier.cut();
        }
        Ok(())
    }

    /// Link `link` ended without the connection ending: the resume window counts from `at` (FR-19).
    /// Nothing happens if the phone resumed on another link already.
    fn dropped(&self, link: u64, at: Instant) {
        let mut outbox = self.outbox.lock().unwrap();
        if outbox.ended.is_some() || outbox.link.as_ref().is_some_and(|(current, _)| *current != link) {
            return;
        }
        if let Some((_, link)) = outbox.link.take() {
            link.cut();
        }
        // An earlier time stays: the link was found broken before its reading half ended.
        self.dropped_at.lock().unwrap().get_or_insert(at);
    }

    /// Whether its link dropped `PHONE_RESUME_SECONDS` ago or more.
    fn is_lost(&self, now: Instant) -> bool {
        self.dropped_at.lock().unwrap().is_some_and(|at| now.duration_since(at) >= Duration::from_secs(PHONE_RESUME_SECONDS))
    }

    fn send(&self, frame: ToPhone) {
        let mut outbox = self.outbox.lock().unwrap();
        if !outbox.push(frame) {
            self.link_broken(&mut outbox);
        }
    }

    /// Answers a ping: not numbered, a resuming phone does not need it.
    fn pong(&self) {
        let mut outbox = self.outbox.lock().unwrap();
        if outbox.link.as_ref().is_some_and(|(_, link)| !link.send(&ToPhone::Pong)) {
            self.link_broken(&mut outbox);
        }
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
        outbox.ended = Some(ended);
        link
    }

    fn resume_secret(&self) -> String {
        hex::encode(self.resume_secret.lock().unwrap().as_slice())
    }

    /// Uses up the resume secret if `submitted` is it, and returns the next one (RC-5): checked and
    /// replaced under one lock, so it works once even for two links at the same time.
    fn renew_secret(&self, submitted: &[u8]) -> Option<String> {
        let mut secret = self.resume_secret.lock().unwrap();
        if self.is_lost(Instant::now()) || !phone_guard::same_secret(submitted, secret.as_slice()) {
            return None;
        }
        *secret = secure::random_bytes();
        Some(hex::encode(secret.as_slice()))
    }
}

#[derive(Default)]
struct State {
    wanted: Option<Wanted>,
    logins: LoginGuard,
    qr: QrGuard,
    /// The link whose QR code «انصراف» burnt, until it is told.
    qr_cancelled_link: Option<u64>,
    session: Option<Arc<PhoneSession>>,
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
    /// longer the same ends at once (FR-17), as does the QR screen. Called every second, it also
    /// closes an expired QR code and a phone whose resume window is over. Never waits for a phone's
    /// network. Calls the host, so never while holding the session's lock.
    pub fn apply(&self, wanted: Option<Wanted>) {
        let now = Instant::now();
        let (ended, lost, qr_closed) = {
            let mut state = self.shared.state.lock().unwrap();
            let binding = wanted.as_ref().map(Wanted::binding);
            let ended = state.session.take_if(|session| binding.as_ref() != Some(&session.binding));
            let lost = state.session.take_if(|session| session.is_lost(now));
            let same_user = matches!((&state.wanted, &wanted), (Some(old), Some(new)) if old.binding() == new.binding());
            let qr_closed = if same_user { state.qr.expire(now) } else { state.qr.burn() };
            state.wanted = wanted;
            (ended, lost, qr_closed)
        };
        if let Some(session) = ended {
            self.shared.finish(&session, Some(Message::new(ENDED_LOCKED)), Event::DisconnectedSessionEnded);
        }
        if let Some(session) = lost {
            self.shared.finish(&session, None, Event::DisconnectedLost);
        }
        if qr_closed {
            self.shared.close_qr_screen();
        }
    }

    /// The app closes: the phone is told that the connection is gone (AC-41). Waits for that frame,
    /// `phone_link::LAST_FRAME_TIME` at most: the process ends right after.
    pub fn close(&self) {
        let session = self.shared.state.lock().unwrap().session.take();
        let link = session.and_then(|session| {
            self.shared.finish(&session, Some(Message::new(ENDED_LOST)), Event::DisconnectedSessionEnded)
        });
        self.apply(None);
        if let Some(link) = link {
            link.wait_done();
        }
    }

    /// The phone connected now, if any (also during its resume window).
    pub fn phone(&self) -> Option<Phone> {
        let session = self.shared.state.lock().unwrap().session.clone()?;
        Some(Phone { session, shared: Arc::clone(&self.shared) })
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
        sender.send(&ToPhone::Welcome { computer: self.computer.clone(), mobile_allowed, accepts_media: false })?;
        let link = self.next_id.fetch_add(1, Ordering::SeqCst);
        let request: FromPhone = receiver.receive_by(deadline)?;
        let connected = match request {
            FromPhone::Login { username, password } => self.login(&wanted, &username, &password),
            FromPhone::QrRequest => self.qr(&wanted, link, &mut sender, &mut receiver),
            FromPhone::Resume { secret, last_seq } => return self.resume(&wanted, &secret, last_seq, link, sender, receiver, counted),
            _ => return Err(ChannelError::Refused("not a pre-login request")),
        };
        match connected {
            Ok(method) => self.connect(&wanted, method, link, sender, receiver, counted),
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
    fn qr(&self, wanted: &Wanted, link: u64, sender: &mut Sender, receiver: &mut Receiver) -> Result<Method, Message> {
        if !self.host.mobile_allowed() {
            return Err(role_not_allowed());
        }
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
            Ok(()) => Ok(Method::Qr),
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

    /// FR-19: the phone comes back within 2 minutes with the single-use secret. Its earlier link may
    /// still look open here: the phone notices a lost Wi-Fi first.
    #[allow(clippy::too_many_arguments)]
    fn resume(
        self: &Arc<Self>,
        wanted: &Wanted,
        secret: &str,
        last_seq: u64,
        link: u64,
        mut sender: Sender,
        receiver: Receiver,
        counted: &mut Unconnected,
    ) -> Result<(), ChannelError> {
        let submitted = Zeroizing::new(hex::decode(secret.trim()).unwrap_or_default());
        let session = self.state.lock().unwrap().session.clone().filter(|session| session.binding == wanted.binding());
        let Some((session, resume_secret)) = session.and_then(|session| session.renew_secret(&submitted).map(|next| (session, next))) else {
            let _ = sender.send(&ToPhone::Refused { message: Message::new(ENDED_LOST) });
            sender.shutdown();
            return Ok(());
        };
        if !self.host.mobile_allowed() {
            // Removed while the phone was away: it gets none of what it missed.
            self.end_session(session.id, Some(role_not_allowed()), Event::DisconnectedRole);
            let _ = sender.send(&ToPhone::Refused { message: role_not_allowed() });
            sender.shutdown();
            return Ok(());
        }
        let phone = Phone { session, shared: Arc::clone(self) };
        let (reaches, newest) = {
            let outbox = phone.session.outbox.lock().unwrap();
            (outbox.reaches_back_to(last_seq), outbox.last_seq)
        };
        // Too far behind: the conversation from the history, then only what comes after it.
        let (conversation, seen) = if reaches { (None, last_seq) } else { (self.host.connected(&phone), newest) };
        let connected = self.connected_frame(wanted, resume_secret, true, conversation);
        self.serve_phone(&phone, link, sender, receiver, counted, &connected, seen)
    }

    /// A phone logged in: replaces the session's earlier phone (FR-16) and serves it.
    fn connect(
        self: &Arc<Self>,
        wanted: &Wanted,
        method: Method,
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
        self.host.record(&wanted.user_id, Event::Connected(method));
        let phone = Phone { session, shared: Arc::clone(self) };
        let conversation = self.host.connected(&phone);
        let connected = self.connected_frame(wanted, phone.session.resume_secret(), false, conversation);
        self.serve_phone(&phone, link, sender, receiver, counted, &connected, 0)
    }

    fn connected_frame(&self, wanted: &Wanted, resume_secret: String, resumed: bool, conversation: Option<Conversation>) -> ToPhone {
        ToPhone::Connected {
            full_name: wanted.full_name.clone(),
            computer: self.computer.clone(),
            resume_secret,
            resumed,
            status: self.host.status(),
            conversation,
        }
    }

    /// Serves a connected phone on `link` until the link ends. Dropped without an end, the phone
    /// session is kept for the resume window (FR-19).
    #[allow(clippy::too_many_arguments)]
    fn serve_phone(
        &self,
        phone: &Phone,
        link: u64,
        sender: Sender,
        mut receiver: Receiver,
        counted: &mut Unconnected,
        connected: &ToPhone,
        seen: u64,
    ) -> Result<(), ChannelError> {
        receiver.connected();
        counted.release();
        if let Err(e) = phone.session.open(link, sender, connected, seen) {
            phone.session.dropped(link, Instant::now());
            return Err(e.into());
        }
        if let Some(dropped_at) = self.read_loop(phone, receiver) {
            phone.session.dropped(link, dropped_at);
        }
        Ok(())
    }

    /// Runs a connected phone's requests until its link ends; returns when the link dropped, None if
    /// the phone disconnected.
    fn read_loop(&self, phone: &Phone, mut receiver: Receiver) -> Option<Instant> {
        let mut heard = Instant::now();
        loop {
            match receiver.receive_by::<Request>(heard + SILENCE_LIMIT) {
                Ok(Request { frame: FromPhone::Ping, .. }) => phone.session.pong(),
                Ok(Request { frame: FromPhone::Disconnect, .. }) => {
                    self.end_session(phone.session.id, None, Event::DisconnectedByPhone);
                    return None;
                }
                Ok(request) if request.frame.is_pre_login() => return Some(Instant::now()),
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
    fn finish(&self, session: &PhoneSession, message: Option<Message>, event: Event) -> Option<Link> {
        session.over.store(true, Ordering::SeqCst);
        let link = session.close(message);
        self.host.record(&session.binding.user_id, event);
        let conversation = session.conversation.lock().unwrap().take();
        if let Some(conversation) = conversation {
            self.host.detached(conversation);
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
    use crate::phone_channel::BRIDGE_VERSION;

    pub const PASSWORD: &str = "Passw0rd-user10";

    #[derive(Default)]
    struct FakeHost {
        denied: AtomicBool,
        checked: AtomicUsize,
        events: Mutex<Vec<Event>>,
        screens: Mutex<Vec<Option<QrScreen>>>,
        requests: Mutex<Vec<Request>>,
        detached: Mutex<Vec<[u8; 16]>>,
        /// With `hold`, requests keep running until this is cleared.
        hold: AtomicBool,
        running: Mutex<Vec<Running>>,
        attention: AtomicUsize,
    }

    impl Host for FakeHost {
        fn verify_password(&self, _: &Wanted, password: &str) -> Result<(), Message> {
            self.checked.fetch_add(1, Ordering::SeqCst);
            if password == PASSWORD { Ok(()) } else { Err(Message::new(crate::auth::WRONG_PASSWORD)) }
        }
        fn mobile_allowed(&self) -> bool {
            !self.denied.load(Ordering::SeqCst)
        }
        fn connected(&self, phone: &Phone) -> Option<Conversation> {
            phone.attach([4; 16]);
            None
        }
        fn status(&self) -> Status {
            Status::default()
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
        fn detached(&self, conversation: [u8; 16]) {
            self.detached.lock().unwrap().push(conversation);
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
        }
    }

    fn bridge() -> (PhoneBridge, Arc<FakeHost>, SocketAddr) {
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
        fn request(&mut self, id: u64, frame: FromPhone) {
            self.sender.send(&Request { id, frame }).unwrap();
        }
        fn resume(address: SocketAddr, secret: &str, last_seq: u64) -> (TestPhone, serde_json::Value) {
            let mut phone = Self::open(address).unwrap();
            phone.send(&FromPhone::Resume { secret: secret.into(), last_seq });
            let answer = phone.next();
            (phone, answer)
        }
        pub fn next(&mut self) -> serde_json::Value {
            self.receiver.receive(Duration::from_secs(5)).unwrap()
        }
        pub fn login(address: SocketAddr, username: &str, password: &str) -> (TestPhone, serde_json::Value) {
            let mut phone = Self::open(address).unwrap();
            phone.send(&FromPhone::Login { username: username.into(), password: password.into() });
            let answer = phone.next();
            (phone, answer)
        }
    }

    fn wait_for(what: impl Fn() -> bool) {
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
        phone.request(7, FromPhone::Send { text: "hello".into(), time_zone: "Asia/Tehran".into() });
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
                    phone.send(&FromPhone::Login { username: "user10".into(), password: "wrong".into() });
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

    /// AC-44, AC-65: a dropped phone resumes with its secret once; an old secret does not work.
    #[test]
    fn a_dropped_phone_resumes_once_with_its_secret() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let secret = answer["resumeSecret"].as_str().unwrap().to_owned();
        phone.sender.shutdown();
        wait_for(|| bridge.phone().is_some_and(|p| p.session.dropped_at.lock().unwrap().is_some()));

        let (_resumed, answer) = TestPhone::resume(address, &secret, 0);
        assert_eq!((answer["type"].as_str(), answer["resumed"].as_bool()), (Some("connected"), Some(true)));
        assert_ne!(answer["resumeSecret"].as_str().unwrap(), secret, "a new secret each time");
        assert!(bridge.phone().unwrap().conversation() == Some([4; 16]), "the same phone session");

        assert_eq!(TestPhone::resume(address, &secret, 0).1["message"]["key"], ENDED_LOST);
        assert_eq!(TestPhone::resume(address, &"00".repeat(RESUME_SECRET_BYTES), 0).1["message"]["key"], ENDED_LOST);
    }

    /// AC-65: two links with the same secret at the same time: one resumes.
    #[test]
    fn a_resume_secret_works_once_even_in_parallel() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        let secret = answer["resumeSecret"].as_str().unwrap().to_owned();
        let links: Vec<_> = (0..4)
            .map(|_| {
                let secret = secret.clone();
                thread::spawn(move || TestPhone::resume(address, &secret, 0))
            })
            .collect();
        let answers: Vec<_> = links.into_iter().map(|link| link.join().unwrap()).collect();
        assert_eq!(answers.iter().filter(|(_, answer)| answer["type"] == "connected").count(), 1);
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
        assert_eq!(answer["type"], "connected");
        for request in [2, 3] {
            let missed = resumed.next();
            assert_eq!((missed["seq"].as_u64(), missed["request"].as_u64()), (Some(request), Some(request)));
        }
        thread::sleep(Duration::from_millis(100));
        assert!(bridge.phone().unwrap().session.dropped_at.lock().unwrap().is_none(), "the old link's end is not a drop");
        resumed.request(4, FromPhone::Stop);
        assert_eq!(resumed.next()["seq"], 4);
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
    }

    /// FR-19, AC-65: 2 minutes after the drop the secret is dead and the connection is over.
    #[test]
    fn the_resume_window_ends() {
        let (bridge, host, address) = bridge();
        let user = wanted(10, 1);
        bridge.apply(Some(user.clone()));
        let (phone, answer) = TestPhone::login(address, "user10", PASSWORD);
        phone.sender.shutdown();
        wait_for(|| bridge.phone().is_some_and(|p| p.session.dropped_at.lock().unwrap().is_some()));
        let long_ago = Instant::now().checked_sub(Duration::from_secs(PHONE_RESUME_SECONDS)).unwrap();
        *bridge.phone().unwrap().session.dropped_at.lock().unwrap() = Some(long_ago);

        let secret = answer["resumeSecret"].as_str().unwrap();
        assert_eq!(TestPhone::resume(address, secret, 0).1["message"]["key"], ENDED_LOST);
        bridge.apply(Some(user));
        assert!(bridge.phone().is_none());
        assert!(host.events.lock().unwrap().contains(&Event::DisconnectedLost));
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
        assert!(running.session.open(99, late.sender, &ToPhone::Pong, 0).is_err());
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
        let mut phone = TestPhone::open(address).unwrap();
        phone.send(&FromPhone::QrRequest);
        assert_eq!(phone.next()["type"], "qrShown");
        let screen = host.screens.lock().unwrap().last().cloned().flatten().unwrap();
        assert_eq!((screen.full_name.as_str(), screen.seconds), ("User 10", phone_guard::QR_CODE_SECONDS));
        assert_eq!(host.attention.load(Ordering::SeqCst), 1);
        let secret = screen.text.split('.').nth(1).unwrap().to_owned();

        // Another phone asking now is refused; the first code still works.
        let mut other = TestPhone::open(address).unwrap();
        other.send(&FromPhone::QrRequest);
        assert_eq!(other.next()["message"]["key"], QR_BUSY);

        phone.send(&FromPhone::QrSubmit { code: secret });
        assert_eq!(phone.next()["type"], "connected");
        assert_eq!(host.screens.lock().unwrap().last(), Some(&None), "the QR screen closed");
        assert!(host.events.lock().unwrap().contains(&Event::Connected(Method::Qr)));

        let mut leaving = TestPhone::open(address).unwrap();
        leaving.send(&FromPhone::QrRequest);
        assert_eq!(leaving.next()["type"], "qrShown");
        leaving.sender.shutdown();
        wait_for(|| host.screens.lock().unwrap().last() == Some(&None));
    }

    /// FR-13: «انصراف» on the computer closes the code and tells the phone.
    #[test]
    fn cancelling_the_qr_screen_tells_the_phone() {
        let (bridge, _, address) = bridge();
        bridge.apply(Some(wanted(10, 1)));
        let mut phone = TestPhone::open(address).unwrap();
        phone.send(&FromPhone::QrRequest);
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
        assert!(bridge.phone().is_some(), "kept for the resume window");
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

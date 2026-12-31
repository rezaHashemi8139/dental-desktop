//! Colleagues on the local network: which installations of the clinic are open, and
//! who is logged in there (online, or locked: orange in the frontend).
//!
//! While a user whose role has `messages.use` is logged in here (locked or not), and
//! the server has certified their key (peer_identity.rs), this installation:
//! - announces itself every `BEACON_INTERVAL` on every network adapter: broadcast to
//!   the adapter's subnet and to 255.255.255.255, and multicast, as networks drop one
//!   or the other; it answers every announcement directly, so either side finding the
//!   other is enough;
//! - tries the addresses where it last met colleagues (`REMEMBERED_FILE`), for
//!   networks that drop both;
//! - opens an authenticated, encrypted channel (lan_channel.rs) to every installation
//!   of the same clinic it finds, and keeps it alive.
//!
//! An announcement carries only the clinic and installation ids and a port: names are
//! exchanged inside the channel, after both sides proved who they are. The channel also carries
//! messages and files between colleagues (lan_chat.rs) and the shared database (lan_share.rs), for as
//! long as this service runs. At logout
//! everything stops at once, so nobody can reach the user here any more.
//!
//! Nothing here depends on the operating system or the kind of network: plain UDP
//! and TCP over IPv4. The frontend only shows the list this module sends (`EVENT`,
//! `Lan::colleagues`), and gets nothing while the session is locked.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use prost::Message as _;
use serde::{Deserialize, Serialize};
use sysinfo::Networks;

use crate::lan_channel::{self, Channel, Expectations, Frame, Receiver, Sender};
use crate::lan_chat;
use crate::lan_files::{self, Incoming, Written};
use crate::lan_share::Hello;
use crate::lan_sync;
use crate::message::Message;
use crate::peer_identity::{self, PeerIdentity};
use crate::proto::{PeerCertificate, SignedPeerCertificate};

/// The event the frontend listens to; its payload is a list of `Colleague`.
pub const EVENT: &str = "lan-colleagues";
/// The UDP port of announcements, and the TCP port of channels when it is free
/// (otherwise any: announcements carry it).
const PORT: u16 = 47615;
/// Where colleagues reach this computer. Unit tests stay on it: listening for others may raise a
/// Windows firewall prompt.
const LISTEN_ON: (Ipv4Addr, u16) = if cfg!(test) { (Ipv4Addr::LOCALHOST, 0) } else { (Ipv4Addr::UNSPECIFIED, PORT) };
/// Administratively scoped (stays inside the organization's network).
const MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 76, 77);
const BEACON_MAGIC: &[u8; 4] = b"DLNB";
const BEACON_VERSION: u8 = 1;
const BEACON_LEN: usize = 4 + 1 + 1 + 16 + 16 + 2;
/// An announcement to everyone, answered with a reply to the sender only.
const ANNOUNCE: u8 = 0;
const REPLY: u8 = 1;
const BEACON_INTERVAL: Duration = Duration::from_secs(3);
const REMEMBERED_INTERVAL: Duration = Duration::from_secs(30);
const PING_INTERVAL: Duration = Duration::from_secs(10);
/// A channel silent this long (three pings missed) is closed.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the other computer may take to answer a question about the shared database.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the other computer may take to store a message.
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the background threads check whether to stop.
const POLL: Duration = Duration::from_millis(250);
/// Of two installations that found each other, the one with the smaller id connects;
/// the other waits this long first, in case that side cannot reach it (firewall).
const CONNECT_GRACE: Duration = Duration::from_secs(6);
/// Handshakes running at once with installations that connected here, at most.
const MAX_HANDSHAKES: usize = 16;
/// Addresses where colleagues were met, in the app data folder.
const REMEMBERED_FILE: &str = "lan_peers.json";
const MAX_REMEMBERED: usize = 32;

/// A colleague logged in on another installation, for the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Colleague {
    /// Hex, like SessionInfo.user_id.
    pub user_id: String,
    pub full_name: String,
    /// Their screen is locked: they get messages but cannot be called.
    pub locked: bool,
}

/// What the open session needs from this module: whose identity to show and whether it is locked.
pub struct Wanted {
    pub identity: PeerIdentity,
    pub locked: bool,
    /// What this computer says about sharing its database (lan_share.rs).
    pub share: Hello,
    /// The session's time (unix seconds): peers' certificates must not have expired.
    pub now: i64,
}

type Notify = Arc<dyn Fn(Vec<Colleague>) + Send + Sync>;
/// Answers what the installation (its id) asks about the shared database.
type Answer = Arc<dyn Fn(&[u8], lan_sync::Request) -> lan_sync::Reply + Send + Sync>;

const NOT_ONLINE: &str = "messages.errors.notOnline";

/// Another computer of the clinic with an open channel that can share its database (lan_share.rs).
#[derive(Debug, Clone)]
pub struct Computer {
    pub installation_id: Vec<u8>,
    /// Who is logged in there.
    pub full_name: String,
    pub hello: Hello,
}

/// The service, for the whole app: runs while `apply` is given what to run as.
pub struct Lan {
    data_dir: PathBuf,
    signing_public_key: [u8; 32],
    notify: Notify,
    answer: Answer,
    chat: Arc<dyn lan_chat::Host>,
    running: Mutex<Option<Running>>,
}

struct Running {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Lan {
    /// `notify` gets the colleagues whenever they change, unless the session is locked;
    /// `answer` gets what other computers ask about the shared database, `chat` the messages and files.
    pub fn new(
        data_dir: PathBuf,
        signing_public_key: [u8; 32],
        notify: impl Fn(Vec<Colleague>) + Send + Sync + 'static,
        answer: impl Fn(&[u8], lan_sync::Request) -> lan_sync::Reply + Send + Sync + 'static,
        chat: impl lan_chat::Host + 'static,
    ) -> Self {
        Self { data_dir, signing_public_key, notify: Arc::new(notify), answer: Arc::new(answer), chat: Arc::new(chat), running: Mutex::new(None) }
    }

    /// Starts, updates or stops the service to match the open session (None: stop).
    pub fn apply(&self, wanted: Option<Wanted>) {
        let mut running = self.running.lock().unwrap();
        let Some(wanted) = wanted else {
            if let Some(old) = running.take() {
                old.stop();
            }
            return;
        };
        if let Some(current) = running.as_ref().filter(|r| r.shared.same_user(&wanted.identity)) {
            current.shared.update(wanted);
            return;
        }
        if let Some(old) = running.take() {
            old.stop();
        }
        match Running::start(&self.data_dir, self.signing_public_key, Arc::clone(&self.notify), Arc::clone(&self.answer), Arc::clone(&self.chat), wanted) {
            Ok(started) => *running = Some(started),
            Err(e) => eprintln!("LAN messaging not started: {e}"),
        }
    }

    /// The colleagues online now (empty when not running).
    pub fn colleagues(&self) -> Vec<Colleague> {
        self.running.lock().unwrap().as_ref().map(|r| r.shared.colleagues()).unwrap_or_default()
    }

    /// The computers connected now that can share their database, and this one's id (empty when not running).
    pub fn computers(&self) -> (Vec<u8>, Vec<Computer>) {
        self.running.lock().unwrap().as_ref().map(|r| (r.shared.installation_id.clone(), r.shared.computers())).unwrap_or_default()
    }

    /// Asks `installation` something about the shared database and waits for the answer.
    /// One question at a time (lib.rs asks from one thread).
    pub fn ask(&self, installation: &[u8], request: lan_sync::Request) -> Result<lan_sync::Reply, lan_sync::Stop> {
        self.shared().and_then(|shared| shared.ask(installation, request)).ok_or_else(|| lan_sync::Stop::Peer("no answer".into()))
    }

    /// Sends `message` to the user `to` and waits until it is stored there. Returns who took it.
    pub fn send_message(&self, to: &[u8], message: &lan_chat::Sent) -> Result<PeerCertificate, Message> {
        self.shared().ok_or_else(|| Message::new(NOT_ONLINE))?.send_message(to, message)
    }

    /// Starts to fetch `file` into `target`; `lan_chat::Host::show_file` tells how it goes.
    pub fn take_file(&self, file: &lan_chat::OfferedFile, target: PathBuf) -> Result<(), Message> {
        self.shared().ok_or_else(|| Message::new(NOT_ONLINE))?.take_file(file, target)
    }

    /// Stops fetching the file of `message`, if it is on its way.
    pub fn stop_file(&self, message: &str) {
        if let Some(shared) = self.shared() {
            shared.stop_file(message);
        }
    }

    fn shared(&self) -> Option<Arc<Shared>> {
        self.running.lock().unwrap().as_ref().map(|r| Arc::clone(&r.shared))
    }
}

impl Running {
    fn start(
        data_dir: &Path,
        signing_public_key: [u8; 32],
        notify: Notify,
        answer: Answer,
        chat: Arc<dyn lan_chat::Host>,
        wanted: Wanted,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(LISTEN_ON).or_else(|_| TcpListener::bind((LISTEN_ON.0, 0)))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let udp = UdpSocket::bind(LISTEN_ON)
            .and_then(|socket| socket.set_read_timeout(Some(POLL)).map(|()| Arc::new(socket)))
            .inspect_err(|e| eprintln!("LAN announcements not received (port {PORT}): {e}"))
            .ok();

        let certificate = &wanted.identity.certificate;
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            signing_public_key,
            clinic_id: certificate.clinic_id.clone(),
            installation_id: certificate.installation_id.clone(),
            user_id: certificate.user_id.clone(),
            port,
            locked: AtomicBool::new(wanted.locked),
            share: RwLock::new(wanted.share),
            now: AtomicI64::new(wanted.now),
            me: RwLock::new(wanted.identity),
            peers: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashSet::new()),
            first_seen: Mutex::new(HashMap::new()),
            handshakes: AtomicUsize::new(0),
            next_channel: AtomicU64::new(0),
            next_question: AtomicU64::new(0),
            next_transfer: AtomicU64::new(0),
            remembered: Mutex::new(Remembered::load(data_dir)),
            notify,
            answer,
            chat,
        });

        let mut threads = Vec::new();
        let accepting = Arc::clone(&shared);
        threads.push(thread::spawn(move || accepting.accept_loop(&listener)));
        let ticking = Arc::clone(&shared);
        let receive_socket = udp.clone();
        threads.push(thread::spawn(move || ticking.tick_loop(receive_socket.as_deref())));
        if let Some(socket) = udp {
            let receiving = Arc::clone(&shared);
            threads.push(thread::spawn(move || receiving.receive_loop(&socket)));
        }
        Ok(Self { shared, threads })
    }

    /// Closes everything and tells the frontend that nobody is online any more.
    fn stop(self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for peer in self.shared.peers.lock().unwrap().drain() {
            peer.1.sender.lock().unwrap().shutdown();
        }
        // The listener and the UDP port are free again once these end (within `POLL`).
        for thread in self.threads {
            let _ = thread.join();
        }
        (self.shared.notify)(Vec::new());
    }
}

/// Another installation with an open channel.
struct Peer {
    /// Tells this channel from a later one with the same installation.
    channel: u64,
    certificate: PeerCertificate,
    locked: bool,
    /// Whether this installation opened the channel.
    initiated_here: bool,
    sender: Arc<Mutex<Sender>>,
    share: Option<Hello>,
    /// Who waits for the answer to which question (`Shared::ask`).
    waiting: Option<(u64, mpsc::Sender<lan_sync::Reply>)>,
    /// Whether it takes messages and files.
    chat: bool,
    /// Who waits for the answer to which message.
    unanswered: HashMap<String, mpsc::Sender<bool>>,
    /// The files fetched from it, by this side's transfer number.
    incoming: HashMap<u64, Fetch>,
    /// How far the files it fetches are, by its transfer number.
    outgoing: HashMap<u64, mpsc::Sender<u64>>,
}

struct Fetch {
    /// The message the file came as.
    message: String,
    file: Arc<Mutex<Incoming>>,
}

/// A connection attempt in progress.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Attempt {
    Installation(Vec<u8>),
    Address(SocketAddr),
}

struct Shared {
    stop: AtomicBool,
    signing_public_key: [u8; 32],
    clinic_id: Vec<u8>,
    installation_id: Vec<u8>,
    user_id: Vec<u8>,
    /// The TCP port of channels here.
    port: u16,
    locked: AtomicBool,
    share: RwLock<Hello>,
    now: AtomicI64,
    me: RwLock<PeerIdentity>,
    /// By installation id.
    peers: Mutex<HashMap<Vec<u8>, Peer>>,
    attempts: Mutex<HashSet<Attempt>>,
    /// When each installation not connected yet was first heard of (`CONNECT_GRACE`).
    first_seen: Mutex<HashMap<Vec<u8>, Instant>>,
    handshakes: AtomicUsize,
    next_channel: AtomicU64,
    next_question: AtomicU64,
    next_transfer: AtomicU64,
    remembered: Mutex<Remembered>,
    notify: Notify,
    answer: Answer,
    chat: Arc<dyn lan_chat::Host>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn same_user(&self, identity: &PeerIdentity) -> bool {
        let certificate = &identity.certificate;
        certificate.user_id == self.user_id
            && certificate.installation_id == self.installation_id
            && certificate.public_key == self.me.read().unwrap().certificate.public_key
    }

    /// The same user: takes a renewed certificate, the time, and a lock or unlock.
    fn update(&self, wanted: Wanted) {
        self.now.store(wanted.now, Ordering::Relaxed);
        if wanted.identity.signed != self.me.read().unwrap().signed {
            let signed = wanted.identity.signed.encode_to_vec();
            *self.me.write().unwrap() = wanted.identity;
            self.send_all(&Frame::Certificate { signed });
        }
        let lock_changed = self.locked.swap(wanted.locked, Ordering::Relaxed) != wanted.locked;
        let share_changed = *self.share.read().unwrap() != wanted.share;
        if share_changed {
            *self.share.write().unwrap() = wanted.share;
        }
        if lock_changed || share_changed {
            self.send_all(&self.status());
        }
        if lock_changed {
            self.changed();
        }
    }

    fn status(&self) -> Frame {
        Frame::Status { locked: self.locked.load(Ordering::Relaxed), share: Some(self.share.read().unwrap().clone()), chat: true }
    }

    fn computers(&self) -> Vec<Computer> {
        let peers = self.peers.lock().unwrap();
        let mut computers: Vec<_> = peers
            .iter()
            .filter_map(|(id, peer)| {
                Some(Computer { installation_id: id.clone(), full_name: peer.certificate.full_name.clone(), hello: peer.share.clone()? })
            })
            .collect();
        computers.sort_by(|a, b| a.installation_id.cmp(&b.installation_id));
        computers
    }

    /// None if the installation is not connected, or gives no answer in `ANSWER_TIMEOUT`.
    fn ask(&self, installation: &[u8], request: lan_sync::Request) -> Option<lan_sync::Reply> {
        let id = self.next_question.fetch_add(1, Ordering::Relaxed);
        let (answered, answer) = mpsc::channel();
        let sender = {
            let mut peers = self.peers.lock().unwrap();
            let peer = peers.get_mut(installation).filter(|peer| peer.share.is_some())?;
            peer.waiting = Some((id, answered));
            Arc::clone(&peer.sender)
        };
        self.send(&sender, &Frame::Request { id, request });
        // The channel's end drops the peer and with it `answered`, which ends the wait too.
        answer.recv_timeout(ANSWER_TIMEOUT).ok()
    }

    fn send(&self, sender: &Mutex<Sender>, frame: &Frame) {
        let mut sender = sender.lock().unwrap();
        if sender.send(frame).is_err() {
            // Its receiving thread notices and removes the peer.
            sender.shutdown();
        }
    }

    fn expectations(&self) -> Expectations<'_> {
        Expectations {
            signing_public_key: &self.signing_public_key,
            clinic_id: &self.clinic_id,
            installation_id: &self.installation_id,
            now: self.now.load(Ordering::Relaxed),
        }
    }

    fn colleagues(&self) -> Vec<Colleague> {
        colleagues_of(&self.user_id, self.peers.lock().unwrap().values().map(|peer| (&peer.certificate, peer.locked)))
    }

    /// Tells the frontend, unless the session is locked: it gets the list at unlock.
    fn changed(&self) {
        if !self.locked.load(Ordering::Relaxed) && !self.stopped() {
            (self.notify)(self.colleagues());
        }
    }

    fn send_all(&self, frame: &Frame) {
        let senders: Vec<_> = self.peers.lock().unwrap().values().map(|peer| Arc::clone(&peer.sender)).collect();
        for sender in senders {
            self.send(&sender, frame);
        }
    }

    // --- Discovery ---------------------------------------------------------

    fn beacon(&self, kind: u8) -> [u8; BEACON_LEN] {
        let mut beacon = [0u8; BEACON_LEN];
        beacon[..4].copy_from_slice(BEACON_MAGIC);
        beacon[4] = BEACON_VERSION;
        beacon[5] = kind;
        beacon[6..22].copy_from_slice(&self.clinic_id);
        beacon[22..38].copy_from_slice(&self.installation_id);
        beacon[38..].copy_from_slice(&self.port.to_be_bytes());
        beacon
    }

    /// Announces this installation on every adapter and hears the direct replies,
    /// joins the multicast group on new adapters, pings the channels, drops expired
    /// ones and tries remembered addresses.
    fn tick_loop(self: &Arc<Self>, receive_socket: Option<&UdpSocket>) {
        let mut joined = HashSet::new();
        let mut announcers = HashMap::new();
        let (mut last_ping, mut last_remembered) = (Instant::now(), None::<Instant>);
        while !self.stopped() {
            let networks = if cfg!(test) { Vec::new() } else { ipv4_networks() };
            if let Some(socket) = receive_socket {
                for (address, _) in &networks {
                    if joined.insert(*address) {
                        let _ = socket.join_multicast_v4(&MULTICAST_GROUP, address);
                    }
                }
            }
            refresh_announcers(&mut announcers, &networks);
            let beacon = self.beacon(ANNOUNCE);
            for announcer in announcers.values() {
                announcer.announce(&beacon);
            }
            if last_ping.elapsed() >= PING_INTERVAL {
                last_ping = Instant::now();
                self.send_all(&Frame::Ping);
                self.drop_expired();
            }
            if last_remembered.is_none_or(|at| at.elapsed() >= REMEMBERED_INTERVAL) {
                last_remembered = Some(Instant::now());
                self.try_remembered();
            }
            let next = Instant::now() + BEACON_INTERVAL;
            while !self.stopped() && Instant::now() < next {
                for announcer in announcers.values() {
                    let mut buffer = [0u8; 512];
                    while let Ok((len, from)) = announcer.socket.recv_from(&mut buffer) {
                        self.heard(&buffer[..len], from, None);
                    }
                }
                thread::sleep(POLL);
            }
        }
    }

    fn receive_loop(self: &Arc<Self>, socket: &UdpSocket) {
        let mut buffer = [0u8; 512];
        while !self.stopped() {
            if let Ok((len, from)) = socket.recv_from(&mut buffer) {
                self.heard(&buffer[..len], from, Some(socket));
            }
        }
    }

    /// A datagram from `from`. An announcement of another installation of the clinic
    /// is answered on `reply_socket`, straight to the socket it came from: firewalls
    /// let such an answer in even where they block everything else, so a computer
    /// that accepts no connections still finds the others and connects to them.
    fn heard(self: &Arc<Self>, data: &[u8], from: SocketAddr, reply_socket: Option<&UdpSocket>) {
        let Some(beacon) = parse_beacon(data) else {
            return;
        };
        if beacon.clinic_id != self.clinic_id.as_slice() || beacon.installation_id == self.installation_id.as_slice() {
            return;
        }
        if let (ANNOUNCE, Some(socket)) = (beacon.kind, reply_socket) {
            let _ = socket.send_to(&self.beacon(REPLY), from);
        }
        self.found(beacon.installation_id.to_vec(), SocketAddr::new(from.ip(), beacon.port));
    }

    /// Another installation of the clinic announced itself at `address`.
    fn found(self: &Arc<Self>, installation: Vec<u8>, address: SocketAddr) {
        if self.peers.lock().unwrap().contains_key(&installation) {
            self.first_seen.lock().unwrap().remove(&installation);
            return;
        }
        let first_seen = *self.first_seen.lock().unwrap().entry(installation.clone()).or_insert_with(Instant::now);
        if self.installation_id > installation && first_seen.elapsed() < CONNECT_GRACE {
            return;
        }
        self.connect(Attempt::Installation(installation), address);
    }

    fn try_remembered(self: &Arc<Self>) {
        let addresses = self.remembered.lock().unwrap().addresses.clone();
        for address in addresses {
            self.connect(Attempt::Address(address), address);
        }
    }

    /// Connects to `address` in the background, unless `attempt` is already running.
    fn connect(self: &Arc<Self>, attempt: Attempt, address: SocketAddr) {
        if !self.attempts.lock().unwrap().insert(attempt.clone()) {
            return;
        }
        let shared = Arc::clone(self);
        thread::spawn(move || {
            match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                Ok(stream) => shared.open(stream, true, address),
                Err(_) if matches!(attempt, Attempt::Address(_)) => {} // Not there now: tried again later.
                Err(e) => eprintln!("LAN: could not connect to {address}: {e}"),
            }
            shared.attempts.lock().unwrap().remove(&attempt);
        });
    }

    fn accept_loop(self: &Arc<Self>, listener: &TcpListener) {
        while !self.stopped() {
            let Ok((stream, from)) = listener.accept() else {
                thread::sleep(POLL);
                continue;
            };
            if self.handshakes.fetch_add(1, Ordering::Relaxed) >= MAX_HANDSHAKES || stream.set_nonblocking(false).is_err() {
                self.handshakes.fetch_sub(1, Ordering::Relaxed);
                continue;
            }
            let shared = Arc::clone(self);
            thread::spawn(move || {
                // Its channel port is not known; the usual one is the best guess for next time.
                shared.open(stream, false, SocketAddr::new(from.ip(), PORT));
                shared.handshakes.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    // --- Channels ----------------------------------------------------------

    /// Runs the handshake on a new connection and keeps the channel if it succeeds.
    fn open(self: &Arc<Self>, stream: TcpStream, initiated_here: bool, address: SocketAddr) {
        let me = self.me.read().unwrap().clone();
        let first = self.status();
        match lan_channel::open(stream, initiated_here, &me, &self.expectations(), &first) {
            Ok((channel, Frame::Status { locked, share, chat })) => {
                self.remembered.lock().unwrap().add(address);
                self.keep(channel, locked, share, chat, initiated_here);
            }
            Ok((channel, _)) => channel.sender.shutdown(),
            Err(e) => eprintln!("LAN: no channel with {address}: {e}"),
        }
    }

    /// Keeps a new channel. With two channels to one installation (both sides
    /// connected at once), both sides keep the one the smaller id opened.
    fn keep(self: &Arc<Self>, channel: Channel, locked: bool, share: Option<Hello>, chat: bool, initiated_here: bool) {
        let Channel { peer: certificate, sender, receiver } = channel;
        let installation = certificate.installation_id.clone();
        let smaller_here = self.installation_id < installation;
        let preferred = |initiated_here: bool| initiated_here == smaller_here;
        let id = self.next_channel.fetch_add(1, Ordering::Relaxed);
        {
            let mut peers = self.peers.lock().unwrap();
            if self.stopped() {
                sender.shutdown();
                return;
            }
            if let Some(existing) = peers.get(&installation) {
                if preferred(existing.initiated_here) && !preferred(initiated_here) {
                    sender.shutdown();
                    return;
                }
                existing.sender.lock().unwrap().shutdown();
            }
            peers.insert(
                installation.clone(),
                Peer {
                    channel: id,
                    certificate,
                    locked,
                    initiated_here,
                    sender: Arc::new(Mutex::new(sender)),
                    share,
                    waiting: None,
                    chat,
                    unanswered: HashMap::new(),
                    incoming: HashMap::new(),
                    outgoing: HashMap::new(),
                },
            );
        }
        self.first_seen.lock().unwrap().remove(&installation);
        self.changed();
        let shared = Arc::clone(self);
        thread::spawn(move || shared.receive_frames(installation, id, receiver));
    }

    /// Handles a channel's frames until it ends, then forgets the peer.
    fn receive_frames(self: &Arc<Self>, installation: Vec<u8>, channel: u64, mut receiver: Receiver) {
        while let Ok(frame) = receiver.receive(SILENCE_LIMIT) {
            let shown = matches!(frame, Frame::Status { .. } | Frame::Certificate { .. });
            let handled = match frame {
                Frame::Status { locked, share, chat } => self.with_peer(&installation, channel, |peer| {
                    peer.locked = locked;
                    peer.share = share;
                    peer.chat = chat;
                }),
                Frame::Request { id, request } => {
                    let mut sender = None;
                    let current = self.with_peer(&installation, channel, |peer| sender = Some(Arc::clone(&peer.sender)));
                    if let Some(sender) = sender.filter(|_| !self.stopped()) {
                        self.send(&sender, &Frame::Reply { id, reply: (self.answer)(&installation, request) });
                    }
                    current
                }
                Frame::Reply { id, reply } => self.with_peer(&installation, channel, |peer| {
                    // An answer that comes too late has nobody waiting for it.
                    if let Some((_, answered)) = peer.waiting.take_if(|(asked, _)| *asked == id) {
                        let _ = answered.send(reply);
                    }
                }),
                Frame::Certificate { signed } => self.renew_peer(&installation, channel, &signed),
                Frame::Ping => true,
                Frame::Message { message } => self.message_came(&installation, channel, message),
                Frame::MessageAnswer { id, stored } => self.with_peer(&installation, channel, |peer| {
                    if let Some(answered) = peer.unanswered.remove(&id) {
                        let _ = answered.send(stored);
                    }
                }),
                Frame::TakeFile { transfer, message } => self.file_asked(&installation, channel, transfer, message),
                Frame::Piece { transfer, bytes } => self.piece_came(&installation, channel, transfer, &bytes),
                Frame::FileReceived { transfer, bytes } => self.with_peer(&installation, channel, |peer| {
                    if let Some(received) = peer.outgoing.get(&transfer) {
                        // Fails when its thread is ending the transfer already.
                        let _ = received.send(bytes);
                    }
                }),
                Frame::StopFile { transfer } => self.with_peer(&installation, channel, |peer| {
                    peer.outgoing.remove(&transfer);
                }),
                Frame::FileUnavailable { transfer } => {
                    let mut gone = None;
                    let current = self.with_peer(&installation, channel, |peer| gone = peer.incoming.remove(&transfer));
                    if let Some(fetch) = gone {
                        fetch.file.lock().unwrap().fail("messages.errors.fileUnavailable");
                    }
                    current
                }
            };
            if !handled {
                break;
            }
            if shown {
                self.changed();
            }
        }
        let removed = {
            let mut peers = self.peers.lock().unwrap();
            match peers.get(&installation) {
                Some(peer) if peer.channel == channel => peers.remove(&installation),
                _ => None,
            }
        };
        if let Some(peer) = removed {
            peer.sender.lock().unwrap().shutdown();
            self.changed();
        }
    }

    // --- Messages and files (lan_chat.rs, lan_files.rs) ----------------------

    /// To every computer the user `to` is logged in on; one that stored it is enough.
    fn send_message(&self, to: &[u8], message: &lan_chat::Sent) -> Result<PeerCertificate, Message> {
        let mut waiting = Vec::new();
        let mut online = false;
        for peer in self.peers.lock().unwrap().values_mut().filter(|peer| peer.certificate.user_id == to) {
            online = true;
            if peer.chat {
                let (answered, answer) = mpsc::channel();
                peer.unanswered.insert(message.id.clone(), answered);
                waiting.push((peer.certificate.clone(), Arc::clone(&peer.sender), answer));
            }
        }
        if waiting.is_empty() {
            return Err(Message::new(if online { "messages.errors.oldVersion" } else { NOT_ONLINE }));
        }
        for (_, sender, _) in &waiting {
            self.send(sender, &Frame::Message { message: message.clone() });
        }
        let until = Instant::now() + MESSAGE_TIMEOUT;
        waiting
            .into_iter()
            // The channel's end drops the peer and with it `answered`, which ends the wait too.
            .find(|(_, _, answer)| answer.recv_timeout(until.saturating_duration_since(Instant::now())) == Ok(true))
            .map(|(certificate, ..)| certificate)
            .ok_or_else(|| Message::new("messages.errors.notDelivered"))
    }

    fn message_came(&self, installation: &[u8], channel: u64, message: lan_chat::Sent) -> bool {
        let Some((certificate, sender)) = self.peer(installation, channel) else { return false };
        let id = message.id.clone();
        let stored = !self.stopped() && self.chat.received(&self.user_id, &certificate, message);
        self.send(&sender, &Frame::MessageAnswer { id, stored });
        true
    }

    fn take_file(&self, file: &lan_chat::OfferedFile, target: PathBuf) -> Result<(), Message> {
        let connected = |peer: &&mut Peer| peer.chat && peer.certificate.user_id == file.colleague_id;
        let away = || Message::new("messages.errors.fileAway");
        self.peers.lock().unwrap().get_mut(&file.installation_id).filter(connected).ok_or_else(away)?;
        let mut incoming = Incoming::start(Arc::clone(&self.chat), file.message.clone(), file.size, target)?;
        // An empty file is complete already.
        if let Written::Saved(path) = incoming.write(&[]) {
            self.chat.file_saved(&self.user_id, &file.message, &path);
            return Ok(());
        }
        let transfer = self.next_transfer.fetch_add(1, Ordering::Relaxed);
        let fetch = Fetch { message: file.message.clone(), file: Arc::new(Mutex::new(incoming)) };
        let sender = {
            let mut peers = self.peers.lock().unwrap();
            let peer = peers.get_mut(&file.installation_id).filter(connected).ok_or_else(away)?;
            peer.incoming.insert(transfer, fetch);
            Arc::clone(&peer.sender)
        };
        self.send(&sender, &Frame::TakeFile { transfer, message: file.message.clone() });
        Ok(())
    }

    fn stop_file(&self, message: &str) {
        let mut stopped = Vec::new();
        for peer in self.peers.lock().unwrap().values_mut() {
            for (transfer, fetch) in peer.incoming.extract_if(|_, fetch| fetch.message == message) {
                stopped.push((Arc::clone(&peer.sender), transfer, fetch));
            }
        }
        for (sender, transfer, fetch) in stopped {
            fetch.file.lock().unwrap().stop();
            self.send(&sender, &Frame::StopFile { transfer });
        }
    }

    /// The peer fetches the file it got as `message`: a thread of its own sends it.
    fn file_asked(self: &Arc<Self>, installation: &[u8], channel: u64, transfer: u64, message: String) -> bool {
        let Some((certificate, sender)) = self.peer(installation, channel) else { return false };
        let Some((source, size)) = self.chat.file_to_send(&self.user_id, &certificate, &message) else {
            self.send(&sender, &Frame::FileUnavailable { transfer });
            return true;
        };
        let (progress, received) = mpsc::channel();
        if !self.with_peer(installation, channel, |peer| drop(peer.outgoing.insert(transfer, progress))) {
            return false;
        }
        let (shared, installation) = (Arc::clone(self), installation.to_vec());
        thread::spawn(move || {
            let sent = lan_files::send(source, size, &received, |bytes| shared.send(&sender, &Frame::Piece { transfer, bytes }));
            if sent.is_err() {
                shared.send(&sender, &Frame::FileUnavailable { transfer });
            }
            shared.with_peer(&installation, channel, |peer| drop(peer.outgoing.remove(&transfer)));
        });
        true
    }

    fn piece_came(&self, installation: &[u8], channel: u64, transfer: u64, bytes: &[u8]) -> bool {
        let Some((_, sender)) = self.peer(installation, channel) else { return false };
        let mut fetched = None;
        self.with_peer(installation, channel, |peer| {
            fetched = peer.incoming.get(&transfer).map(|fetch| (fetch.message.clone(), Arc::clone(&fetch.file)));
        });
        // The pieces still on their way after a transfer ended are ignored.
        let Some((message, file)) = fetched else { return true };
        let written = file.lock().unwrap().write(bytes);
        let (answer, over) = match written {
            Written::More(bytes) => (Frame::FileReceived { transfer, bytes }, false),
            Written::Saved(path) => {
                self.chat.file_saved(&self.user_id, &message, &path);
                (Frame::StopFile { transfer }, true)
            }
            Written::Over => (Frame::StopFile { transfer }, true),
        };
        self.send(&sender, &answer);
        !over || self.with_peer(installation, channel, |peer| drop(peer.incoming.remove(&transfer)))
    }

    /// Who is at the other end of `channel`, and how to send there, while it is the peer's channel.
    fn peer(&self, installation: &[u8], channel: u64) -> Option<(PeerCertificate, Arc<Mutex<Sender>>)> {
        let peers = self.peers.lock().unwrap();
        peers.get(installation).filter(|peer| peer.channel == channel).map(|peer| (peer.certificate.clone(), Arc::clone(&peer.sender)))
    }

    /// Runs `change` on the peer if `channel` is still its channel.
    fn with_peer(&self, installation: &[u8], channel: u64, change: impl FnOnce(&mut Peer)) -> bool {
        match self.peers.lock().unwrap().get_mut(installation) {
            Some(peer) if peer.channel == channel => {
                change(peer);
                true
            }
            _ => false,
        }
    }

    /// A peer's renewed certificate: valid, and for the same key, user and installation.
    fn renew_peer(&self, installation: &[u8], channel: u64, signed: &[u8]) -> bool {
        let renewed = SignedPeerCertificate::decode(signed).ok().and_then(|signed| self.expectations().check(&signed).ok());
        let Some(renewed) = renewed else {
            return false;
        };
        let mut same = false;
        let current = self.with_peer(installation, channel, |peer| {
            same = renewed.public_key == peer.certificate.public_key && renewed.user_id == peer.certificate.user_id;
            if same {
                peer.certificate = renewed;
            }
        });
        current && same
    }

    /// Closes the channels whose certificate has expired (their session has ended).
    fn drop_expired(&self) {
        let now = self.now.load(Ordering::Relaxed);
        for peer in self.peers.lock().unwrap().values() {
            if peer_identity::expires_at(&peer.certificate) <= now {
                peer.sender.lock().unwrap().shutdown();
            }
        }
    }
}

/// One line per colleague (not `me`), sorted by name: someone logged in on two
/// installations shows once, locked only if locked on both.
fn colleagues_of<'a>(me: &[u8], peers: impl Iterator<Item = (&'a PeerCertificate, bool)>) -> Vec<Colleague> {
    let mut by_user: HashMap<&[u8], Colleague> = HashMap::new();
    for (certificate, locked) in peers.filter(|(certificate, _)| certificate.user_id != me) {
        by_user
            .entry(&certificate.user_id)
            .and_modify(|colleague| colleague.locked &= locked)
            .or_insert_with(|| Colleague { user_id: hex::encode(&certificate.user_id), full_name: certificate.full_name.clone(), locked });
    }
    let mut colleagues: Vec<_> = by_user.into_values().collect();
    colleagues.sort_by(|a, b| a.full_name.cmp(&b.full_name).then_with(|| a.user_id.cmp(&b.user_id)));
    colleagues
}

// --- Announcements -------------------------------------------------------

struct Beacon<'a> {
    kind: u8,
    clinic_id: &'a [u8],
    installation_id: &'a [u8],
    port: u16,
}

fn parse_beacon(data: &[u8]) -> Option<Beacon<'_>> {
    if data.len() != BEACON_LEN || &data[..4] != BEACON_MAGIC || data[4] != BEACON_VERSION || data[5] > REPLY {
        return None;
    }
    Some(Beacon {
        kind: data[5],
        clinic_id: &data[6..22],
        installation_id: &data[22..38],
        port: u16::from_be_bytes([data[38], data[39]]),
    })
}

/// The IPv4 addresses of this computer's adapters (not loopback), each with its
/// subnet's broadcast address.
fn ipv4_networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let Ok(networks) = Networks::new_with_refreshed_list() else {
        return Vec::new();
    };
    let mut found: Vec<_> = networks
        .values()
        .flat_map(|data| data.ip_networks())
        .filter_map(|network| match network.addr {
            std::net::IpAddr::V4(address) if !address.is_loopback() && network.prefix <= 32 => {
                Some((address, subnet_broadcast(address, network.prefix)))
            }
            _ => None,
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

fn subnet_broadcast(address: Ipv4Addr, prefix: u8) -> Ipv4Addr {
    let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
    Ipv4Addr::from(u32::from(address) | !mask)
}

/// A socket that announces out of one adapter (to its subnet, to everyone and to the
/// group) and hears the direct replies. Kept while the adapter has its address, as
/// replies come back to it.
struct Announcer {
    socket: UdpSocket,
    /// The adapter's subnet broadcast address; none for the catch-all socket.
    broadcast: Option<Ipv4Addr>,
}

impl Announcer {
    fn bind(source: Ipv4Addr, broadcast: Option<Ipv4Addr>) -> Option<Self> {
        let socket = UdpSocket::bind((source, 0)).ok()?;
        socket.set_nonblocking(true).ok()?;
        let _ = socket.set_broadcast(true);
        let _ = socket.set_multicast_ttl_v4(1);
        Some(Self { socket, broadcast })
    }

    fn announce(&self, beacon: &[u8]) {
        for target in [self.broadcast, Some(Ipv4Addr::BROADCAST), Some(MULTICAST_GROUP)].into_iter().flatten() {
            let _ = self.socket.send_to(beacon, SocketAddrV4::new(target, PORT));
        }
    }
}

/// One announcer per adapter address, or one for all when none is known.
fn refresh_announcers(announcers: &mut HashMap<Ipv4Addr, Announcer>, networks: &[(Ipv4Addr, Ipv4Addr)]) {
    let sources: Vec<(Ipv4Addr, Option<Ipv4Addr>)> = if networks.is_empty() {
        vec![(LISTEN_ON.0, None)]
    } else {
        networks.iter().map(|(address, broadcast)| (*address, Some(*broadcast))).collect()
    };
    announcers.retain(|address, _| sources.iter().any(|(source, _)| source == address));
    for (source, broadcast) in sources {
        if let std::collections::hash_map::Entry::Vacant(entry) = announcers.entry(source) {
            if let Some(announcer) = Announcer::bind(source, broadcast) {
                entry.insert(announcer);
            }
        }
    }
}

// --- Remembered addresses ------------------------------------------------

/// Where colleagues were met, newest first: tried directly, for networks that drop
/// announcements. Only addresses: nothing about who was there.
#[derive(Default, Serialize, Deserialize)]
struct Remembered {
    #[serde(skip)]
    path: PathBuf,
    addresses: Vec<SocketAddr>,
}

impl Remembered {
    fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(REMEMBERED_FILE);
        let mut remembered: Remembered =
            std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        remembered.path = path;
        remembered
    }

    fn add(&mut self, address: SocketAddr) {
        if self.addresses.first() == Some(&address) {
            return;
        }
        self.addresses.retain(|known| *known != address);
        self.addresses.insert(0, address);
        self.addresses.truncate(MAX_REMEMBERED);
        let saved = serde_json::to_vec(self).map_err(std::io::Error::other).and_then(|json| std::fs::write(&self.path, json));
        if let Err(e) = saved {
            eprintln!("LAN: addresses not remembered: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan_channel::tests::{identity, server_key, CLINIC};

    fn refusing() -> Answer {
        Arc::new(|_, _| lan_sync::Reply::Refused)
    }

    /// A colleague's computer, as far as messages and files go.
    #[derive(Default)]
    struct Desk {
        received: Mutex<Vec<(Vec<u8>, lan_chat::Sent)>>,
        /// The file it gives for any message.
        source: Option<PathBuf>,
        saved: Mutex<Vec<PathBuf>>,
        shown: Mutex<Vec<lan_files::FileView>>,
    }

    impl lan_chat::Host for Arc<Desk> {
        fn received(&self, owner: &[u8], from: &PeerCertificate, message: lan_chat::Sent) -> bool {
            assert_ne!(owner, from.user_id);
            self.received.lock().unwrap().push((from.user_id.clone(), message));
            true
        }
        fn file_to_send(&self, _: &[u8], _: &PeerCertificate, _: &str) -> Option<(std::fs::File, u64)> {
            let file = std::fs::File::open(self.source.as_ref()?).ok()?;
            let size = file.metadata().ok()?.len();
            Some((file, size))
        }
        fn file_saved(&self, _: &[u8], _: &str, path: &Path) {
            self.saved.lock().unwrap().push(path.to_owned());
        }
        fn show_file(&self, file: lan_files::FileView) {
            self.shown.lock().unwrap().push(file);
        }
    }

    fn certificate(user: u8, name: &str) -> PeerCertificate {
        PeerCertificate { user_id: vec![user; 16], full_name: name.into(), ..Default::default() }
    }

    #[test]
    fn colleagues_are_listed_once_by_name_without_me() {
        let (me, sara, ali) = (certificate(1, "Me"), certificate(2, "Sara"), certificate(3, "Ali"));
        let peers = [(&sara, true), (&me, false), (&ali, false), (&sara, false)];
        let list = colleagues_of(&[1; 16], peers.into_iter());
        let names: Vec<_> = list.iter().map(|c| (c.full_name.as_str(), c.locked)).collect();
        assert_eq!(names, [("Ali", false), ("Sara", false)]);
    }

    #[test]
    fn beacons_round_trip() {
        let (server, public) = server_key();
        let wanted = Wanted { identity: identity(&server, CLINIC, 1, 10, 2000), locked: false, share: Hello::default(), now: 1000 };
        let dir = std::env::temp_dir().join(format!("dental-lan-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let running = Running::start(&dir, public, Arc::new(|_| {}), refusing(), Arc::new(Arc::new(Desk::default())), wanted).unwrap();
        let beacon = running.shared.beacon(ANNOUNCE);
        let parsed = parse_beacon(&beacon).unwrap();
        assert_eq!((parsed.kind, parsed.clinic_id, parsed.installation_id), (ANNOUNCE, CLINIC.as_slice(), [1u8; 16].as_slice()));
        assert_eq!(parsed.port, running.shared.port);
        assert!(parse_beacon(&beacon[1..]).is_none());
        running.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stopping_empties_the_list() {
        let (server, public) = server_key();
        let dir = std::env::temp_dir().join(format!("dental-lan-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lists = Arc::new(Mutex::new(Vec::new()));
        let notified = Arc::clone(&lists);
        let lan = Lan::new(dir.clone(), public, move |colleagues| notified.lock().unwrap().push(colleagues), |_, _| lan_sync::Reply::Refused, Arc::new(Desk::default()));
        lan.apply(Some(Wanted { identity: identity(&server, CLINIC, 1, 10, 2000), locked: false, share: Hello::default(), now: 1000 }));
        assert!(lists.lock().unwrap().is_empty());
        lan.apply(None);
        assert_eq!(*lists.lock().unwrap(), [Vec::<Colleague>::new()]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn subnet_broadcasts() {
        assert_eq!(subnet_broadcast(Ipv4Addr::new(192, 168, 1, 20), 24), Ipv4Addr::new(192, 168, 1, 255));
        assert_eq!(subnet_broadcast(Ipv4Addr::new(10, 1, 2, 3), 8), Ipv4Addr::new(10, 255, 255, 255));
        assert_eq!(subnet_broadcast(Ipv4Addr::new(10, 1, 2, 3), 32), Ipv4Addr::new(10, 1, 2, 3));
        assert_eq!(subnet_broadcast(Ipv4Addr::new(10, 1, 2, 3), 0), Ipv4Addr::BROADCAST);
    }

    /// The whole way: two databases become the same over a real, encrypted channel.
    #[test]
    fn databases_become_the_same_over_a_channel() {
        let (server, public) = server_key();
        let dir = std::env::temp_dir().join(format!("dental-lan-share-pair-{}", std::process::id()));
        let start = |id: u8, answer: Answer| {
            let own = dir.join(id.to_string());
            std::fs::create_dir_all(&own).unwrap();
            let wanted = Wanted { identity: identity(&server, CLINIC, id, id, 2000), locked: false, share: Hello::default(), now: 1000 };
            Running::start(&own, public, Arc::new(|_| {}), answer, Arc::new(Arc::new(Desk::default())), wanted).unwrap()
        };
        let (here, there) = (lan_sync::tests::Side::new("channel-a", [2; 16]), lan_sync::tests::Side::new("channel-b", [1; 16]));
        (1..=3).for_each(|id| here.payment(id, 1000.5));
        (4..=5).for_each(|id| there.payment(id, 2000.0));
        let there = Arc::new(Mutex::new(there));
        let answering = Arc::clone(&there);
        let a = start(1, refusing());
        let b = start(2, Arc::new(move |peer, request| {
            let side = answering.lock().unwrap();
            let reply = lan_sync::answer(&side.db, 1, &mut side.cache.borrow_mut(), peer, request);
            reply.unwrap()
        }));
        let address = SocketAddr::from(([127, 0, 0, 1], b.shared.port));
        a.shared.connect(Attempt::Address(address), address);
        let until = Instant::now() + Duration::from_secs(10);
        while a.shared.computers().is_empty() {
            assert!(Instant::now() < until, "timed out");
            thread::sleep(Duration::from_millis(50));
        }

        let ask = |request| a.shared.ask(&[2; 16], request).ok_or_else(|| lan_sync::Stop::Peer("no answer".into()));
        assert_eq!(lan_sync::lead(&here, &mut here.cache.borrow_mut(), &[2; 16], &ask).unwrap(), 2);
        const PAYMENTS: &str = "SELECT count(*) || ' ' || sum(amount) FROM patient_payments";
        assert_eq!(here.text(PAYMENTS), "5 7001.5");
        assert_eq!(there.lock().unwrap().text(PAYMENTS), "5 7001.5");
        a.stop();
        b.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A message and a file of several pieces go from one computer to the other over a real, encrypted channel.
    #[test]
    fn messages_and_files_reach_a_colleague() {
        let (server, public) = server_key();
        let dir = std::env::temp_dir().join(format!("dental-lan-chat-pair-{}", std::process::id()));
        let start = |id: u8, desk: &Arc<Desk>| {
            let own = dir.join(id.to_string());
            std::fs::create_dir_all(&own).unwrap();
            let wanted = Wanted { identity: identity(&server, CLINIC, id, id * 10, 2000), locked: false, share: Hello::default(), now: 1000 };
            Running::start(&own, public, Arc::new(|_| {}), refusing(), Arc::new(Arc::clone(desk)), wanted).unwrap()
        };
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.bin");
        let content: Vec<u8> = (0..3 * phone_protocol::media::PIECE_BYTES + 5).map(|i| (i % 251) as u8).collect();
        std::fs::write(&source, &content).unwrap();
        let (ali, sara) = (Arc::new(Desk { source: Some(source.clone()), ..Default::default() }), Arc::new(Desk::default()));
        let (a, b) = (start(1, &ali), start(2, &sara));
        let wait_for = |check: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            while !check() {
                assert!(Instant::now() < until, "timed out");
                thread::sleep(Duration::from_millis(20));
            }
        };

        let hello = lan_chat::Sent::text("hello").unwrap();
        assert_eq!(a.shared.send_message(&[20; 16], &hello).unwrap_err().key, NOT_ONLINE);
        let address = SocketAddr::from(([127, 0, 0, 1], b.shared.port));
        a.shared.connect(Attempt::Address(address), address);
        wait_for(&|| !a.shared.colleagues().is_empty() && !b.shared.colleagues().is_empty());
        assert_eq!(a.shared.send_message(&[20; 16], &hello).unwrap().installation_id, [2; 16]);
        assert_eq!(*sara.received.lock().unwrap(), [(vec![10; 16], hello)]);

        let last_state = |desk: &Desk| desk.shown.lock().unwrap().last().map(|view| view.state);
        let offered = |size| lan_chat::OfferedFile { message: "01".into(), colleague_id: vec![10; 16], installation_id: vec![1; 16], size };
        let target = dir.join("target.bin");
        b.shared.take_file(&offered(content.len() as u64), target.clone()).unwrap();
        wait_for(&|| !sara.saved.lock().unwrap().is_empty());
        assert_eq!(std::fs::read(&target).unwrap(), content);
        assert_eq!(last_state(&sara), Some(lan_files::FileState::Saved));

        // Larger than announced: nothing is left of it. Not the colleague who sent it: not even asked.
        let refused = dir.join("refused.bin");
        b.shared.take_file(&offered(10), refused.clone()).unwrap();
        wait_for(&|| last_state(&sara) == Some(lan_files::FileState::Failed));
        wait_for(&|| std::fs::read_dir(&dir).unwrap().flatten().all(|entry| !entry.file_name().to_string_lossy().starts_with("refused")));
        let of_another = lan_chat::OfferedFile { colleague_id: vec![30; 16], ..offered(10) };
        assert_eq!(b.shared.take_file(&of_another, refused.clone()).unwrap_err().key, "messages.errors.fileAway");
        // The other side has no file to give.
        a.shared.take_file(&lan_chat::OfferedFile { colleague_id: vec![20; 16], installation_id: vec![2; 16], ..offered(10) }, refused).unwrap();
        wait_for(&|| last_state(&ali) == Some(lan_files::FileState::Failed));

        a.stop();
        b.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Two installations of the clinic, both on this computer, find each other over
    /// loopback through remembered addresses, see each other's lock, and forget each
    /// other once one stops.
    #[test]
    fn two_installations_see_each_other() {
        let (server, public) = server_key();
        let dir = std::env::temp_dir().join(format!("dental-lan-pair-{}", std::process::id()));
        let (dir_a, dir_b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let a = Running::start(&dir_a, public, Arc::new(|_| {}), refusing(), Arc::new(Arc::new(Desk::default())), Wanted { identity: identity(&server, CLINIC, 1, 10, 2000), locked: false, share: Hello::default(), now: 1000 }).unwrap();
        let b = Running::start(&dir_b, public, Arc::new(|_| {}), refusing(), Arc::new(Arc::new(Desk::default())), Wanted { identity: identity(&server, CLINIC, 2, 20, 2000), locked: true, share: Hello::default(), now: 1000 }).unwrap();
        a.shared.connect(Attempt::Address(SocketAddr::from(([127, 0, 0, 1], b.shared.port))), SocketAddr::from(([127, 0, 0, 1], b.shared.port)));

        let wait_for = |check: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            while !check() {
                assert!(Instant::now() < until, "timed out");
                thread::sleep(Duration::from_millis(50));
            }
        };
        wait_for(&|| a.shared.colleagues().len() == 1 && b.shared.colleagues().len() == 1);
        assert_eq!(a.shared.colleagues()[0], Colleague { user_id: hex::encode([20; 16]), full_name: "User 20".into(), locked: true });
        assert_eq!(b.shared.colleagues()[0].full_name, "User 10");

        let unlocked = Wanted { identity: b.shared.me.read().unwrap().clone(), locked: false, share: Hello::default(), now: 1000 };
        b.shared.update(unlocked);
        wait_for(&|| a.shared.colleagues().first().is_some_and(|c| !c.locked));

        // About the shared database: asked over the channel, answered by the other side.
        assert_eq!(a.shared.computers()[0].installation_id, [2; 16]);
        assert_eq!(a.shared.ask(&[2; 16], lan_sync::Request::Digests), Some(lan_sync::Reply::Refused));
        assert_eq!(a.shared.ask(&[3; 16], lan_sync::Request::Digests), None, "not connected");

        b.stop();
        wait_for(&|| a.shared.colleagues().is_empty());
        a.stop();
        let _ = std::fs::remove_dir_all(dir);
    }
}

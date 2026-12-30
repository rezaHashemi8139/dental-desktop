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
//! the shared database (lan_share.rs), for as long as this service runs. At logout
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
use crate::lan_share::Hello;
use crate::lan_sync;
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
    running: Mutex<Option<Running>>,
}

struct Running {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Lan {
    /// `notify` gets the colleagues whenever they change, unless the session is locked;
    /// `answer` gets what other computers ask about the shared database.
    pub fn new(
        data_dir: PathBuf,
        signing_public_key: [u8; 32],
        notify: impl Fn(Vec<Colleague>) + Send + Sync + 'static,
        answer: impl Fn(&[u8], lan_sync::Request) -> lan_sync::Reply + Send + Sync + 'static,
    ) -> Self {
        Self { data_dir, signing_public_key, notify: Arc::new(notify), answer: Arc::new(answer), running: Mutex::new(None) }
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
        match Running::start(&self.data_dir, self.signing_public_key, Arc::clone(&self.notify), Arc::clone(&self.answer), wanted) {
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
        let shared = self.running.lock().unwrap().as_ref().map(|r| Arc::clone(&r.shared));
        shared.and_then(|shared| shared.ask(installation, request)).ok_or_else(|| lan_sync::Stop::Peer("no answer".into()))
    }
}

impl Running {
    fn start(data_dir: &Path, signing_public_key: [u8; 32], notify: Notify, answer: Answer, wanted: Wanted) -> std::io::Result<Self> {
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
            remembered: Mutex::new(Remembered::load(data_dir)),
            notify,
            answer,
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
    remembered: Mutex<Remembered>,
    notify: Notify,
    answer: Answer,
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
        Frame::Status { locked: self.locked.load(Ordering::Relaxed), share: Some(self.share.read().unwrap().clone()) }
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
            Ok((channel, Frame::Status { locked, share })) => {
                self.remembered.lock().unwrap().add(address);
                self.keep(channel, locked, share, initiated_here);
            }
            Ok((channel, _)) => channel.sender.shutdown(),
            Err(e) => eprintln!("LAN: no channel with {address}: {e}"),
        }
    }

    /// Keeps a new channel. With two channels to one installation (both sides
    /// connected at once), both sides keep the one the smaller id opened.
    fn keep(self: &Arc<Self>, channel: Channel, locked: bool, share: Option<Hello>, initiated_here: bool) {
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
                Peer { channel: id, certificate, locked, initiated_here, sender: Arc::new(Mutex::new(sender)), share, waiting: None },
            );
        }
        self.first_seen.lock().unwrap().remove(&installation);
        self.changed();
        let shared = Arc::clone(self);
        thread::spawn(move || shared.receive_frames(installation, id, receiver));
    }

    /// Handles a channel's frames until it ends, then forgets the peer.
    fn receive_frames(&self, installation: Vec<u8>, channel: u64, mut receiver: Receiver) {
        while let Ok(frame) = receiver.receive(SILENCE_LIMIT) {
            let shown = matches!(frame, Frame::Status { .. } | Frame::Certificate { .. });
            let handled = match frame {
                Frame::Status { locked, share } => self.with_peer(&installation, channel, |peer| {
                    peer.locked = locked;
                    peer.share = share;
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
        let running = Running::start(&dir, public, Arc::new(|_| {}), refusing(), wanted).unwrap();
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
        let lan = Lan::new(dir.clone(), public, move |colleagues| notified.lock().unwrap().push(colleagues), |_, _| lan_sync::Reply::Refused);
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
            Running::start(&own, public, Arc::new(|_| {}), answer, wanted).unwrap()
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
        let a = Running::start(&dir_a, public, Arc::new(|_| {}), refusing(), Wanted { identity: identity(&server, CLINIC, 1, 10, 2000), locked: false, share: Hello::default(), now: 1000 }).unwrap();
        let b = Running::start(&dir_b, public, Arc::new(|_| {}), refusing(), Wanted { identity: identity(&server, CLINIC, 2, 20, 2000), locked: true, share: Hello::default(), now: 1000 }).unwrap();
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

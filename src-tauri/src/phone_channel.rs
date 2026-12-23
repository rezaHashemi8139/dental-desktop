//! The encrypted connection between the phone app and this computer (mobile spec FR-1a, FR-2;
//! SEC-012 RC-2, RC-6), over TCP on the clinic network.
//!
//! One-sided: the computer proves who is logged in here with the server's certificate of that
//! colleague's X25519 key (peer_identity.rs); the phone has no certificate and proves nothing
//! until it logs in (password or QR code) inside the channel. Phone P, computer C, each with a
//! fresh ephemeral key e, and the computer's certified key s_C:
//!   1. P -> C: MAGIC || VERSION || e_P
//!   2. C -> P: MAGIC || VERSION || READY || e_C || seal(handshake key, certificate of C)
//!      (or MAGIC || VERSION || NO_ACCOUNT / OLD_VERSION, and the link closes)
//!
//! The handshake key comes from X25519(e_P, e_C) only: it hides the certificate (names) from
//! anyone listening. The channel keys come from X25519(e_P, e_C) || X25519(e_P, s_C), with the
//! transcript as the salt, so only the holder of the certificate's private key derives them
//! (a copied certificate is useless). The computer's first frame (`ToPhone::Welcome`) proves it
//! to the phone; the phone checks the certificate's signature, expiry and version before it
//! sends anything that matters. Frames: a 4-byte big-endian length, then XChaCha20-Poly1305 with
//! a counter nonce (secure::ChannelCipher): at most `MAX_PRE_LOGIN_FRAME` until the phone is
//! connected, then `lan_channel::MAX_FRAME`.

use std::io::{self, Read};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use prost::Message as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::assistant;
use crate::assistant_history::StoredMessage;
use crate::lan_channel::{self, ChannelError, Result};
use crate::message::Message;
use crate::peer_identity::PeerIdentity;
use crate::secure::{self, ChannelCipher, KeyPair};

const MAGIC: &[u8; 4] = b"DMOB";
/// The bridge protocol's version: a phone of another version is told to update (FR-7, AC-59).
pub const BRIDGE_VERSION: u8 = 1;
const HELLO_LEN: usize = MAGIC.len() + 1 + 32;
const READY: u8 = 0;
/// Nobody is logged in and unlocked here: the phone shows "found, but no account open".
const NO_ACCOUNT: u8 = 1;
/// The phone speaks another version of the bridge.
const OLD_VERSION: u8 = 2;
const HANDSHAKE_INFO: &[u8] = b"dental/phone/v1/handshake";
const CHANNEL_INFO: &[u8] = b"dental/phone/v1/channel";
/// Largest sealed frame before the phone is connected (RC-6).
pub const MAX_PRE_LOGIN_FRAME: usize = 4 * 1024;
/// The handshake and the first request together must arrive within this (RC-6).
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// What the phone sends. Before it is connected only `Login`, `QrRequest`, `QrSubmit` and
/// `Resume` are accepted (RC-6); anything else closes the link.
#[derive(Debug, PartialEq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum FromPhone {
    /// Method (a): the phone matched `username` with this computer's signed username (RC-1).
    Login { username: String, password: Password },
    /// Method (b): show a QR code on this computer for this link.
    QrRequest,
    /// The scanned code's secret (hex), on the link that asked for it.
    QrSubmit { code: String },
    /// A silent reconnect within `PHONE_RESUME_SECONDS` with the single-use secret (RC-5).
    /// `last_seq`: the last numbered frame the phone received; the later ones are sent again.
    Resume { secret: String, last_seq: u64 },
    NewConversation,
    Send { text: String, time_zone: String },
    Decide { token: String, confirm: bool },
    Recheck { token: String },
    Retry,
    Stop,
    Undo { token: String },
    /// «قطع اتصال».
    Disconnect,
    Ping,
}

/// A frame of a connected phone. `id`, chosen by the phone, comes back in the `Done` or `Failed`
/// that ends the request (`Ping` and `Disconnect` need none).
#[derive(Debug, PartialEq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct Request {
    #[serde(default)]
    pub id: u64,
    #[serde(flatten)]
    pub frame: FromPhone,
}

/// A password the phone sent: never printed (`Debug` hides it) and wiped when dropped.
#[derive(PartialEq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(transparent)]
pub struct Password(String);

impl Password {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(hidden)")
    }
}

impl Drop for Password {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[cfg(test)]
impl From<&str> for Password {
    fn from(password: &str) -> Self {
        Self(password.to_owned())
    }
}

impl FromPhone {
    /// Whether the frame may come before the phone is connected.
    pub fn is_pre_login(&self) -> bool {
        matches!(self, Self::Login { .. } | Self::QrRequest | Self::QrSubmit { .. } | Self::Resume { .. })
    }
}

/// What this computer sends to the phone. No `Debug`: it carries names, texts and the resume secret.
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ToPhone {
    /// The first frame: the computer's Windows hostname (display only, FR-6), whether the colleague's
    /// role has `mobile.use` (the QR list, FR-10) and whether the assistant takes images and voice (FR-21).
    Welcome { computer: String, mobile_allowed: bool, accepts_media: bool },
    /// The QR screen is showing on this computer (FR-11).
    QrShown,
    /// The request was refused; the link closes after it.
    Refused { message: Message },
    /// Connected to the colleague's session (FR-6, FR-19, FR-22). With `conversation` the phone shows
    /// it in place of what it shows; without one, a `resumed` phone keeps its screen (the frames it
    /// missed follow), and a new one starts empty.
    Connected {
        full_name: String,
        computer: String,
        resume_secret: String,
        resumed: bool,
        #[serde(flatten)]
        status: Status,
        conversation: Option<Conversation>,
    },
    /// A conversation the phone shows: its id and stored messages.
    Conversation(Conversation),
    /// A thing the assistant screen shows as a turn goes on (assistant.rs).
    Assistant { conversation: String, event: assistant::Event },
    /// The turn or other work of request `request` ended, or waits for a card's button.
    Done { request: u64 },
    /// Request `request` was refused; the connection stays.
    Failed { request: u64, message: Message },
    /// This computer lost or regained the internet or the server (AC-20); the connection stays.
    Connectivity { offline: bool },
    /// The connection is over (FR-17); the phone clears its screen and shows the reason.
    Ended { message: Option<Message> },
    Pong,
}

/// What the phone's screen needs to know of the session besides the conversation.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The assistant cannot be reached from this computer (AC-20).
    pub offline: bool,
    /// The colleague has `patients.create`: the not-found card says where to register (FR-28).
    pub can_create_patients: bool,
}

/// A frame a resuming phone may need again, with its number in the phone session, from 1.
#[derive(Serialize)]
pub struct Numbered<'a> {
    pub seq: u64,
    #[serde(flatten)]
    pub frame: &'a ToPhone,
}

/// A conversation as the phone receives it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub messages: Vec<StoredMessage>,
}

/// The newest messages of a conversation that go to a connecting phone, at most.
const MAX_MESSAGES: usize = 100;
/// Their size as JSON, at most: with the rest of `Connected` they fit one sealed frame.
const MAX_MESSAGES_BYTES: usize = lan_channel::MAX_FRAME - 64 * 1024;

impl Conversation {
    /// Conversation `id` with its newest messages that fit one frame.
    pub fn newest(id: String, mut messages: Vec<StoredMessage>) -> Self {
        let mut bytes = 0;
        let fitting = messages.iter().rev().take(MAX_MESSAGES).take_while(|message| {
            // The comma between two messages counts too.
            bytes += serde_json::to_vec(message).map_or(MAX_MESSAGES_BYTES, |json| json.len() + 1);
            bytes <= MAX_MESSAGES_BYTES
        });
        let kept = fitting.count();
        messages.drain(..messages.len() - kept);
        Self { id, messages }
    }
}

/// The sending half of a link, used directly until the phone is connected and by the link's writer
/// thread (phone_link.rs) after that. Cloned streams share the socket: `shutdown` ends both halves.
pub struct Sender {
    stream: TcpStream,
    cipher: ChannelCipher,
}

impl Sender {
    pub fn send<T: Serialize>(&mut self, frame: &T) -> io::Result<()> {
        self.send_plain(&zeroize::Zeroizing::new(serde_json::to_vec(frame).map_err(io::Error::other)?))
    }

    /// Sends an already serialized frame.
    pub fn send_plain(&mut self, plain: &[u8]) -> io::Result<()> {
        let sealed = self.cipher.seal(plain);
        lan_channel::write_frame(&mut self.stream, &sealed)
    }

    /// Another handle of the socket, to shut it while a write is blocked.
    pub fn socket(&self) -> io::Result<TcpStream> {
        self.stream.try_clone()
    }

    /// Ends the link; the receiving half's next read fails.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// The receiving half of a link.
pub struct Receiver {
    stream: TcpStream,
    cipher: ChannelCipher,
    max_frame: usize,
}

impl Receiver {
    /// The next frame, all of it within `timeout`. A frame too large, not opening or not parsing
    /// breaks the link.
    pub fn receive<T: DeserializeOwned>(&mut self, timeout: Duration) -> Result<T> {
        self.receive_by(Instant::now() + timeout)
    }

    /// The next frame, all of it by `deadline`.
    pub fn receive_by<T: DeserializeOwned>(&mut self, deadline: Instant) -> Result<T> {
        let sealed = read_frame_by(&mut self.stream, self.max_frame, deadline)?;
        let plain = self.cipher.open(&sealed)?;
        serde_json::from_slice(&plain).map_err(|_| ChannelError::Refused("invalid frame"))
    }

    /// Waits up to `timeout` for the next frame to start, without reading any of it (so no frame is
    /// cut in half); false when none started.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool> {
        self.stream.set_read_timeout(Some(timeout))?;
        match self.stream.peek(&mut [0u8; 1]) {
            Ok(0) => Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            Ok(_) => Ok(true),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The phone is connected: frames up to `lan_channel::MAX_FRAME` from now on.
    pub fn connected(&mut self) {
        self.max_frame = lan_channel::MAX_FRAME;
    }
}

/// Runs the computer's side of the handshake on a link a phone opened, whose hello must have arrived
/// by `deadline`. `me`: the logged-in, unlocked colleague's identity, None when there is none (the
/// phone is told and the link closes).
pub fn accept(mut stream: TcpStream, me: Option<&PeerIdentity>, deadline: Instant) -> Result<(Sender, Receiver)> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let hello = read_frame_by(&mut stream, MAX_PRE_LOGIN_FRAME, deadline)?;
    if hello.len() < MAGIC.len() + 1 || &hello[..MAGIC.len()] != MAGIC {
        return Err(ChannelError::Refused("not a phone"));
    }
    if hello[MAGIC.len()] != BRIDGE_VERSION {
        let _ = lan_channel::write_frame(&mut stream, &status(OLD_VERSION));
        return Err(ChannelError::Refused("phone of another version"));
    }
    if hello.len() != HELLO_LEN {
        return Err(ChannelError::Refused("not a phone"));
    }
    let Some(me) = me else {
        let _ = lan_channel::write_frame(&mut stream, &status(NO_ACCOUNT));
        return Err(ChannelError::Refused("no account open"));
    };
    let phone_ephemeral: [u8; 32] = hello[MAGIC.len() + 1..].try_into().expect("32 bytes");
    let ephemeral = KeyPair::generate();
    let signed = me.signed.encode_to_vec();

    let ee = ephemeral.agree(&phone_ephemeral)?;
    let handshake_salt = [phone_ephemeral.as_slice(), &ephemeral.public].concat();
    let (_, handshake_to_phone) = secure::channel_keys(ee.as_ref(), &handshake_salt, HANDSHAKE_INFO);
    let reply = [status(READY), ephemeral.public.to_vec(), ChannelCipher::new(&handshake_to_phone).seal(&signed)].concat();
    lan_channel::write_frame(&mut stream, &reply)?;

    let es = me.key_pair()?.agree(&phone_ephemeral)?;
    let (to_computer, to_phone) = channel_keys(&ee, &es, &phone_ephemeral, &ephemeral.public, &signed);
    let sender = Sender { stream: stream.try_clone()?, cipher: ChannelCipher::new(&to_phone) };
    let receiver = Receiver { stream, cipher: ChannelCipher::new(&to_computer), max_frame: MAX_PRE_LOGIN_FRAME };
    Ok((sender, receiver))
}

/// Reads one frame, all of it by `deadline` (RC-6): a sender trickling bytes cannot hold the link.
fn read_frame_by(stream: &mut TcpStream, max: usize, deadline: Instant) -> Result<Vec<u8>> {
    lan_channel::read_frame(&mut ByDeadline { stream, deadline }, max)
}

struct ByDeadline<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for ByDeadline<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.checked_duration_since(Instant::now()).filter(|left| !left.is_zero());
        self.stream.set_read_timeout(Some(left.ok_or(io::ErrorKind::TimedOut)?))?;
        self.stream.read(buf)
    }
}

fn status(code: u8) -> Vec<u8> {
    [MAGIC.as_slice(), &[BRIDGE_VERSION, code]].concat()
}

/// (phone to computer, computer to phone), bound to both ephemeral keys and the certificate.
fn channel_keys(ee: &[u8; 32], es: &[u8; 32], phone_ephemeral: &[u8; 32], computer_ephemeral: &[u8; 32], signed: &[u8]) -> secure::ChannelKeys {
    let shared = zeroize::Zeroizing::new([ee.as_slice(), es.as_slice()].concat());
    let transcript = secure::sha256(&[MAGIC.as_slice(), &[BRIDGE_VERSION], phone_ephemeral, computer_ephemeral, signed].concat());
    secure::channel_keys(&shared, &transcript, CHANNEL_INFO)
}

/// The phone's side, as the phone app runs it (phase B ports it to the phone's Rust crate): for tests.
#[cfg(test)]
pub mod phone {
    use super::*;
    use crate::peer_identity;
    use crate::proto::{PeerCertificate, SignedPeerCertificate};

    /// How the computer answered a phone's hello.
    pub enum Answer {
        Open { certificate: PeerCertificate, sender: Sender, receiver: Receiver, welcome: serde_json::Value },
        NoAccount,
        OtherVersion,
    }

    impl Sender {
        /// The raw socket, to send bytes the way a hostile device would.
        pub fn raw(&mut self) -> &mut TcpStream {
            &mut self.stream
        }
    }

    impl std::fmt::Debug for Answer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(match self {
                Answer::Open { .. } => "Open",
                Answer::NoAccount => "NoAccount",
                Answer::OtherVersion => "OtherVersion",
            })
        }
    }

    /// Opens a link as a phone: the certificate must verify with the server key and be unexpired at `now`.
    pub fn connect(mut stream: TcpStream, server_key: &[u8; 32], now: i64, version: u8) -> Result<Answer> {
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let ephemeral = KeyPair::generate();
        lan_channel::write_frame(&mut stream, &[MAGIC.as_slice(), &[version], &ephemeral.public].concat())?;
        let reply = lan_channel::read_frame(&mut stream, MAX_PRE_LOGIN_FRAME)?;
        if reply.len() < MAGIC.len() + 2 || &reply[..MAGIC.len()] != MAGIC {
            return Err(ChannelError::Refused("not a computer"));
        }
        if reply[MAGIC.len()] != version {
            return Ok(Answer::OtherVersion);
        }
        match reply[MAGIC.len() + 1] {
            READY => {}
            NO_ACCOUNT => return Ok(Answer::NoAccount),
            _ => return Ok(Answer::OtherVersion),
        }
        let rest = &reply[MAGIC.len() + 2..];
        if rest.len() < 32 {
            return Err(ChannelError::Refused("short reply"));
        }
        let computer_ephemeral: [u8; 32] = rest[..32].try_into().expect("32 bytes");
        let ee = ephemeral.agree(&computer_ephemeral)?;
        let salt = [ephemeral.public.as_slice(), &computer_ephemeral].concat();
        let (_, handshake_to_phone) = secure::channel_keys(ee.as_ref(), &salt, HANDSHAKE_INFO);
        let signed_bytes = ChannelCipher::new(&handshake_to_phone).open(&rest[32..])?.to_vec();
        let signed = SignedPeerCertificate::decode(signed_bytes.as_slice()).map_err(|_| ChannelError::Refused("invalid certificate"))?;
        let certificate = peer_identity::open_certificate(server_key, &signed)?;
        if peer_identity::expires_at(&certificate) <= now {
            return Err(ChannelError::Refused("certificate expired"));
        }
        let computer_static: [u8; 32] = certificate.public_key.as_slice().try_into().expect("checked by open_certificate");
        let es = ephemeral.agree(&computer_static)?;
        let (to_computer, to_phone) = channel_keys(&ee, &es, &ephemeral.public, &computer_ephemeral, &signed_bytes);
        let sender = Sender { stream: stream.try_clone()?, cipher: ChannelCipher::new(&to_computer) };
        let mut receiver = Receiver { stream, cipher: ChannelCipher::new(&to_phone), max_frame: lan_channel::MAX_FRAME };
        let welcome = receiver.receive(HANDSHAKE_TIMEOUT)?;
        Ok(Answer::Open { certificate, sender, receiver, welcome })
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::phone::{connect, Answer};
    use super::*;
    use crate::lan_channel::tests::{identity, server_key, CLINIC};

    fn welcome() -> ToPhone {
        ToPhone::Welcome { computer: "DESKTOP-TEST".into(), mobile_allowed: true, accepts_media: false }
    }

    /// The computer's thread of a test link: joined, and its panic reported, when dropped.
    struct Side(Option<thread::JoinHandle<()>>);

    impl Drop for Side {
        fn drop(&mut self) {
            if let Some(side) = self.0.take() {
                if side.join().is_err() && !thread::panicking() {
                    panic!("the computer side failed");
                }
            }
        }
    }

    /// Runs `computer` on the accepted link of a loopback listener and a phone hello of `version`.
    fn link(me: Option<PeerIdentity>, version: u8, computer: impl FnOnce(Result<(Sender, Receiver)>) + Send + 'static) -> (Result<Answer>, Side) {
        let (_, public) = server_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let side = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            computer(accept(stream, me.as_ref(), Instant::now() + HANDSHAKE_TIMEOUT));
        });
        (connect(TcpStream::connect(address).unwrap(), &public, 1000, version), Side(Some(side)))
    }

    #[test]
    fn a_phone_connects_and_sees_the_signed_username() {
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, _side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            let login: FromPhone = receiver.receive(HANDSHAKE_TIMEOUT).unwrap();
            assert_eq!(login, FromPhone::Login { username: "user10".into(), password: "secret".into() });
            sender.send(&ToPhone::Pong).unwrap();
        });
        let Answer::Open { certificate, mut sender, mut receiver, welcome } = answer.unwrap() else { panic!("not open") };
        assert_eq!(certificate.username, "user10");
        assert_eq!(welcome["type"], "welcome");
        assert_eq!(welcome["computer"], "DESKTOP-TEST");
        sender.send(&FromPhone::Login { username: "user10".into(), password: "secret".into() }).unwrap();
        let pong: serde_json::Value = receiver.receive(HANDSHAKE_TIMEOUT).unwrap();
        assert_eq!(pong["type"], "pong");
    }

    #[test]
    fn nobody_logged_in_and_other_versions_are_told() {
        let (answer, _side) = link(None, BRIDGE_VERSION, |accepted| assert!(accepted.is_err()));
        assert!(matches!(answer.unwrap(), Answer::NoAccount));
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, _side) = link(Some(me), BRIDGE_VERSION + 1, |accepted| assert!(accepted.is_err()));
        assert!(matches!(answer.unwrap(), Answer::OtherVersion));
    }

    /// AC-7, AC-62: a certificate not signed by the server, or expired, is refused by the phone;
    /// a copied certificate without its private key cannot finish the handshake.
    #[test]
    fn forged_expired_and_copied_certificates_are_refused() {
        let forger = ed25519_dalek::SigningKey::from_bytes(&[13; 32]);
        let forged = identity(&forger, CLINIC, 1, 10, 2000);
        assert!(link(Some(forged), BRIDGE_VERSION, |_| {}).0.is_err());

        let (server, _) = server_key();
        let expired = identity(&server, CLINIC, 1, 10, 999);
        assert!(link(Some(expired), BRIDGE_VERSION, |_| {}).0.is_err());

        let victim = identity(&server, CLINIC, 2, 20, 2000);
        let mut impostor = identity(&server, CLINIC, 3, 30, 2000);
        impostor.signed = victim.signed.clone();
        impostor.certificate = victim.certificate.clone();
        let (answer, _side) = link(Some(impostor), BRIDGE_VERSION, |accepted| {
            if let Ok((mut sender, _)) = accepted {
                let _ = sender.send(&welcome());
            }
        });
        assert!(answer.is_err(), "the phone cannot open the impostor's first frame");
    }

    /// AC-66: before login a frame over 4 KiB, or an unknown frame, breaks the link.
    #[test]
    fn large_or_unknown_frames_before_login_close_the_link() {
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            let large = receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT);
            assert!(matches!(large, Err(ChannelError::Refused("frame too large"))), "{large:?}");
        });
        let Answer::Open { mut sender, .. } = answer.unwrap() else { panic!("not open") };
        let _ = sender.send(&FromPhone::Login { username: "x".repeat(5000), password: "".into() });
        drop(side);

        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            assert!(receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT).is_err());
        });
        let Answer::Open { mut sender, .. } = answer.unwrap() else { panic!("not open") };
        sender.send(&serde_json::json!({ "type": "dropTables" })).unwrap();
        drop(side);
        assert!(!FromPhone::Send { text: String::new(), time_zone: String::new() }.is_pre_login());
        assert!(FromPhone::QrRequest.is_pre_login());
    }

    /// SEC D-4: a password never reaches a log through `{:?}`.
    #[test]
    fn a_password_is_never_printed() {
        let login = FromPhone::Login { username: "user10".into(), password: "secret".into() };
        assert!(!format!("{login:?}").contains("secret"));
    }

    /// The wire form the phone's client is built from (dev-notes-phase-a.md, "Wire protocol").
    #[test]
    fn requests_and_numbered_frames_have_the_documented_form() {
        let request: Request = serde_json::from_str(r#"{"id":7,"type":"decide","token":"ab","confirm":true}"#).unwrap();
        assert_eq!(request, Request { id: 7, frame: FromPhone::Decide { token: "ab".into(), confirm: true } });
        let ping: Request = serde_json::from_str(r#"{"type":"ping"}"#).unwrap();
        assert_eq!(ping, Request { id: 0, frame: FromPhone::Ping });
        assert!(serde_json::from_str::<Request>(r#"{"id":8,"type":"dropTables"}"#).is_err());

        let failed = ToPhone::Failed { request: 7, message: Message::new("assistant.errors.busy") };
        assert_eq!(
            serde_json::to_value(Numbered { seq: 3, frame: &failed }).unwrap(),
            serde_json::json!({ "seq": 3, "type": "failed", "request": 7, "message": { "key": "assistant.errors.busy" } })
        );
        let connected = ToPhone::Connected {
            full_name: "User 10".into(),
            computer: "DESKTOP-TEST".into(),
            resume_secret: "00".into(),
            resumed: false,
            status: Status { offline: true, can_create_patients: false },
            conversation: None,
        };
        assert_eq!(
            serde_json::to_value(&connected).unwrap(),
            serde_json::json!({
                "type": "connected", "fullName": "User 10", "computer": "DESKTOP-TEST", "resumeSecret": "00", "resumed": false,
                "offline": true, "canCreatePatients": false, "conversation": null
            })
        );
        let shown = ToPhone::Assistant { conversation: "0a".into(), event: assistant::Event::Working { tool: "create_appointment" } };
        assert_eq!(
            serde_json::to_value(Numbered { seq: 4, frame: &shown }).unwrap(),
            serde_json::json!({
                "seq": 4, "type": "assistant", "conversation": "0a", "event": { "kind": "working", "tool": "create_appointment" }
            })
        );
    }

    /// SEC N-5: the oldest messages go first, by number and by size, so a connect always fits one frame.
    #[test]
    fn a_long_conversation_is_cut_to_one_frame() {
        let message = |text: String| StoredMessage {
            kind: "assistant".into(),
            text,
            images: 0,
            voice_notes: 0,
            tool: String::new(),
            outcome: String::new(),
            patient_id: None,
            appointment_id: None,
            clash_warning: false,
            check_not_run: false,
            missing_permission: String::new(),
            created_at: 0,
        };
        let short = Conversation::newest("0a".into(), (0..150).map(|i| message(i.to_string())).collect());
        assert_eq!((short.messages.len(), short.messages[0].text.as_str(), short.messages[99].text.as_str()), (100, "50", "149"));

        let long = Conversation::newest("0a".into(), (0..20).map(|i| message(format!("{i} {}", "ب".repeat(50_000)))).collect());
        assert_eq!(long.messages.last().unwrap().text.split(' ').next(), Some("19"));
        assert!((5..12).contains(&long.messages.len()), "{}", long.messages.len());
        assert!(serde_json::to_vec(&long).unwrap().len() < lan_channel::MAX_FRAME - 16);
        assert!(Conversation::newest("0a".into(), Vec::new()).messages.is_empty());
    }

    /// RC-6: a device sending one byte at a time is cut off at the deadline, not kept per byte.
    #[test]
    fn a_trickling_sender_is_cut_off_at_the_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut slow = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let trickle = thread::spawn(move || {
            for byte in [0u8, 0, 0, 40].into_iter().chain(std::iter::repeat(7)) {
                if std::io::Write::write_all(&mut slow, &[byte]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let started = Instant::now();
        let read = read_frame_by(&mut stream, MAX_PRE_LOGIN_FRAME, started + Duration::from_millis(400));
        assert!(matches!(read, Err(ChannelError::Io(ref e)) if e.kind() == io::ErrorKind::TimedOut), "{read:?}");
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(stream);
        trickle.join().unwrap();
    }

    /// Waiting for a frame never reads part of it: a frame arriving in pieces still opens.
    #[test]
    fn waiting_does_not_cut_a_frame() {
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, _side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            while !receiver.wait(Duration::from_millis(20)).unwrap() {}
            assert_eq!(receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT).unwrap(), FromPhone::QrRequest);
        });
        let Answer::Open { mut sender, .. } = answer.unwrap() else { panic!("not open") };
        thread::sleep(Duration::from_millis(60));
        let sealed = sender.cipher.seal(&serde_json::to_vec(&FromPhone::QrRequest).unwrap());
        let frame = [u32::try_from(sealed.len()).unwrap().to_be_bytes().as_slice(), &sealed].concat();
        let (first, rest) = frame.split_at(6);
        std::io::Write::write_all(&mut sender.stream, first).unwrap();
        thread::sleep(Duration::from_millis(100));
        std::io::Write::write_all(&mut sender.stream, rest).unwrap();
    }
}

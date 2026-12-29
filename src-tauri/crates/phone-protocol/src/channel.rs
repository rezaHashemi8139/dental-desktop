//! The encrypted connection between the phone app and this computer (mobile spec FR-1a, FR-2;
//! SEC-012 RC-2, RC-6), over TCP on the clinic network.
//!
//! One-sided: the computer proves who is logged in here with the server's certificate of that
//! colleague's X25519 key (certificate.rs); the phone has no certificate and proves nothing
//! until it logs in (password or QR code) inside the channel. Phone P, computer C, each with a
//! fresh ephemeral key e, and the computer's certified key s_C:
//!   1. P -> C: MAGIC || VERSION || e_P
//!   2. C -> P: MAGIC || VERSION || READY || e_C || seal(handshake key, certificate of C)
//!      (or MAGIC || VERSION || NO_ACCOUNT / OLD_VERSION, and the link closes)
//!
//! The handshake key comes from X25519(e_P, e_C) only: it hides the certificate (names) from
//! anyone listening. The channel keys come from X25519(e_P, e_C) || X25519(e_P, s_C), with the
//! transcript as the salt, so only the holder of the certificate's private key derives them
//! (a copied certificate is useless). The computer's first frame (the desktop's `ToPhone::Welcome`) proves it
//! to the phone; the phone checks the certificate's signature, expiry and version before it
//! sends anything that matters. Frames: a 4-byte big-endian length, then XChaCha20-Poly1305 with
//! a counter nonce (crypto::ChannelCipher): at most `MAX_PRE_LOGIN_FRAME` until the phone is
//! connected, then `frames::MAX_FRAME`.

use std::io::{self, Read};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

use prost::Message as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{self, ChannelCipher, KeyPair};
use crate::frames::{self, ChannelError, Result};
use crate::files::FileEnd;
use crate::media::{Kind, Piece};
use crate::proto::SignedPeerCertificate;

const MAGIC: &[u8; 4] = b"DMOB";
/// The bridge protocol's version: a phone of another version is told to update (FR-7, AC-59).
pub const BRIDGE_VERSION: u8 = 4;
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

/// The colleague a computer proves in the handshake: their certificate and its private key.
pub trait ComputerIdentity {
    fn signed(&self) -> &SignedPeerCertificate;
    fn key_pair(&self) -> crypto::Result<KeyPair>;
}

/// What the phone sends. Before it is connected only `Login`, `QrRequest`, `QrSubmit` and
/// `Resume` are accepted (RC-6); anything else closes the link.
#[derive(Debug, PartialEq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum FromPhone {
    /// Method (a): the phone matched `username` with this computer's signed username (RC-1).
    /// `device`: the phone's model, for display. `key`: the phone key it holds already for this computer and colleague,
    /// which the new one replaces.
    Login {
        username: String,
        password: Password,
        device: String,
        key: Option<PhoneKey>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phone: Option<AboutPhone>,
    },
    /// Method (b): show a QR code on this computer for this link. Only for a phone that logged in here with the
    /// password before: `key` is what it got then (`phone_key` of `Connected`).
    QrRequest {
        key: PhoneKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phone: Option<AboutPhone>,
    },
    /// The scanned code's secret (hex), on the link that asked for it.
    QrSubmit { code: String },
    /// A silent return to the phone's session with its single-use secret (RC-5, FR-19). `last_seq`: the
    /// last numbered frame the phone received; the later ones are sent again. None: the phone holds
    /// nothing any more and gets its conversation anew.
    Resume { secret: ResumeSecret, last_seq: Option<u64> },
    NewConversation,
    /// What an empty conversation may suggest: only if `Connected` said `suggestions`.
    Suggestions,
    /// The computer downloads the speech model it offers: only if its `Status` has `speech_model`. Open until all of it
    /// is there, however long that takes.
    InstallSpeechModel,
    /// The colleague's conversations, newest first; the page after `after` (FR-32).
    Conversations { after: Option<ListedAt> },
    /// Shows this conversation on the phone (FR-33).
    Open { conversation: String },
    /// The messages of the conversation the phone shows before number `before` (FR-33).
    Messages { conversation: String, before: i64 },
    /// Deletes one of the colleague's conversations (FR-34).
    Delete { conversation: String },
    /// `photos`: the requests that attached the photos of the message, in order (FR-37).
    Send {
        text: String,
        time_zone: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        photos: Vec<u64>,
    },
    /// Turns the recording of request `attachment` into text for the colleague to check; nothing is asked with it
    /// (FR-27).
    Transcribe { attachment: u64, time_zone: String },
    /// The colleague dropped that text: what he sends next is typed.
    DiscardTranscript,
    /// A photo or recording of `size` bytes follows in pieces (media.rs). `Done` when all of it arrived and is
    /// what it says; what is refused gets `Failed`, and its pieces already on their way are ignored.
    Attach { kind: Kind, size: usize },
    /// The computer forgets what was attached and not used: the colleague stopped, or a part of it failed.
    DropAttachments,
    /// `payment` only with a payment card's «ثبت دریافتی» (spec-payment-doctor FR-117).
    Decide {
        token: String,
        confirm: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payment: Option<PaymentTap>,
    },
    Recheck { token: String },
    Retry,
    Stop,
    Undo { token: String },
    /// Asks to send a file of `size` bytes (files.rs). Its pieces follow after `FileAccepted`; `Done` when all of it
    /// is saved.
    SendFile { name: String, size: u64 },
    /// The colleague stopped sending the file of request `request`, which then gets its `Failed`. Like the three
    /// frames below it has no `id` and no answer of its own, and is ignored when that file is over.
    StopFile { request: u64 },
    /// The colleague chose where to save the offered file `file`: its pieces may come.
    TakeFile { file: u64 },
    /// So many bytes of it are written: the computer may send its next piece.
    FileReceived { file: u64, bytes: u64 },
    FileEnded { file: u64, end: FileEnd },
    /// «قطع اتصال».
    Disconnect,
    Ping,
}

/// What a phone says of itself. It is no proof, as a changed app could say anything: only the phone key is one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
pub struct AboutPhone {
    /// The same whenever this phone connects, also after the app was installed again: 64 hex digits. None: Android
    /// gave none.
    #[serde(default)]
    pub id: Option<String>,
    /// What its owner calls it, "" if unknown.
    #[serde(default)]
    pub name: String,
    /// Maker and model.
    #[serde(default)]
    pub model: String,
}

/// All the phone may add to the tap on a payment card. Any other field ends the link, so a changed app cannot name an amount or
/// a patient (AC-227).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
#[serde(deny_unknown_fields)]
pub struct PaymentTap {
    /// A key under `payments.methods`; the computer checks it.
    pub method: String,
    /// The tick that an amount above the debt is an advance (FR-106).
    pub advance: bool,
}

/// A conversation's place in the list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub struct ListedAt {
    /// Unix milliseconds.
    pub updated_at: i64,
    pub id: String,
}

/// A frame of a connected phone. `id`, counted up by the phone from 1 in a phone session, comes back in the `Done` or `Failed`
/// that ends the request (`Ping`, `Disconnect` and the frames about a file on its way need none).
#[derive(Debug, PartialEq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
pub struct Request {
    #[serde(default)]
    pub id: u64,
    #[serde(flatten)]
    pub frame: FromPhone,
}

/// What a connected phone sends.
pub enum Incoming<T> {
    Frame(T),
    Piece(Piece),
}

/// The secret of a phone session's next link, in hex.
pub type ResumeSecret = Password;
/// The key of a phone that logged in with the password, in hex.
pub type PhoneKey = Password;

/// A password or another secret the phone sent: never printed (`Debug` hides it) and wiped when dropped.
#[derive(Clone, PartialEq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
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

#[cfg(any(test, feature = "phone"))]
impl From<&str> for Password {
    fn from(password: &str) -> Self {
        Self(password.to_owned())
    }
}

impl FromPhone {
    /// Whether the frame may come before the phone is connected.
    pub fn is_pre_login(&self) -> bool {
        matches!(self, Self::Login { .. } | Self::QrRequest { .. } | Self::QrSubmit { .. } | Self::Resume { .. })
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
        self.send_plain(&Zeroizing::new(serde_json::to_vec(frame).map_err(io::Error::other)?))
    }

    /// Sends an already serialized frame.
    pub fn send_plain(&mut self, plain: &[u8]) -> io::Result<()> {
        let sealed = self.cipher.seal(plain);
        frames::write_frame(&mut self.stream, &sealed)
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
        parse(&self.open_by(deadline)?)
    }

    /// The next frame or piece, all of it by `deadline`.
    pub fn receive_incoming_by<T: DeserializeOwned>(&mut self, deadline: Instant) -> Result<Incoming<T>> {
        match Piece::open(self.open_by(deadline)?) {
            Ok(piece) => Ok(Incoming::Piece(piece)),
            Err(plain) => parse(&plain).map(Incoming::Frame),
        }
    }

    fn open_by(&mut self, deadline: Instant) -> Result<Zeroizing<Vec<u8>>> {
        let sealed = read_frame_by(&mut self.stream, self.max_frame, deadline)?;
        Ok(self.cipher.open(&sealed)?)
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

    /// The phone is connected: frames up to `frames::MAX_FRAME` from now on.
    pub fn connected(&mut self) {
        self.max_frame = frames::MAX_FRAME;
    }
}

fn parse<T: DeserializeOwned>(plain: &[u8]) -> Result<T> {
    serde_json::from_slice(plain).map_err(|_| ChannelError::Refused("invalid frame"))
}

/// Runs the computer's side of the handshake on a link a phone opened, whose hello must have arrived
/// by `deadline`. `me`: the logged-in, unlocked colleague's identity, None when there is none (the
/// phone is told and the link closes).
pub fn accept<I: ComputerIdentity>(mut stream: TcpStream, me: Option<&I>, deadline: Instant) -> Result<(Sender, Receiver)> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let hello = read_frame_by(&mut stream, MAX_PRE_LOGIN_FRAME, deadline)?;
    if hello.len() < MAGIC.len() + 1 || &hello[..MAGIC.len()] != MAGIC {
        return Err(ChannelError::Refused("not a phone"));
    }
    if hello[MAGIC.len()] != BRIDGE_VERSION {
        let _ = frames::write_frame(&mut stream, &status(OLD_VERSION));
        return Err(ChannelError::Refused("phone of another version"));
    }
    if hello.len() != HELLO_LEN {
        return Err(ChannelError::Refused("not a phone"));
    }
    let Some(me) = me else {
        let _ = frames::write_frame(&mut stream, &status(NO_ACCOUNT));
        return Err(ChannelError::Refused("no account open"));
    };
    let phone_ephemeral: [u8; 32] = hello[MAGIC.len() + 1..].try_into().expect("32 bytes");
    let ephemeral = KeyPair::generate();
    let signed = me.signed().encode_to_vec();

    let ee = ephemeral.agree(&phone_ephemeral)?;
    let handshake_salt = [phone_ephemeral.as_slice(), &ephemeral.public].concat();
    let (_, handshake_to_phone) = crypto::channel_keys(ee.as_ref(), &handshake_salt, HANDSHAKE_INFO);
    let reply = [status(READY), ephemeral.public.to_vec(), ChannelCipher::new(&handshake_to_phone).seal(&signed)].concat();
    frames::write_frame(&mut stream, &reply)?;

    let es = me.key_pair()?.agree(&phone_ephemeral)?;
    let (to_computer, to_phone) = channel_keys(&ee, &es, &phone_ephemeral, &ephemeral.public, &signed);
    let sender = Sender { stream: stream.try_clone()?, cipher: ChannelCipher::new(&to_phone) };
    let receiver = Receiver { stream, cipher: ChannelCipher::new(&to_computer), max_frame: MAX_PRE_LOGIN_FRAME };
    Ok((sender, receiver))
}

/// Reads one frame, all of it by `deadline` (RC-6): a sender trickling bytes cannot hold the link.
fn read_frame_by(stream: &mut TcpStream, max: usize, deadline: Instant) -> Result<Vec<u8>> {
    frames::read_frame(&mut ByDeadline { stream, deadline }, max)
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
fn channel_keys(ee: &[u8; 32], es: &[u8; 32], phone_ephemeral: &[u8; 32], computer_ephemeral: &[u8; 32], signed: &[u8]) -> crypto::ChannelKeys {
    let shared = Zeroizing::new([ee.as_slice(), es.as_slice()].concat());
    let transcript = crypto::sha256(&[MAGIC.as_slice(), &[BRIDGE_VERSION], phone_ephemeral, computer_ephemeral, signed].concat());
    crypto::channel_keys(&shared, &transcript, CHANNEL_INFO)
}

#[cfg(any(test, feature = "phone"))]
pub mod phone;

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use ed25519_dalek::{Signer as _, SigningKey};

    use super::phone::{connect, Answer};
    use super::*;
    use crate::proto::PeerCertificate;

    const CLINIC: [u8; 16] = [7; 16];

    struct Identity {
        pair: KeyPair,
        signed: SignedPeerCertificate,
    }

    impl ComputerIdentity for Identity {
        fn signed(&self) -> &SignedPeerCertificate {
            &self.signed
        }

        fn key_pair(&self) -> crypto::Result<KeyPair> {
            Ok(KeyPair::from_secret(*self.pair.secret_bytes()))
        }
    }

    /// A server key for tests, and its public half.
    fn server_key() -> (SigningKey, [u8; 32]) {
        let key = SigningKey::from_bytes(&[42; 32]);
        let public = key.verifying_key().to_bytes();
        (key, public)
    }

    /// An identity of user `user` on installation `installation` of `clinic`, valid until `expires`.
    fn identity(server: &SigningKey, clinic: [u8; 16], installation: u8, user: u8, expires: i64) -> Identity {
        let pair = KeyPair::generate();
        let certificate = PeerCertificate {
            clinic_id: clinic.to_vec(),
            installation_id: vec![installation; 16],
            user_id: vec![user; 16],
            full_name: format!("User {user}"),
            username: format!("user{user}"),
            public_key: pair.public.to_vec(),
            issued_at: None,
            expires_at: Some(prost_types::Timestamp { seconds: expires, nanos: 0 }),
        }
        .encode_to_vec();
        let signature = server.sign(&[b"dental/peer-certificate/v1".as_slice(), &certificate].concat()).to_bytes().to_vec();
        Identity { pair, signed: SignedPeerCertificate { certificate, signature } }
    }

    /// The first frame of the computer.
    fn welcome() -> serde_json::Value {
        serde_json::json!({ "type": "welcome", "computer": "DESKTOP-TEST", "mobileAllowed": true })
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
    fn link(me: Option<Identity>, version: u8, computer: impl FnOnce(Result<(Sender, Receiver)>) + Send + 'static) -> (Result<Answer>, Side) {
        let (_, public) = server_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let side = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            computer(accept(stream, me.as_ref(), Instant::now() + HANDSHAKE_TIMEOUT));
        });
        (connect(TcpStream::connect(address).unwrap(), &public, 1000, version, Instant::now() + HANDSHAKE_TIMEOUT), Side(Some(side)))
    }

    /// SEC D-4: a password or phone key never reaches a log through `{:?}`.
    #[test]
    fn a_password_is_never_printed() {
        let login = FromPhone::Login { username: "user10".into(), password: "secret".into(), device: "Pixel".into(), key: Some("secret".into()), phone: None };
        assert!(!format!("{login:?}").contains("secret"));
        assert!(!format!("{:?}", FromPhone::QrRequest { key: "secret".into(), phone: None }).contains("secret"));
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
            assert_eq!(receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT).unwrap(), FromPhone::Ping);
        });
        let Answer::Open { mut sender, .. } = answer.unwrap() else { panic!("not open") };
        thread::sleep(Duration::from_millis(60));
        let sealed = sender.cipher.seal(&serde_json::to_vec(&FromPhone::Ping).unwrap());
        let frame = [u32::try_from(sealed.len()).unwrap().to_be_bytes().as_slice(), &sealed].concat();
        let (first, rest) = frame.split_at(6);
        std::io::Write::write_all(&mut sender.stream, first).unwrap();
        thread::sleep(Duration::from_millis(100));
        std::io::Write::write_all(&mut sender.stream, rest).unwrap();
    }
}

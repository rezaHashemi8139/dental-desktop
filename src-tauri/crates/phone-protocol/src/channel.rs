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
use zeroize::Zeroize;

use crate::crypto::{self, ChannelCipher, KeyPair};
use crate::frames::{self, ChannelError, Result};
use crate::proto::SignedPeerCertificate;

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
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
pub struct Request {
    #[serde(default)]
    pub id: u64,
    #[serde(flatten)]
    pub frame: FromPhone,
}

/// A password the phone sent: never printed (`Debug` hides it) and wiped when dropped.
#[derive(PartialEq, Deserialize)]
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
        matches!(self, Self::Login { .. } | Self::QrRequest | Self::QrSubmit { .. } | Self::Resume { .. })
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

    /// The phone is connected: frames up to `frames::MAX_FRAME` from now on.
    pub fn connected(&mut self) {
        self.max_frame = frames::MAX_FRAME;
    }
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
    let shared = zeroize::Zeroizing::new([ee.as_slice(), es.as_slice()].concat());
    let transcript = crypto::sha256(&[MAGIC.as_slice(), &[BRIDGE_VERSION], phone_ephemeral, computer_ephemeral, signed].concat());
    crypto::channel_keys(&shared, &transcript, CHANNEL_INFO)
}

/// The phone's side, as the phone app runs it (phase B ports it to the phone's Rust crate): for tests.
#[cfg(any(test, feature = "phone"))]
pub mod phone {
    use super::*;
    use crate::certificate;
    use crate::proto::PeerCertificate;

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
        frames::write_frame(&mut stream, &[MAGIC.as_slice(), &[version], &ephemeral.public].concat())?;
        let reply = frames::read_frame(&mut stream, MAX_PRE_LOGIN_FRAME)?;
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
        let (_, handshake_to_phone) = crypto::channel_keys(ee.as_ref(), &salt, HANDSHAKE_INFO);
        let signed_bytes = ChannelCipher::new(&handshake_to_phone).open(&rest[32..])?.to_vec();
        let signed = SignedPeerCertificate::decode(signed_bytes.as_slice()).map_err(|_| ChannelError::Refused("invalid certificate"))?;
        let certificate = certificate::open_certificate(server_key, &signed)?;
        if certificate::expires_at(&certificate) <= now {
            return Err(ChannelError::Refused("certificate expired"));
        }
        let computer_static: [u8; 32] = certificate.public_key.as_slice().try_into().expect("checked by open_certificate");
        let es = ephemeral.agree(&computer_static)?;
        let (to_computer, to_phone) = channel_keys(&ee, &es, &ephemeral.public, &computer_ephemeral, &signed_bytes);
        let sender = Sender { stream: stream.try_clone()?, cipher: ChannelCipher::new(&to_computer) };
        let mut receiver = Receiver { stream, cipher: ChannelCipher::new(&to_phone), max_frame: frames::MAX_FRAME };
        let welcome = receiver.receive(HANDSHAKE_TIMEOUT)?;
        Ok(Answer::Open { certificate, sender, receiver, welcome })
    }
}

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
        serde_json::json!({ "type": "welcome", "computer": "DESKTOP-TEST", "mobileAllowed": true, "acceptsMedia": false })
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
        (connect(TcpStream::connect(address).unwrap(), &public, 1000, version), Side(Some(side)))
    }

    /// SEC D-4: a password never reaches a log through `{:?}`.
    #[test]
    fn a_password_is_never_printed() {
        let login = FromPhone::Login { username: "user10".into(), password: "secret".into() };
        assert!(!format!("{login:?}").contains("secret"));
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

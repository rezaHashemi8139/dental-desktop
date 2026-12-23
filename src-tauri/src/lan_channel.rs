//! An encrypted, mutually authenticated connection between two installations of the
//! same clinic on the local network (lan.rs), over TCP.
//!
//! Each side proves who it is with the server's certificate of its user's X25519 key
//! (peer_identity.rs): only the holder of a certified key can finish the handshake.
//! Initiator I, responder R, each with a fresh ephemeral key e and a certified key s:
//!   1. I -> R: MAGIC || VERSION || e_I
//!   2. R -> I: MAGIC || VERSION || e_R || seal(handshake key R->I, certificate of R)
//!   3. I -> R: seal(handshake key I->R, certificate of I)
//!
//! The handshake keys come from X25519(e_I, e_R) only: they hide the certificates
//! (names) from anyone listening, nothing more. The channel keys come from
//!   X25519(e_I, e_R) || X25519(s_I, e_R) || X25519(e_I, s_R)
//! with the whole transcript as the salt, so only the two certified key holders can
//! derive them, and both certificates are bound to them. Each side sends its first
//! frame at once; the other refuses the connection unless it opens.
//! Frames: a 4-byte big-endian length, then XChaCha20-Poly1305 with a counter nonce
//! (secure::ChannelCipher), so a frame replayed, dropped or reordered breaks the channel.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

use prost::Message as _;
use serde::{Deserialize, Serialize};

use crate::peer_identity::{self, PeerIdentity};
use crate::proto::{PeerCertificate, SignedPeerCertificate};
use crate::secure::{self, ChannelCipher, KeyPair};

const MAGIC: &[u8; 4] = b"DLAN";
const VERSION: u8 = 1;
const HELLO_LEN: usize = MAGIC.len() + 1 + 32;
const HANDSHAKE_INFO: &[u8] = b"dental/lan/v1/handshake";
const CHANNEL_INFO: &[u8] = b"dental/lan/v1/channel";
/// Largest frame accepted, sealed: anything bigger is a broken or hostile peer.
pub const MAX_FRAME: usize = 1 << 20;
/// The handshake must finish within this.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A write that blocks longer than this breaks the channel.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// What travels on an open channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Frame {
    /// The sender's state: the first frame each side sends, and again whenever it changes.
    Status { locked: bool },
    /// The sender's renewed certificate (SignedPeerCertificate, protobuf).
    Certificate { signed: Vec<u8> },
    /// Keeps a quiet channel alive (see lan.rs).
    Ping,
}

/// Why a channel could not be opened or broke.
#[derive(Debug)]
pub enum ChannelError {
    Io(io::Error),
    /// The other side is not a valid installation of this clinic, or broke the protocol.
    Refused(&'static str),
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChannelError::Io(e) => write!(f, "{e}"),
            ChannelError::Refused(why) => f.write_str(why),
        }
    }
}

impl From<io::Error> for ChannelError {
    fn from(e: io::Error) -> Self {
        ChannelError::Io(e)
    }
}

impl From<secure::CryptoError> for ChannelError {
    fn from(e: secure::CryptoError) -> Self {
        ChannelError::Refused(e.0)
    }
}

pub type Result<T> = std::result::Result<T, ChannelError>;

/// What a peer's certificate must match: this clinic, another installation, not expired.
pub struct Expectations<'a> {
    pub signing_public_key: &'a [u8; 32],
    pub clinic_id: &'a [u8],
    pub installation_id: &'a [u8],
    /// Unix seconds.
    pub now: i64,
}

impl Expectations<'_> {
    /// The certificate in `signed`, if it is one the server signed for another
    /// installation of this clinic and has not expired.
    pub fn check(&self, signed: &SignedPeerCertificate) -> Result<PeerCertificate> {
        let certificate = peer_identity::open_certificate(self.signing_public_key, signed)?;
        if certificate.clinic_id != self.clinic_id {
            return Err(ChannelError::Refused("peer of another clinic"));
        }
        if certificate.installation_id == self.installation_id {
            return Err(ChannelError::Refused("peer is this installation"));
        }
        if peer_identity::expires_at(&certificate) <= self.now {
            return Err(ChannelError::Refused("peer certificate expired"));
        }
        Ok(certificate)
    }
}

/// Writes one frame: a 4-byte big-endian length, then the payload (at most `MAX_FRAME`).
pub fn write_frame(stream: &mut TcpStream, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).ok().filter(|&len| len as usize <= MAX_FRAME).ok_or(io::ErrorKind::InvalidInput)?;
    let mut buffer = Vec::with_capacity(4 + payload.len());
    buffer.extend_from_slice(&len.to_be_bytes());
    buffer.extend_from_slice(payload);
    stream.write_all(&buffer)
}

/// Reads one frame of at most `max` bytes; a longer one is refused.
pub fn read_frame(stream: &mut impl Read, max: usize) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(ChannelError::Refused("frame too large"));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok(payload)
}

fn hello(ephemeral: &KeyPair) -> Vec<u8> {
    [MAGIC.as_slice(), &[VERSION], &ephemeral.public].concat()
}

/// The ephemeral key in a hello, and what follows it.
fn parse_hello(frame: &[u8]) -> Result<([u8; 32], &[u8])> {
    if frame.len() < HELLO_LEN || &frame[..MAGIC.len()] != MAGIC || frame[MAGIC.len()] != VERSION {
        return Err(ChannelError::Refused("not a clinic installation"));
    }
    let key = frame[MAGIC.len() + 1..HELLO_LEN].try_into().expect("32 bytes");
    Ok((key, &frame[HELLO_LEN..]))
}

fn decode_signed(bytes: &[u8]) -> Result<SignedPeerCertificate> {
    SignedPeerCertificate::decode(bytes).map_err(|_| ChannelError::Refused("invalid peer certificate"))
}

/// The sending half of a channel. Cloned streams share the socket: `shutdown` ends both halves.
pub struct Sender {
    stream: TcpStream,
    cipher: ChannelCipher,
}

impl Sender {
    pub fn send(&mut self, frame: &Frame) -> io::Result<()> {
        let plain = serde_json::to_vec(frame).map_err(io::Error::other)?;
        let sealed = self.cipher.seal(&plain);
        write_frame(&mut self.stream, &sealed)
    }

    /// Ends the channel; the receiving half's next read fails.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// The receiving half of a channel.
pub struct Receiver {
    stream: TcpStream,
    cipher: ChannelCipher,
}

impl Receiver {
    /// The next frame. `timeout`: how long to wait for it.
    pub fn receive(&mut self, timeout: Duration) -> Result<Frame> {
        self.stream.set_read_timeout(Some(timeout))?;
        let sealed = read_frame(&mut self.stream, MAX_FRAME)?;
        let plain = self.cipher.open(&sealed)?;
        serde_json::from_slice(&plain).map_err(|_| ChannelError::Refused("invalid frame"))
    }
}

/// An open channel: the peer's certificate and the two halves.
pub struct Channel {
    pub peer: PeerCertificate,
    pub sender: Sender,
    pub receiver: Receiver,
}

/// Runs the handshake on `stream` as the side that connected (`initiator`) or
/// accepted, then sends `first` and waits for the peer's first frame, which proves
/// it derived the same keys. Returns the channel and that frame.
pub fn open(
    mut stream: TcpStream,
    initiator: bool,
    me: &PeerIdentity,
    expect: &Expectations,
    first: &Frame,
) -> Result<(Channel, Frame)> {
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let ephemeral = KeyPair::generate();
    let my_signed = me.signed.encode_to_vec();

    let (peer_ephemeral, peer_signed_bytes) = if initiator {
        write_frame(&mut stream, &hello(&ephemeral))?;
        let reply = read_frame(&mut stream, MAX_FRAME)?;
        let (peer_ephemeral, sealed) = parse_hello(&reply)?;
        let (to_responder, to_initiator) = handshake_keys(&ephemeral, &peer_ephemeral, &ephemeral.public, &peer_ephemeral)?;
        let peer_signed = ChannelCipher::new(&to_initiator).open(sealed)?.to_vec();
        write_frame(&mut stream, &ChannelCipher::new(&to_responder).seal(&my_signed))?;
        (peer_ephemeral, peer_signed)
    } else {
        let hello_frame = read_frame(&mut stream, MAX_FRAME)?;
        let (peer_ephemeral, rest) = parse_hello(&hello_frame)?;
        if !rest.is_empty() {
            return Err(ChannelError::Refused("unexpected handshake data"));
        }
        let (to_responder, to_initiator) = handshake_keys(&ephemeral, &peer_ephemeral, &peer_ephemeral, &ephemeral.public)?;
        let reply = [hello(&ephemeral), ChannelCipher::new(&to_initiator).seal(&my_signed)].concat();
        write_frame(&mut stream, &reply)?;
        let peer_signed = ChannelCipher::new(&to_responder).open(&read_frame(&mut stream, MAX_FRAME)?)?.to_vec();
        (peer_ephemeral, peer_signed)
    };

    let peer = expect.check(&decode_signed(&peer_signed_bytes)?)?;
    let peer_static: [u8; 32] = peer.public_key.as_slice().try_into().expect("checked by open_certificate");
    let my_static = me.key_pair()?;

    // ee || se || es, where s is the initiator's static key and e the responder's
    // ephemeral one (se), and the other way round (es).
    let ee = ephemeral.agree(&peer_ephemeral)?;
    let (se, es) = if initiator {
        (my_static.agree(&peer_ephemeral)?, ephemeral.agree(&peer_static)?)
    } else {
        (ephemeral.agree(&peer_static)?, my_static.agree(&peer_ephemeral)?)
    };
    let shared = zeroize::Zeroizing::new([ee.as_slice(), se.as_slice(), es.as_slice()].concat());
    let (initiator_ephemeral, responder_ephemeral) =
        if initiator { (ephemeral.public, peer_ephemeral) } else { (peer_ephemeral, ephemeral.public) };
    let (initiator_signed, responder_signed) =
        if initiator { (my_signed.as_slice(), peer_signed_bytes.as_slice()) } else { (peer_signed_bytes.as_slice(), my_signed.as_slice()) };
    let transcript = secure::sha256(
        &[MAGIC.as_slice(), &[VERSION], &initiator_ephemeral, &responder_ephemeral, responder_signed, initiator_signed].concat(),
    );
    let (to_responder, to_initiator) = secure::channel_keys(&shared, &transcript, CHANNEL_INFO);
    let (send_key, receive_key) = if initiator { (to_responder, to_initiator) } else { (to_initiator, to_responder) };

    let mut sender = Sender { stream: stream.try_clone()?, cipher: ChannelCipher::new(&send_key) };
    let mut receiver = Receiver { stream, cipher: ChannelCipher::new(&receive_key) };
    sender.send(first)?;
    let peer_first = receiver.receive(HANDSHAKE_TIMEOUT)?;
    Ok((Channel { peer, sender, receiver }, peer_first))
}

/// The keys that hide the certificates: (initiator to responder, responder to initiator).
fn handshake_keys(
    mine: &KeyPair,
    theirs: &[u8; 32],
    initiator_ephemeral: &[u8; 32],
    responder_ephemeral: &[u8; 32],
) -> Result<secure::ChannelKeys> {
    let shared = mine.agree(theirs)?;
    let salt = [initiator_ephemeral.as_slice(), responder_ephemeral].concat();
    Ok(secure::channel_keys(shared.as_ref(), &salt, HANDSHAKE_INFO))
}

#[cfg(test)]
pub mod tests {
    use std::net::TcpListener;
    use std::thread;

    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    pub const CLINIC: [u8; 16] = [7; 16];

    /// A server key for tests, and its public half.
    pub fn server_key() -> (SigningKey, [u8; 32]) {
        let key = SigningKey::from_bytes(&[42; 32]);
        let public = key.verifying_key().to_bytes();
        (key, public)
    }

    pub fn signed_certificate(server: &SigningKey, certificate: &PeerCertificate) -> SignedPeerCertificate {
        let bytes = certificate.encode_to_vec();
        let signature = server.sign(&[b"dental/peer-certificate/v1".as_slice(), &bytes].concat()).to_bytes().to_vec();
        SignedPeerCertificate { certificate: bytes, signature }
    }

    /// An identity of user `user` on installation `installation` of `clinic`, valid until `expires`.
    pub fn identity(server: &SigningKey, clinic: [u8; 16], installation: u8, user: u8, expires: i64) -> PeerIdentity {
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
        };
        let signed = signed_certificate(server, &certificate);
        PeerIdentity::new(&server.verifying_key().to_bytes(), &pair, signed, &[installation; 16], &[user; 16]).unwrap()
    }

    fn expectations<'a>(public: &'a [u8; 32], me: &'a PeerIdentity) -> Expectations<'a> {
        Expectations { signing_public_key: public, clinic_id: &me.certificate.clinic_id, installation_id: &me.certificate.installation_id, now: 1000 }
    }

    type Opened = Result<(Channel, Frame)>;

    /// Opens a channel between `a` (initiator) and `b` over loopback TCP.
    fn connect(public: [u8; 32], a: PeerIdentity, b: PeerIdentity) -> (Opened, Opened) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let responder = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            open(stream, false, &b, &expectations(&public, &b), &Frame::Status { locked: true })
        });
        let stream = TcpStream::connect(address).unwrap();
        let initiated = open(stream, true, &a, &expectations(&public, &a), &Frame::Status { locked: false });
        (initiated, responder.join().unwrap())
    }

    #[test]
    fn colleagues_of_one_clinic_connect() {
        let (server, public) = server_key();
        let (a, b) = (identity(&server, CLINIC, 1, 10, 2000), identity(&server, CLINIC, 2, 20, 2000));
        let (initiated, accepted) = connect(public, a, b);
        let (mut initiated, first_from_b) = initiated.unwrap();
        let (mut accepted, first_from_a) = accepted.unwrap();
        assert_eq!(first_from_b, Frame::Status { locked: true });
        assert_eq!(first_from_a, Frame::Status { locked: false });
        assert_eq!(initiated.peer.user_id, vec![20; 16]);
        assert_eq!(accepted.peer.full_name, "User 10");

        initiated.sender.send(&Frame::Ping).unwrap();
        assert_eq!(accepted.receiver.receive(HANDSHAKE_TIMEOUT).unwrap(), Frame::Ping);
        accepted.sender.send(&Frame::Status { locked: false }).unwrap();
        assert_eq!(initiated.receiver.receive(HANDSHAKE_TIMEOUT).unwrap(), Frame::Status { locked: false });
    }

    #[test]
    fn other_clinics_and_expired_certificates_are_refused() {
        let (server, public) = server_key();
        let other_clinic = identity(&server, [8; 16], 2, 20, 2000);
        let (initiated, _) = connect(public, identity(&server, CLINIC, 1, 10, 2000), other_clinic);
        assert!(matches!(initiated, Err(ChannelError::Refused("peer of another clinic"))));

        let expired = identity(&server, CLINIC, 2, 20, 999);
        let (initiated, _) = connect(public, identity(&server, CLINIC, 1, 10, 2000), expired);
        assert!(matches!(initiated, Err(ChannelError::Refused("peer certificate expired"))));
    }

    #[test]
    fn certificates_not_signed_by_the_server_are_refused() {
        let (server, public) = server_key();
        let forger = SigningKey::from_bytes(&[13; 32]);
        let forged = identity(&forger, CLINIC, 2, 20, 2000);
        let (initiated, _) = connect(public, identity(&server, CLINIC, 1, 10, 2000), forged);
        assert!(matches!(initiated, Err(ChannelError::Refused("invalid peer certificate"))));
    }

    /// A copied certificate is useless without its private key: the keys differ and
    /// the first frame does not open.
    #[test]
    fn a_copied_certificate_does_not_connect() {
        let (server, public) = server_key();
        let victim = identity(&server, CLINIC, 2, 20, 2000);
        let mut impostor = identity(&server, CLINIC, 3, 30, 2000);
        impostor.signed = victim.signed.clone();
        impostor.certificate = victim.certificate.clone();
        let (initiated, accepted) = connect(public, identity(&server, CLINIC, 1, 10, 2000), impostor);
        assert!(initiated.is_err());
        assert!(accepted.is_err());
    }
}

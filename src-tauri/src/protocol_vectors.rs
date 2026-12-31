//! Fixed vectors of the LAN and phone protocols, made with commit 2c1b350, before the shared code
//! moved to `crates/phone-protocol` (SEC-022, S-2). Both ends of a link use the same code, so a
//! round-trip test would not notice a changed key, constant or context; these tests do. The other
//! side of each handshake is written out here with the bare primitives and calls none of the code
//! it checks. Keys and people are invented. The phone's vectors are of bridge version 2: the version is
//! part of its keys.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead as _, Payload};
use chacha20poly1305::{KeyInit as _, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use phone_protocol::media::{self, Kind};
use prost::Message as _;
use sha2::{Digest as _, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::lan_channel::tests::{server_key, signed_certificate};
use crate::lan_channel::{self, Expectations, Frame};
use crate::peer_identity::{expires_at, open_certificate, PeerIdentity};
use crate::phone_channel::phone::{connect, Answer};
use crate::phone_channel::{self, FromPhone, Incoming, Request, ToPhone, BRIDGE_VERSION, HANDSHAKE_TIMEOUT};
use crate::phone_guard::key_fingerprint;
use crate::proto::{PeerCertificate, SealedBox, SignedPeerCertificate};
use crate::secure::{self, ChannelCipher, KeyPair};

const NOW: i64 = 1000;
const EXPIRES: i64 = 2000;

// The bare primitives.

fn public(secret: [u8; 32]) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from(secret)).to_bytes()
}

fn dh(secret: [u8; 32], public: &[u8]) -> Vec<u8> {
    let public: [u8; 32] = public.try_into().unwrap();
    StaticSecret::from(secret).diffie_hellman(&PublicKey::from(public)).to_bytes().to_vec()
}

fn sha(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

fn keys(shared: &[u8], salt: &[u8], info: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut okm = [0u8; 64];
    Hkdf::<Sha256>::new(Some(salt), shared).expand(info, &mut okm).unwrap();
    (okm[..32].to_vec(), okm[32..].to_vec())
}

fn counter_nonce(counter: u8) -> XNonce {
    let mut nonce = [0u8; 24];
    nonce[0] = counter;
    XNonce::from(nonce)
}

fn seal(key: &[u8], counter: u8, plain: &[u8]) -> Vec<u8> {
    XChaCha20Poly1305::new_from_slice(key).unwrap().encrypt(&counter_nonce(counter), plain).unwrap()
}

fn open(key: &[u8], counter: u8, sealed: &[u8]) -> Vec<u8> {
    XChaCha20Poly1305::new_from_slice(key).unwrap().decrypt(&counter_nonce(counter), sealed).expect("does not open")
}

fn write(stream: &mut TcpStream, payload: &[u8]) {
    stream.write_all(&[(payload.len() as u32).to_be_bytes().as_slice(), payload].concat()).unwrap();
}

fn read(stream: &mut TcpStream) -> Vec<u8> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).unwrap();
    let mut payload = vec![0u8; u32::from_be_bytes(len) as usize];
    stream.read_exact(&mut payload).unwrap();
    payload
}

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap()
}

/// A connected loopback pair.
fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    (near, listener.accept().unwrap().0)
}

/// The certificate of user `user` on installation `installation`, whose private key is `secret`.
fn certificate(secret: [u8; 32], installation: u8, user: u8) -> PeerCertificate {
    PeerCertificate {
        clinic_id: vec![7; 16],
        installation_id: vec![installation; 16],
        user_id: vec![user; 16],
        full_name: format!("User {user}"),
        username: format!("user{user}"),
        public_key: public(secret).to_vec(),
        issued_at: None,
        expires_at: Some(prost_types::Timestamp { seconds: EXPIRES, nanos: 0 }),
    }
}

fn identity(secret: [u8; 32], installation: u8, user: u8) -> PeerIdentity {
    let (server, server_public) = server_key();
    let signed = signed_certificate(&server, &certificate(secret, installation, user));
    PeerIdentity::new(&server_public, &KeyPair::from_secret(secret), signed, &[installation; 16], &[user; 16]).unwrap()
}

#[test]
fn key_agreement() {
    let pair = KeyPair::from_secret([5; 32]);
    assert_eq!(hex::encode(pair.public), "50a61409b1ddd0325e9b16b700e719e9772c07000b1bd7786e907c653d20495d");
    assert_eq!(hex::encode(pair.agree(&public([6; 32])).unwrap().as_ref()), "edfa360a9633ca9b6fe655be8849389323ae3a3444866567f463c8e2c80bbb5a");
    assert!(pair.agree(&[0; 32]).is_err(), "a low-order key is refused");
    assert_eq!(key_fingerprint(&pair.public), "321284bf5f0c1019f64cc3217db73606");
}

#[test]
fn channel_keys() {
    let (first, second) = secure::channel_keys(&[1; 64], &[2; 32], b"dental/phone/v1/channel");
    assert_eq!(hex::encode(first.as_ref()), "ab66bfb36183a3f510b3494c4fb51476fc433c2505f5e76f657e2bda46ff3e0d");
    assert_eq!(hex::encode(second.as_ref()), "c3dfd83c1f2ed411b9d8afcf6a3fcdffbe1f62b2ca8adf39812312af4501621f");
}

#[test]
fn sealed_frames() {
    let frames: [(&[u8], &str); 3] = [
        (b"first", "4f60e5931c068e0114dde867506c875b88324cd01b"),
        (b"", "4b67158f84f3f1d8b1d9be1b9c3246de"),
        ("{\"type\":\"send\",\"text\":\"سلام\"}".as_bytes(), "3a443d95edce6067e1c84b8bda67ca7941e73622db4fcbafadbca5e10d96c5991a3bab7ccf8e6e6a424dbc836f98f25e67"),
    ];
    let (mut sealing, mut opening) = (ChannelCipher::new(&[3; 32]), ChannelCipher::new(&[3; 32]));
    for (plain, sealed) in frames {
        assert_eq!(hex::encode(sealing.seal(plain)), sealed);
        assert_eq!(opening.open(&hex::decode(sealed).unwrap()).unwrap().as_slice(), plain);
    }
    assert!(ChannelCipher::new(&[3; 32]).open(&hex::decode(frames[1].1).unwrap()).is_err(), "out of order");
}

#[test]
fn certificate_check() {
    let signed = SignedPeerCertificate::decode(hex::decode("0a6e0a10070707070707070707070707070707071210010101010101010101010101010101011a100a0a0a0a0a0a0a0a0a0a0a0a0a0a0a\
         0a2207557365722031302a2050a61409b1ddd0325e9b16b700e719e9772c07000b1bd7786e907c653d20495d3a0308d00f420675736572\
         313012409708f9b8353d72fdeba4058855a9125c85907e4aa417b9326b2894cb5fcc513032c3178133438090361edf44123b66666ae6d1\
         f8f1f8cb6941605251d7cb1605").unwrap().as_slice()).unwrap();
    let (server, server_public) = server_key();
    assert_eq!(signed, signed_certificate(&server, &certificate([5; 32], 1, 10)));
    let opened = open_certificate(&server_public, &signed).unwrap();
    assert_eq!(opened, certificate([5; 32], 1, 10));
    assert_eq!(expires_at(&opened), EXPIRES);

    let other_server = ed25519_dalek::SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes();
    assert!(open_certificate(&other_server, &signed).is_err(), "another server key");
    for index in 0..signed.certificate.len() {
        let mut changed = signed.clone();
        changed.certificate[index] ^= 1;
        assert!(open_certificate(&server_public, &changed).is_err(), "byte {index}");
    }
    let mut changed = signed.clone();
    changed.signature[0] ^= 1;
    assert!(open_certificate(&server_public, &changed).is_err(), "signature");
}

/// A box the old code sealed still opens, and the bare primitives open one sealed now: the vault's
/// boxes on disk stay readable.
#[test]
fn sealed_box() {
    let recipient = KeyPair::from_secret([5; 32]);
    let old = SealedBox::decode(hex::decode("0a2010e761efae04ab3c5e2db83afa4484fbe598d8a5d7e5b0acc2b630a1af23ed5512186ab1a626974e56c03a6f7571b03dd9bdffa195\
         12e2c968cd1a1c5495a219de5eb69c404434f201166e55f050bd8a39678696ced6adc6").unwrap().as_slice()).unwrap();
    assert_eq!(secure::open_sealed(&recipient, &old, b"installation").unwrap().as_slice(), b"database key");
    assert!(secure::open_sealed(&recipient, &old, b"other").is_err());
    let low_order = SealedBox { server_public_key: vec![0; 32], ..old };
    assert_eq!(secure::open_sealed(&recipient, &low_order, b"installation").unwrap_err().0, "invalid sealed box key");

    let new = secure::seal(&recipient.public, b"database key", b"installation");
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&[recipient.public.as_slice(), &new.server_public_key].concat()), &dh([5; 32], &new.server_public_key))
        .expand(b"dental/sealed-box/v1", &mut key)
        .unwrap();
    let nonce = XNonce::try_from(new.nonce.as_slice()).unwrap();
    let payload = Payload { msg: &new.ciphertext, aad: b"installation" };
    assert_eq!(XChaCha20Poly1305::new_from_slice(&key).unwrap().decrypt(&nonce, payload).unwrap(), b"database key");
}

const LAN: &[u8] = b"DLAN\x01";

/// (to the responder, to the initiator) of a LAN channel. `shared`: ee, se and es.
fn lan_channel_keys(shared: [&[u8]; 3], e_i: &[u8], e_r: &[u8], signed_r: &[u8], signed_i: &[u8]) -> (Vec<u8>, Vec<u8>) {
    keys(&shared.concat(), &sha(&[LAN, e_i, e_r, signed_r, signed_i].concat()), b"dental/lan/v1/channel")
}

/// The LAN handshake (lan_channel.rs), with the bare side connecting and accepting.
#[test]
fn lan_handshake() {
    let (ephemeral, my_static) = ([21u8; 32], [22u8; 32]);
    let (server, server_public) = server_key();
    let mine = signed_certificate(&server, &certificate(my_static, 2, 20)).encode_to_vec();
    for bare_side_connects in [true, false] {
        let (mut stream, theirs) = pair();
        let code = thread::spawn(move || {
            let me = identity([5; 32], 1, 10);
            let expect = Expectations { signing_public_key: &server_public, clinic_id: &[7; 16], installation_id: &[1; 16], now: NOW };
            let (mut channel, first) =
                lan_channel::open(theirs, !bare_side_connects, &me, &expect, &Frame::Status { locked: true, share: None, chat: false }).unwrap();
            assert_eq!(first, Frame::Status { locked: false, share: None, chat: false });
            assert_eq!(channel.peer.username, "user20");
            assert_eq!(channel.receiver.receive(HANDSHAKE_TIMEOUT).unwrap(), Frame::Ping);
        });
        let (send, receive) = if bare_side_connects {
            write(&mut stream, &[LAN, &public(ephemeral)].concat());
            let reply = read(&mut stream);
            assert_eq!(&reply[..5], LAN);
            let e_r = &reply[5..37];
            let ee = dh(ephemeral, e_r);
            let (to_responder, to_initiator) = keys(&ee, &[&public(ephemeral), e_r].concat(), b"dental/lan/v1/handshake");
            let signed = open(&to_initiator, 0, &reply[37..]);
            write(&mut stream, &seal(&to_responder, 0, &mine));
            let (se, es) = (dh(my_static, e_r), dh(ephemeral, &public([5; 32])));
            lan_channel_keys([&ee, &se, &es], &public(ephemeral), e_r, &signed, &mine)
        } else {
            let hello = read(&mut stream);
            assert_eq!((&hello[..5], hello.len()), (LAN, 37));
            let e_i = &hello[5..];
            let ee = dh(ephemeral, e_i);
            let (to_responder, to_initiator) = keys(&ee, &[e_i, &public(ephemeral)].concat(), b"dental/lan/v1/handshake");
            write(&mut stream, &[LAN, &public(ephemeral), &seal(&to_initiator, 0, &mine)].concat());
            let signed = open(&to_responder, 0, &read(&mut stream));
            let (se, es) = (dh(ephemeral, &public([5; 32])), dh(my_static, e_i));
            let (to_responder, to_initiator) = lan_channel_keys([&ee, &se, &es], e_i, &public(ephemeral), &mine, &signed);
            (to_initiator, to_responder)
        };
        write(&mut stream, &seal(&send, 0, br#"{"type":"status","locked":false}"#));
        assert_eq!(json(&open(&receive, 0, &read(&mut stream))), serde_json::json!({ "type": "status", "locked": true }));
        write(&mut stream, &seal(&send, 1, br#"{"type":"ping"}"#));
        code.join().unwrap();
    }
}

const PHONE: &[u8] = b"DMOB\x04";
/// 3 bytes of the attachment of request 258. The phone's repository has the same vector (rust/src/session.rs).
const PIECE: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x01\x02RIF";

/// (phone to computer, computer to phone) of the phone's channel.
fn phone_channel_keys(ee: &[u8], es: &[u8], e_p: &[u8], e_c: &[u8], signed: &[u8]) -> (Vec<u8>, Vec<u8>) {
    keys(&[ee, es].concat(), &sha(&[PHONE, e_p, e_c, signed].concat()), b"dental/phone/v1/channel")
}

/// The computer's side of the phone handshake (phone_channel.rs), against a bare phone.
#[test]
fn phone_handshake_of_the_computer() {
    let ephemeral = [31u8; 32];
    let (mut stream, theirs) = pair();
    let code = thread::spawn(move || {
        let me = identity([5; 32], 1, 10);
        let (mut sender, mut receiver) = phone_channel::accept(theirs, Some(&me), Instant::now() + HANDSHAKE_TIMEOUT).unwrap();
        sender.send(&ToPhone::Pong).unwrap();
        assert_eq!(receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT).unwrap(), FromPhone::QrRequest { key: "0a".into(), phone: None });
        assert_eq!(receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT).unwrap(), FromPhone::Ping);
        let mut incoming = || receiver.receive_incoming_by::<Request>(Instant::now() + HANDSHAKE_TIMEOUT).unwrap();
        let Incoming::Frame(attach) = incoming() else { panic!("no frame") };
        assert_eq!(attach, Request { id: 258, frame: FromPhone::Attach { kind: Kind::AudioFile, size: 3 } });
        let Incoming::Piece(piece) = incoming() else { panic!("no piece") };
        assert_eq!((piece.request, piece.bytes()), (258, &b"RIF"[..]));
    });
    write(&mut stream, &[PHONE, &public(ephemeral)].concat());
    let reply = read(&mut stream);
    assert_eq!(reply[..6], *b"DMOB\x04\x00");
    let e_c = &reply[6..38];
    let ee = dh(ephemeral, e_c);
    let (_, to_phone) = keys(&ee, &[&public(ephemeral), e_c].concat(), b"dental/phone/v1/handshake");
    let signed = open(&to_phone, 0, &reply[38..]);
    let (server, _) = server_key();
    assert_eq!(signed, signed_certificate(&server, &certificate([5; 32], 1, 10)).encode_to_vec());

    let (to_computer, to_phone) = phone_channel_keys(&ee, &dh(ephemeral, &public([5; 32])), &public(ephemeral), e_c, &signed);
    assert_eq!(json(&open(&to_phone, 0, &read(&mut stream))), serde_json::json!({ "type": "pong" }));
    write(&mut stream, &seal(&to_computer, 0, br#"{"type":"qrRequest","key":"0a"}"#));
    write(&mut stream, &seal(&to_computer, 1, br#"{"type":"ping"}"#));
    write(&mut stream, &seal(&to_computer, 2, br#"{"id":258,"type":"attach","kind":"audioFile","size":3}"#));
    write(&mut stream, &seal(&to_computer, 3, PIECE));
    code.join().unwrap();
}

/// What the computer tells a phone when nobody is logged in, and a phone of another version.
#[test]
fn phone_refusals() {
    for (hello, answer) in [(b"DMOB\x04", b"DMOB\x04\x01"), (b"DMOB\x03", b"DMOB\x04\x02")] {
        let (mut stream, theirs) = pair();
        let code = thread::spawn(move || phone_channel::accept(theirs, None, Instant::now() + HANDSHAKE_TIMEOUT).is_err());
        write(&mut stream, &[hello.as_slice(), &public([31; 32])].concat());
        assert_eq!(read(&mut stream), answer);
        assert!(code.join().unwrap());
    }
}

/// The phone's side of the same handshake, against a bare computer.
#[test]
fn phone_handshake_of_the_phone() {
    let (ephemeral, computer_static) = ([41u8; 32], [5u8; 32]);
    let (server, server_public) = server_key();
    let signed = signed_certificate(&server, &certificate(computer_static, 1, 10)).encode_to_vec();
    let (mut stream, theirs) = pair();
    let code = thread::spawn(move || {
        let Answer::Open { certificate, mut sender, .. } = connect(theirs, &server_public, NOW, BRIDGE_VERSION, Instant::now() + HANDSHAKE_TIMEOUT).unwrap() else { panic!("not open") };
        assert_eq!(certificate.username, "user10");
        sender.send(&FromPhone::QrRequest { key: "0a".into(), phone: None }).unwrap();
        sender.send_plain(&media::piece_frame(258, b"RIF")).unwrap();
    });
    let hello = read(&mut stream);
    assert_eq!((&hello[..5], hello.len()), (PHONE, 37));
    let e_p = &hello[5..];
    let ee = dh(ephemeral, e_p);
    let (_, to_phone) = keys(&ee, &[e_p, &public(ephemeral)].concat(), b"dental/phone/v1/handshake");
    write(&mut stream, &[PHONE, &[0], &public(ephemeral), &seal(&to_phone, 0, &signed)].concat());
    let (to_computer, to_phone) = phone_channel_keys(&ee, &dh(computer_static, e_p), e_p, &public(ephemeral), &signed);
    let welcome = br#"{"type":"welcome","computer":"DESKTOP-TEST","mobileAllowed":true}"#;
    write(&mut stream, &seal(&to_phone, 0, welcome));
    assert_eq!(json(&open(&to_computer, 0, &read(&mut stream))), serde_json::json!({ "type": "qrRequest", "key": "0a" }));
    assert_eq!(open(&to_computer, 1, &read(&mut stream)), PIECE);
    code.join().unwrap();
}

/// The channel keys of both handshakes for fixed secrets, so the bare side cannot drift either.
#[test]
fn bare_side() {
    let (e_1, e_2) = (public([31; 32]), public([41; 32]));
    let (ee, es, se) = (dh([31; 32], &e_2), dh([31; 32], &public([5; 32])), dh([22; 32], &e_2));
    let (to_computer, to_phone) = phone_channel_keys(&ee, &es, &e_1, &e_2, b"certificate");
    assert_eq!(hex::encode(to_computer), "5ccf9b9b101bad52a7faab238e47d37cd0d02421972a96d59fbf2bb594ae5250");
    assert_eq!(hex::encode(to_phone), "0135913f04a171e31ac9fbdf9a9f79c187a30f0fc43df3c1ee2038d66b472208");
    let (to_responder, to_initiator) = lan_channel_keys([&ee, &se, &es], &e_1, &e_2, b"responder", b"initiator");
    assert_eq!(hex::encode(to_responder), "f3abe60d34b51c93151c42d7b6085dbac86015cf8886f0ffa000b7021ef28348");
    assert_eq!(hex::encode(to_initiator), "338f2c9b9c3318e06be2d21ca4516d3a22ac1c0ee399e06e93bd61603fcf7d99");
}

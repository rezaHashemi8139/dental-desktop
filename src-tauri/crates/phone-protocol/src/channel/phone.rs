//! The phone's side of the handshake, for the phone app and the desktop's tests.

use super::*;
use crate::certificate;
use crate::proto::PeerCertificate;
use crate::to_phone::{ToPhone, Welcome};

/// How the computer answered a phone's hello.
pub enum Answer {
    /// The computer holds the key of `certificate`, which the server signed: its first frame opened.
    Open { certificate: PeerCertificate, sender: Sender, receiver: Receiver, welcome: Welcome },
    NoAccount,
    /// The computer speaks this other version of the bridge.
    OtherVersion(u8),
}

impl Sender {
    /// The raw socket, to send bytes the way a hostile device would.
    #[cfg(feature = "test-tools")]
    pub fn raw(&mut self) -> &mut TcpStream {
        &mut self.stream
    }

    /// Nothing more is sent; what was sent still arrives.
    pub fn shutdown_sending(&self) {
        let _ = self.stream.shutdown(Shutdown::Write);
    }
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Answer::Open { .. } => "Open",
            Answer::NoAccount => "NoAccount",
            Answer::OtherVersion(_) => "OtherVersion",
        })
    }
}

/// Opens a link as a phone of bridge `version`, all of it by `deadline`: the certificate must verify
/// with the server key and be unexpired at `now` (unix seconds), and the computer must prove its key.
pub fn connect(mut stream: TcpStream, server_key: &[u8; 32], now: i64, version: u8, deadline: Instant) -> Result<Answer> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let ephemeral = KeyPair::generate();
    frames::write_frame(&mut stream, &[MAGIC.as_slice(), &[version], &ephemeral.public].concat())?;
    let reply = read_frame_by(&mut stream, MAX_PRE_LOGIN_FRAME, deadline)?;
    if reply.len() < MAGIC.len() + 2 || &reply[..MAGIC.len()] != MAGIC {
        return Err(ChannelError::Refused("not a computer"));
    }
    if reply[MAGIC.len()] != version {
        return Ok(Answer::OtherVersion(reply[MAGIC.len()]));
    }
    match reply[MAGIC.len() + 1] {
        READY => {}
        NO_ACCOUNT => return Ok(Answer::NoAccount),
        _ => return Err(ChannelError::Refused("unknown answer")),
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
    let ToPhone::Welcome(welcome) = receiver.receive_by(deadline)? else {
        return Err(ChannelError::Refused("no welcome"));
    };
    Ok(Answer::Open { certificate, sender, receiver, welcome })
}

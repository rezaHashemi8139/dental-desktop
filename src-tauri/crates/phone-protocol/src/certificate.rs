//! The server's certificate of a colleague's X25519 key (PeerCertificate in crypto.proto), as both
//! apps check it.

use prost::Message as _;

use crate::crypto::{self, CryptoError};
use crate::proto::{PeerCertificate, SignedPeerCertificate};

const INVALID: CryptoError = CryptoError("invalid peer certificate");

/// A certificate the server signed, decoded; its key is 32 bytes.
pub fn open_certificate(signing_public_key: &[u8; 32], signed: &SignedPeerCertificate) -> crypto::Result<PeerCertificate> {
    crypto::verify_peer_certificate(signing_public_key, signed).map_err(|_| INVALID)?;
    let certificate = PeerCertificate::decode(signed.certificate.as_slice()).map_err(|_| INVALID)?;
    if certificate.public_key.len() != 32 {
        return Err(INVALID);
    }
    Ok(certificate)
}

/// Unix seconds; 0 when missing.
pub fn expires_at(certificate: &PeerCertificate) -> i64 {
    certificate.expires_at.as_ref().map(|t| t.seconds).unwrap_or(0)
}

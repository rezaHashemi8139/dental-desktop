//! The demo account's certificate. A computer in demo mode never talks to the server, so it signs its own, with a key
//! that is public on purpose: it proves nothing but "this is a demo". The phone app takes such a certificate for the
//! account `USERNAME` only, and sends it no password but `PASSWORD`. Other computers never take it.

use ed25519_dalek::{Signer, SigningKey};
use prost::Message as _;

use crate::crypto::PEER_CERTIFICATE_SIGNATURE_CONTEXT;
use crate::proto::{PeerCertificate, SignedPeerCertificate};

pub const USERNAME: &str = "demo";
pub const PASSWORD: &str = "demo";
const SIGNING_KEY: &[u8; 32] = b"dental/demo-mode/signing-key/v1!";

/// The phone app has the same (`lib/bridge/link/server_key.dart`).
pub fn signing_public_key() -> [u8; 32] {
    SigningKey::from_bytes(SIGNING_KEY).verifying_key().to_bytes()
}

pub fn sign_certificate(certificate: &PeerCertificate) -> SignedPeerCertificate {
    let certificate = certificate.encode_to_vec();
    let message = [PEER_CERTIFICATE_SIGNATURE_CONTEXT, certificate.as_slice()].concat();
    let signature = SigningKey::from_bytes(SIGNING_KEY).sign(&message).to_bytes().to_vec();
    SignedPeerCertificate { certificate, signature }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::certificate::open_certificate;

    /// The phone app has this key built in and opens this certificate in its own tests: a change here is one there.
    #[test]
    fn the_phone_app_knows_the_key() {
        let certificate = PeerCertificate { username: USERNAME.into(), public_key: vec![5; 32], ..Default::default() };
        let signed = sign_certificate(&certificate);
        assert_eq!(open_certificate(&signing_public_key(), &signed).unwrap(), certificate);
        assert_eq!(hex::encode(signing_public_key()), "1030e549e873850ef3a4fc9172d06565a38648a4d6fed510e2cdb3b6c416dfa8");
        assert_eq!(hex::encode(signed.encode_to_vec()), "0a282a200505050505050505050505050505050505050505050505050505050505050505420464656d6f124019fa512ce0a44c43793477b5d3b3057ff23143bfbdc610738f98b607fde1b34dcc4f989702706cacfeec61da53c6e0fad1ea202e3b8817c2aa4908d9ed220603");
    }
}

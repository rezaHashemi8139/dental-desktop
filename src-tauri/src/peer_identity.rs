//! Who the logged-in user is to the clinic's other installations on the local network
//! (lan.rs): their X25519 key pair on this installation, the one the vault keeps
//! (vault.rs), and the server's certificate of it (PeerCertificate in crypto.proto),
//! issued with every offline grant and expiring with it.

use phone_protocol::channel::ComputerIdentity;

/// Shared with the phone app.
pub use phone_protocol::certificate::{expires_at, open_certificate};

use crate::proto::{PeerCertificate, SignedPeerCertificate};
use crate::secure::{self, CryptoError, KeyPair, ProtectedSecret};

const INVALID: CryptoError = CryptoError("invalid peer certificate");

/// The user's identity on the local network, kept by their session.
#[derive(Clone)]
pub struct PeerIdentity {
    /// The private key, encrypted in memory.
    secret: ProtectedSecret,
    pub signed: SignedPeerCertificate,
    pub certificate: PeerCertificate,
}

impl PeerIdentity {
    /// `signed`, if the server signed it for `pair` and this user on this installation.
    pub fn new(
        signing_public_key: &[u8; 32],
        pair: &KeyPair,
        signed: SignedPeerCertificate,
        installation_id: &[u8; 16],
        user_id: &[u8],
    ) -> secure::Result<Self> {
        let certificate = open_certificate(signing_public_key, &signed)?;
        if certificate.public_key != pair.public || certificate.installation_id != installation_id || certificate.user_id != user_id {
            return Err(INVALID);
        }
        Ok(Self { secret: ProtectedSecret::from_bytes(pair.secret_bytes().as_ref())?, signed, certificate })
    }

    pub fn key_pair(&self) -> secure::Result<KeyPair> {
        let secret: [u8; 32] = self.secret.reveal_bytes()?.as_slice().try_into().map_err(|_| INVALID)?;
        Ok(KeyPair::from_secret(secret))
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.certificate.public_key.as_slice().try_into().expect("checked by open_certificate")
    }

    /// Takes a renewed certificate of the same key, user and installation.
    pub fn renew(&mut self, signing_public_key: &[u8; 32], signed: SignedPeerCertificate) -> secure::Result<()> {
        let certificate = open_certificate(signing_public_key, &signed)?;
        if certificate.public_key != self.certificate.public_key
            || certificate.installation_id != self.certificate.installation_id
            || certificate.user_id != self.certificate.user_id
        {
            return Err(INVALID);
        }
        self.signed = signed;
        self.certificate = certificate;
        Ok(())
    }
}

/// Lets this computer prove the user's identity to a phone (phone_channel.rs).
impl ComputerIdentity for PeerIdentity {
    fn signed(&self) -> &SignedPeerCertificate {
        &self.signed
    }

    fn key_pair(&self) -> secure::Result<KeyPair> {
        self.key_pair()
    }
}

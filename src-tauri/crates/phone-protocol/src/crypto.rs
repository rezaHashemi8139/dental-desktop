//! Keys, server signatures and channel encryption, shared by the desktop app (secure.rs) and the
//! phone app. Must match the server (`dental-server/internal/secure`) and the scheme documented in
//! `proto/dental/v1/crypto.proto`.

use chacha20poly1305::aead::Aead;
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, VerifyingKey};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, SharedSecret, StaticSecret};
use zeroize::Zeroizing;

use crate::proto::SignedPeerCertificate;

pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
/// Prefix of what the server signs for a peer certificate (`verify_peer_certificate`).
pub(crate) const PEER_CERTIFICATE_SIGNATURE_CONTEXT: &[u8] = b"dental/peer-certificate/v1";

#[derive(Debug)]
pub struct CryptoError(pub &'static str);

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for CryptoError {}

pub type Result<T> = std::result::Result<T, CryptoError>;

pub fn random_bytes<const N: usize>() -> Zeroizing<[u8; N]> {
    let mut bytes = Zeroizing::new([0u8; N]);
    getrandom::fill(bytes.as_mut()).expect("system random number generator failed");
    bytes
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

// ---------------------------------------------------------------------------
// X25519 key pairs.

/// A one-time or per-user X25519 key pair. The secret is wiped on drop.
pub struct KeyPair {
    secret: StaticSecret,
    pub public: [u8; 32],
}

impl KeyPair {
    pub fn generate() -> Self {
        Self::from_secret(*random_bytes::<32>())
    }

    pub fn from_secret(secret: [u8; 32]) -> Self {
        let secret = StaticSecret::from(secret);
        let public = PublicKey::from(&secret).to_bytes();
        Self { secret, public }
    }

    pub fn secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.secret.to_bytes())
    }

    /// X25519 with `public`; refuses a key that would make the result predictable (low order).
    pub fn agree(&self, public: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
        let shared = self.secret.diffie_hellman(&PublicKey::from(*public));
        if !shared.was_contributory() {
            return Err(CryptoError("invalid public key"));
        }
        Ok(Zeroizing::new(shared.to_bytes()))
    }

    /// X25519 with `public`, unchecked: only for the desktop's sealed boxes, which check
    /// `was_contributory` themselves when they open one. Everything else uses [`agree`](Self::agree).
    pub fn diffie_hellman(&self, public: &[u8; 32]) -> SharedSecret {
        self.secret.diffie_hellman(&PublicKey::from(*public))
    }
}

fn cipher(key: &[u8]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new_from_slice(key).expect("key is 32 bytes")
}

// ---------------------------------------------------------------------------
// Server signatures: offline grants, sealed boxes and peer certificates.

pub fn verify_signature(public_key: &[u8; 32], message: &[u8], signature: &[u8]) -> Result<()> {
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| CryptoError("invalid signing key"))?;
    let signature = Signature::from_slice(signature).map_err(|_| CryptoError("invalid signature"))?;
    key.verify_strict(message, &signature).map_err(|_| CryptoError("invalid signature"))
}

/// Checks the server's signature of a peer certificate (crypto.proto): context || certificate.
pub fn verify_peer_certificate(signing_public_key: &[u8; 32], signed: &SignedPeerCertificate) -> Result<()> {
    let message = [PEER_CERTIFICATE_SIGNATURE_CONTEXT, signed.certificate.as_slice()].concat();
    verify_signature(signing_public_key, &message, &signed.signature)
}

// ---------------------------------------------------------------------------
// LAN channels (lan_channel.rs): one key per direction, a counter as the nonce.

/// The keys of the two directions of a channel.
pub type ChannelKeys = (Zeroizing<[u8; KEY_LEN]>, Zeroizing<[u8; KEY_LEN]>);

/// Keys of the two directions of a channel, from the handshake's shared secrets.
pub fn channel_keys(shared: &[u8], salt: &[u8], info: &[u8]) -> ChannelKeys {
    let mut okm = Zeroizing::new([0u8; 2 * KEY_LEN]);
    Hkdf::<Sha256>::new(Some(salt), shared).expand(info, okm.as_mut()).expect("64 bytes is a valid HKDF output length");
    let mut first = Zeroizing::new([0u8; KEY_LEN]);
    let mut second = Zeroizing::new([0u8; KEY_LEN]);
    first.copy_from_slice(&okm[..KEY_LEN]);
    second.copy_from_slice(&okm[KEY_LEN..]);
    (first, second)
}

/// Encrypts or decrypts one direction of a channel. Frames must be opened in the
/// order they were sealed: each uses the next counter, so a frame replayed,
/// dropped or reordered fails to open.
pub struct ChannelCipher {
    cipher: XChaCha20Poly1305,
    counter: u64,
}

impl ChannelCipher {
    pub fn new(key: &[u8; KEY_LEN]) -> Self {
        Self { cipher: cipher(key), counter: 0 }
    }

    fn next_nonce(&mut self) -> XNonce {
        let mut bytes = [0u8; NONCE_LEN];
        bytes[..8].copy_from_slice(&self.counter.to_le_bytes());
        self.counter += 1;
        XNonce::from(bytes)
    }

    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        let nonce = self.next_nonce();
        self.cipher.encrypt(&nonce, plain).expect("XChaCha20-Poly1305 encryption cannot fail")
    }

    pub fn open(&mut self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let nonce = self.next_nonce();
        self.cipher.decrypt(&nonce, sealed).map(Zeroizing::new).map_err(|_| CryptoError("channel frame cannot be opened"))
    }
}

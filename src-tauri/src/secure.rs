//! Client-side cryptography. Must match the server (`dental-server/internal/secure`)
//! and the scheme documented in `proto/dental/v1/crypto.proto`.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use ed25519_dalek::{Signature, VerifyingKey};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::proto::{SealedBox, SignedPeerCertificate};

pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const SEALED_BOX_INFO: &[u8] = b"dental/sealed-box/v1";
/// Prefix of what the server signs for a box it sealed (`verify_sealed_box`).
const SEALED_BOX_SIGNATURE_CONTEXT: &[u8] = b"dental/sealed-box-signature/v1";
/// Prefix of what the server signs for a peer certificate (`verify_peer_certificate`).
const PEER_CERTIFICATE_SIGNATURE_CONTEXT: &[u8] = b"dental/peer-certificate/v1";
const SIGNATURE_LEN: usize = 64;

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
// X25519 key pairs and sealed boxes.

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
}

fn sealed_box_key(shared: &[u8], client_public: &[u8], server_public: &[u8]) -> Zeroizing<[u8; KEY_LEN]> {
    let salt = [client_public, server_public].concat();
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Hkdf::<Sha256>::new(Some(&salt), shared)
        .expand(SEALED_BOX_INFO, key.as_mut())
        .expect("32 bytes is a valid HKDF output length");
    key
}

fn cipher(key: &[u8]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new_from_slice(key).expect("key is 32 bytes")
}

fn nonce(bytes: &[u8]) -> Result<XNonce> {
    XNonce::try_from(bytes).map_err(|_| CryptoError("invalid nonce"))
}

/// Checks the server's signature of a box it sealed to the app's one-time key
/// `client_public`, with `aad` (the installation id). Call BEFORE [`open_sealed`]:
/// without it, someone able to read and change the traffic (broken TLS) could put
/// their own key in the login request, open the box and seal it again to the app.
/// Signed (Ed25519, with the server key that signs offline grants):
/// context || aad || client_public || server_public_key || nonce || ciphertext.
/// A missing or malformed signature fails, as does a box of the wrong shape.
pub fn verify_sealed_box(signing_public_key: &[u8; 32], sealed: &SealedBox, client_public: &[u8; 32], aad: &[u8; 16]) -> Result<()> {
    // Every part but the ciphertext has a fixed length, so the signed bytes are unambiguous.
    if sealed.server_public_key.len() != 32 || sealed.nonce.len() != NONCE_LEN {
        return Err(CryptoError("invalid sealed box"));
    }
    if sealed.signature.len() != SIGNATURE_LEN {
        return Err(CryptoError("sealed box not signed"));
    }
    let message = [SEALED_BOX_SIGNATURE_CONTEXT, aad, client_public, &sealed.server_public_key, &sealed.nonce, &sealed.ciphertext]
        .concat();
    verify_signature(signing_public_key, &message, &sealed.signature)
}

/// Opens a box sealed to `recipient` (by the server, or locally by [`seal`]).
/// A box from the server must pass [`verify_sealed_box`] first.
pub fn open_sealed(recipient: &KeyPair, sealed: &SealedBox, aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let sender_public: [u8; 32] = sealed
        .server_public_key
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError("invalid sealed box key"))?;
    let shared = recipient.secret.diffie_hellman(&PublicKey::from(sender_public));
    if !shared.was_contributory() {
        return Err(CryptoError("invalid sealed box key"));
    }
    let key = sealed_box_key(shared.as_bytes(), &recipient.public, &sender_public);
    cipher(key.as_ref())
        .decrypt(&nonce(&sealed.nonce)?, Payload { msg: &sealed.ciphertext, aad })
        .map(Zeroizing::new)
        .map_err(|_| CryptoError("sealed box cannot be opened"))
}

/// Seals `plain` to `recipient_public`, the same way the server does, but unsigned:
/// only for boxes the app keeps itself (the offline vault), never checked with
/// [`verify_sealed_box`].
pub fn seal(recipient_public: &[u8; 32], plain: &[u8], aad: &[u8]) -> SealedBox {
    let sender = KeyPair::generate();
    let shared = sender.secret.diffie_hellman(&PublicKey::from(*recipient_public));
    let key = sealed_box_key(shared.as_bytes(), recipient_public, &sender.public);
    let nonce_bytes = random_bytes::<NONCE_LEN>();
    let ciphertext = cipher(key.as_ref())
        .encrypt(&nonce(nonce_bytes.as_ref()).expect("24 bytes"), Payload { msg: plain, aad })
        .expect("encryption cannot fail for small messages");
    SealedBox {
        server_public_key: sender.public.to_vec(),
        nonce: nonce_bytes.to_vec(),
        ciphertext,
        signature: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Password-based encryption: Argon2id + XChaCha20-Poly1305.

/// Argon2id settings for a key derived from a user's password. They are stored
/// next to what they encrypt (see vault.rs), so they can be raised later without
/// locking anyone out. Changing them cannot weaken existing data: other settings
/// give a different key, and decryption simply fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub time: u32,
    pub threads: u32,
}

/// Used for everything encrypted from now on. Logging in happens rarely on a
/// desktop, so this is far above the OWASP minimum (19 MiB, 2 passes): each password
/// guess against a stolen vault costs about 10x more time and over 6x more memory.
/// Entries made with older settings move to these at their next login
/// (`vault::Vault::upgrade_password_settings`). Measured: ~200 ms per login on a recent
/// PC; expect up to a second on an old one.
pub const KDF_PARAMS: KdfParams = KdfParams { memory_kib: 128 * 1024, time: 3, threads: 1 };

/// What vault entries written before the settings were stored used.
pub const LEGACY_KDF_PARAMS: KdfParams = KdfParams { memory_kib: 19 * 1024, time: 2, threads: 1 };

/// Settings read from a file are refused above this, so an edited file cannot make the app hang.
const MAX_KDF_MEMORY_KIB: u32 = 1024 * 1024;
const MAX_KDF_TIME: u32 = 20;
const MAX_KDF_THREADS: u32 = 16;

pub const SALT_LEN: usize = 16;

/// The Argon2id key for `password`. Refuses settings above the MAX_KDF_* limits.
pub fn password_key(password: &str, salt: &[u8], kdf: &KdfParams) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    if kdf.memory_kib > MAX_KDF_MEMORY_KIB || kdf.time > MAX_KDF_TIME || kdf.threads > MAX_KDF_THREADS {
        return Err(CryptoError("password settings out of range"));
    }
    let params = Params::new(kdf.memory_kib, kdf.time, kdf.threads, Some(KEY_LEN))
        .map_err(|_| CryptoError("invalid password settings"))?;
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|_| CryptoError("invalid password settings"))?;
    Ok(key)
}

/// Encrypts `plain` with a key derived from `password` using [`KDF_PARAMS`].
/// Output: salt || nonce || ciphertext. Store `KDF_PARAMS` alongside it.
pub fn encrypt_with_password(password: &str, plain: &[u8], aad: &[u8]) -> Vec<u8> {
    encrypt_with_password_using(password, &KDF_PARAMS, plain, aad)
}

/// Like [`encrypt_with_password`] with other settings. Only tests need this
/// (to make data in the old format).
pub(crate) fn encrypt_with_password_using(password: &str, kdf: &KdfParams, plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let salt = random_bytes::<SALT_LEN>();
    let nonce_bytes = random_bytes::<NONCE_LEN>();
    let key = password_key(password, salt.as_ref(), kdf).expect("valid password settings");
    let ciphertext = cipher(key.as_ref())
        .encrypt(&nonce(nonce_bytes.as_ref()).expect("24 bytes"), Payload { msg: plain, aad })
        .expect("encryption cannot fail for small messages");
    [salt.as_ref(), nonce_bytes.as_ref(), &ciphertext].concat()
}

/// Reverses [`encrypt_with_password`], given the settings it was encrypted with.
/// A wrong password fails here.
pub fn decrypt_with_password(password: &str, kdf: &KdfParams, data: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if data.len() < SALT_LEN + NONCE_LEN {
        return Err(CryptoError("encrypted data too short"));
    }
    let (salt, rest) = data.split_at(SALT_LEN);
    let (nonce_bytes, ciphertext) = rest.split_at(NONCE_LEN);
    let key = password_key(password, salt, kdf)?;
    cipher(key.as_ref())
        .decrypt(&nonce(nonce_bytes)?, Payload { msg: ciphertext, aad })
        .map(Zeroizing::new)
        .map_err(|_| CryptoError("wrong password"))
}

// ---------------------------------------------------------------------------
// Server signatures: offline grants and sealed boxes.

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

// ---------------------------------------------------------------------------
// DPAPI: ties data to the current Windows user account.

#[cfg(windows)]
mod dpapi {
    use std::ptr;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    use zeroize::Zeroizing;

    use super::{CryptoError, Result};

    /// Extra entropy so other programs of the same user cannot unprotect our data
    /// by calling DPAPI without knowing it.
    const ENTROPY: &[u8] = b"dental-smart-management-base/dpapi/v1";

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 }
    }

    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
        let data = Zeroizing::new(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec());
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        LocalFree(out.pbData as _);
        data
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
        let input = blob(data);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
        let ok = unsafe {
            CryptProtectData(&input, ptr::null(), &entropy, ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(CryptoError("DPAPI protect failed"));
        }
        Ok(unsafe { take(out) }.to_vec())
    }

    pub fn unprotect(data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let input = blob(data);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: ptr::null_mut() };
        let ok = unsafe {
            CryptUnprotectData(&input, ptr::null_mut(), &entropy, ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 {
            return Err(CryptoError("DPAPI unprotect failed"));
        }
        Ok(unsafe { take(out) })
    }
}

#[cfg(not(windows))]
mod dpapi {
    use zeroize::Zeroizing;

    use super::{CryptoError, Result};

    pub fn protect(_data: &[u8]) -> Result<Vec<u8>> {
        Err(CryptoError("DPAPI is only available on Windows"))
    }

    pub fn unprotect(_data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        Err(CryptoError("DPAPI is only available on Windows"))
    }
}

pub use dpapi::{protect, unprotect};

// ---------------------------------------------------------------------------
// Secrets kept in memory only.

/// A secret (the user's password, their LAN key) that is never written anywhere, kept
/// encrypted in memory with a key Windows makes for this process and this boot
/// (CryptProtectMemory): a memory or crash dump, the page file or the hibernation file
/// shows no plain text, and once the app closes or the computer stops (even by a power
/// cut) it can never be decrypted again. Wiped on drop (logout, app exit).
#[derive(Clone)]
pub struct ProtectedSecret(Zeroizing<Vec<u8>>);

/// The secret's length in front of it, inside the encrypted blocks.
const SECRET_LEN_PREFIX: usize = 4;

impl ProtectedSecret {
    pub fn new(secret: &str) -> Result<Self> {
        Self::from_bytes(secret.as_bytes())
    }

    pub fn from_bytes(secret: &[u8]) -> Result<Self> {
        let len = SECRET_LEN_PREFIX + secret.len();
        let mut data = Zeroizing::new(vec![0u8; len.div_ceil(memory::BLOCK_SIZE) * memory::BLOCK_SIZE]);
        data[..SECRET_LEN_PREFIX].copy_from_slice(&(secret.len() as u32).to_le_bytes());
        data[SECRET_LEN_PREFIX..len].copy_from_slice(secret);
        memory::protect(&mut data)?;
        Ok(Self(data))
    }

    /// The secret in plain text, for as long as the returned copy lives.
    pub fn reveal(&self) -> Result<Zeroizing<String>> {
        let bytes = self.reveal_bytes()?;
        let secret = std::str::from_utf8(&bytes).map_err(|_| CryptoError("protected secret damaged"))?;
        Ok(Zeroizing::new(secret.to_owned()))
    }

    pub fn reveal_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let mut data = self.0.clone();
        memory::unprotect(&mut data)?;
        let len = u32::from_le_bytes(data[..SECRET_LEN_PREFIX].try_into().expect("prefix length")) as usize;
        let secret = data.get(SECRET_LEN_PREFIX..SECRET_LEN_PREFIX + len).ok_or(CryptoError("protected secret damaged"))?;
        Ok(Zeroizing::new(secret.to_vec()))
    }
}

#[cfg(windows)]
mod memory {
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectMemory, CryptUnprotectMemory, CRYPTPROTECTMEMORY_BLOCK_SIZE, CRYPTPROTECTMEMORY_SAME_PROCESS,
    };

    use super::{CryptoError, Result};

    pub const BLOCK_SIZE: usize = CRYPTPROTECTMEMORY_BLOCK_SIZE as usize;

    /// Encrypts `data` (a multiple of BLOCK_SIZE) in place, for this process only.
    pub fn protect(data: &mut [u8]) -> Result<()> {
        let ok = unsafe { CryptProtectMemory(data.as_mut_ptr().cast(), data.len() as u32, CRYPTPROTECTMEMORY_SAME_PROCESS) };
        if ok == 0 {
            return Err(CryptoError("memory protection failed"));
        }
        Ok(())
    }

    pub fn unprotect(data: &mut [u8]) -> Result<()> {
        let ok = unsafe { CryptUnprotectMemory(data.as_mut_ptr().cast(), data.len() as u32, CRYPTPROTECTMEMORY_SAME_PROCESS) };
        if ok == 0 {
            return Err(CryptoError("memory unprotection failed"));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod memory {
    use super::{CryptoError, Result};

    pub const BLOCK_SIZE: usize = 16;

    pub fn protect(_data: &mut [u8]) -> Result<()> {
        Err(CryptoError("memory protection is only available on Windows"))
    }

    pub fn unprotect(_data: &mut [u8]) -> Result<()> {
        Err(CryptoError("memory protection is only available on Windows"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Same vector as the server's TestSealedBoxKeyVector: both sides derive the same key.
    #[test]
    fn sealed_box_key_matches_server() {
        let key = sealed_box_key(&[1; 32], &[2; 32], &[3; 32]);
        assert_eq!(hex::encode(key.as_ref()), "77defcb63219db93339edc125d4289adb3e97e0eceb698e237e137f222e0a387");
    }

    #[test]
    fn seal_and_open() {
        let recipient = KeyPair::generate();
        let sealed = seal(&recipient.public, b"database key", b"installation");
        assert_eq!(open_sealed(&recipient, &sealed, b"installation").unwrap().as_slice(), b"database key");
        assert!(open_sealed(&recipient, &sealed, b"other").is_err());
        assert!(open_sealed(&KeyPair::generate(), &sealed, b"installation").is_err());
    }

    #[test]
    fn password_encryption() {
        let data = encrypt_with_password("secret password", b"private key", b"user");
        let decrypt = |password, kdf, aad| decrypt_with_password(password, kdf, &data, aad);
        assert_eq!(decrypt("secret password", &KDF_PARAMS, b"user").unwrap().as_slice(), b"private key");
        assert!(decrypt("wrong password", &KDF_PARAMS, b"user").is_err());
        assert!(decrypt("secret password", &KDF_PARAMS, b"other user").is_err());
        // Other settings give another key: changing them in the file only breaks decryption.
        assert!(decrypt("secret password", &LEGACY_KDF_PARAMS, b"user").is_err());
        let huge = KdfParams { memory_kib: u32::MAX, ..KDF_PARAMS };
        assert!(decrypt("secret password", &huge, b"user").is_err(), "absurd settings are refused, not run");
    }

    /// Data from before the settings were raised still decrypts with the old ones.
    #[test]
    fn legacy_password_encryption() {
        let data = encrypt_with_password_using("old password", &LEGACY_KDF_PARAMS, b"old private key", b"user");
        let plain = decrypt_with_password("old password", &LEGACY_KDF_PARAMS, &data, b"user").unwrap();
        assert_eq!(plain.as_slice(), b"old private key");
        assert!(decrypt_with_password("old password", &KDF_PARAMS, &data, b"user").is_err());
    }

    #[test]
    fn signatures() {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let public = signing.verifying_key().to_bytes();
        let signature = ed25519_dalek::Signer::sign(&signing, b"grant").to_bytes();
        assert!(verify_signature(&public, b"grant", &signature).is_ok());
        assert!(verify_signature(&public, b"changed", &signature).is_err());
    }

    /// Same vector as the server's TestSealedBoxSignatureVector.
    #[test]
    fn sealed_box_signature_matches_server() {
        let signing = ed25519_dalek::SigningKey::from_bytes(&[4; 32]);
        let public = signing.verifying_key().to_bytes();
        let sealed = SealedBox {
            server_public_key: vec![3; 32],
            nonce: vec![5; NONCE_LEN],
            ciphertext: b"ciphertext".to_vec(),
            signature: hex::decode(
                "56b91b7af6f68c1870b484be387855ca01d6fb5dc957b3dd80e1cdd6d7e0390b\
                 a8cb8a3b40110bd4ffda78ebb1992378411a372db43ae5f38fe3c86168fb2f01",
            )
            .unwrap(),
        };
        let (client, aad) = ([2u8; 32], [6u8; 16]);
        verify_sealed_box(&public, &sealed, &client, &aad).unwrap();

        // Anything changed fails: the app's key, the installation, any part of the box.
        assert!(verify_sealed_box(&public, &sealed, &[9; 32], &aad).is_err(), "client key");
        assert!(verify_sealed_box(&public, &sealed, &client, &[9; 16]).is_err(), "aad");
        let changed = |change: fn(&mut SealedBox)| {
            let mut other = sealed.clone();
            change(&mut other);
            verify_sealed_box(&public, &other, &client, &aad).is_err()
        };
        assert!(changed(|s| s.server_public_key = vec![9; 32]), "server key");
        assert!(changed(|s| s.nonce = vec![9; NONCE_LEN]), "nonce");
        assert!(changed(|s| s.ciphertext = b"Ciphertext".to_vec()), "ciphertext");
        assert!(changed(|s| s.signature[0] ^= 1), "signature");
        assert!(changed(|s| s.signature.clear()), "no signature");
        assert!(changed(|s| s.signature.truncate(63)), "short signature");
        assert!(changed(|s| s.nonce.truncate(23)), "short nonce");
        // Another server key.
        let other = ed25519_dalek::SigningKey::from_bytes(&[8; 32]).verifying_key().to_bytes();
        assert!(verify_sealed_box(&other, &sealed, &client, &aad).is_err(), "signing key");
    }

    /// Boxes the app seals itself are unsigned, so never pass as the server's.
    #[test]
    fn local_boxes_are_unsigned() {
        let recipient = KeyPair::generate();
        let sealed = seal(&recipient.public, b"database key", &[6; 16]);
        assert!(sealed.signature.is_empty());
        let public = ed25519_dalek::SigningKey::from_bytes(&[4; 32]).verifying_key().to_bytes();
        assert!(verify_sealed_box(&public, &sealed, &recipient.public, &[6; 16]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_round_trip() {
        let protected = protect(b"installation secret").unwrap();
        assert_ne!(protected.as_slice(), b"installation secret");
        assert_eq!(unprotect(&protected).unwrap().as_slice(), b"installation secret");
    }

    #[cfg(windows)]
    #[test]
    fn protected_secret_round_trip() {
        for secret in ["", "Doctor-passw0rd", "a password of exactly 28 b..", "non-ASCII \u{2713} password"] {
            let protected = ProtectedSecret::new(secret).unwrap();
            assert_eq!(protected.0.len() % memory::BLOCK_SIZE, 0);
            assert!(!protected.0.windows(secret.len().max(1)).any(|w| w == secret.as_bytes()), "stored in plain text");
            assert_eq!(protected.reveal().unwrap().as_str(), secret);
        }
    }
}

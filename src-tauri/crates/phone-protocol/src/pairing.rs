//! How the phone and the computer recognise each other: the username and the QR code.

use crate::crypto;

/// The random part of a QR code: 128 bits from the OS generator.
pub const QR_SECRET_BYTES: usize = 16;
/// What the scanned text starts with: the phone reads the version, the secret and the fingerprint.
pub const QR_PREFIX: &str = "DQR1";

/// Whether the account typed on the phone is the one this certificate was signed for (RC-1):
/// case-insensitive, as the server's `lower(username)` login index. A certificate without a
/// signed username (old server or desktop) never matches.
pub fn same_username(typed: &str, signed: &str) -> bool {
    !signed.is_empty() && typed.trim().to_lowercase() == signed.to_lowercase()
}

/// The fingerprint of a certificate key the QR code carries, so the phone refuses a code shown by
/// another computer: the first 16 bytes of its SHA-256, in hex.
pub fn key_fingerprint(public_key: &[u8]) -> String {
    hex::encode(&crypto::sha256(public_key)[..16])
}

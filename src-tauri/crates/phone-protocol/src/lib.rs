//! What the desktop app and the phone app share of their connection on the clinic network: keys,
//! certificates, frames and the handshake. The desktop's LAN channels between computers use the same
//! keys and frames. Every change here is reviewed for both apps (SEC-022, S-6).
//!
//! Stays in the desktop: the vault, passwords, Windows' own protection of secrets, and everything
//! about a session. Feature `phone`: the phone's side of the handshake, off in the desktop's builds.

#![forbid(unsafe_code)]

pub mod certificate;
pub mod channel;
pub mod crypto;
pub mod frames;
pub mod media;
pub mod pairing;
pub mod proto;
#[cfg(any(test, feature = "phone"))]
pub mod to_phone;

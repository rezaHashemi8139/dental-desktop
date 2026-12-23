//! Messages generated from the server's `.proto` files (see build.rs).
// Not every message is used by the app yet (e.g. most of MemberService).
#![allow(dead_code)]

/// Shared with the phone app (build.rs leaves them out of the generated code).
pub use phone_protocol::proto::{PeerCertificate, SignedPeerCertificate};

include!(concat!(env!("OUT_DIR"), "/dental.v1.rs"));

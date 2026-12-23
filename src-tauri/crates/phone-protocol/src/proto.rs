//! The two certificate messages of the server's `crypto.proto`, as prost-build writes them. Kept here
//! so that the phone app builds without the server's repository; the desktop's build.rs fails when
//! they no longer match the contract.

/// Proves to other installations of the same clinic on the local network who a
/// logged-in user is (the desktop app's LAN messaging). Issued with every offline
/// grant, for the X25519 key pair the app made for that login; only the holder of
/// its private key can complete the handshake with it, so a copied certificate is
/// useless.
#[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
pub struct PeerCertificate {
    /// 16 raw UUID bytes.
    #[prost(bytes = "vec", tag = "1")]
    pub clinic_id: ::prost::alloc::vec::Vec<u8>,
    /// 16 raw UUID bytes.
    #[prost(bytes = "vec", tag = "2")]
    pub installation_id: ::prost::alloc::vec::Vec<u8>,
    /// 16 raw UUID bytes.
    #[prost(bytes = "vec", tag = "3")]
    pub user_id: ::prost::alloc::vec::Vec<u8>,
    #[prost(string, tag = "4")]
    pub full_name: ::prost::alloc::string::String,
    /// The user's X25519 public key on this installation (32 bytes).
    #[prost(bytes = "vec", tag = "5")]
    pub public_key: ::prost::alloc::vec::Vec<u8>,
    #[prost(message, optional, tag = "6")]
    pub issued_at: ::core::option::Option<::prost_types::Timestamp>,
    /// The same as the offline grant issued with it.
    #[prost(message, optional, tag = "7")]
    pub expires_at: ::core::option::Option<::prost_types::Timestamp>,
    /// The user's login name as stored (logins compare it case-insensitively). Lets the
    /// mobile app send a password only to the installation where that exact account is
    /// open. Certificates signed before this field existed do not carry it.
    #[prost(string, tag = "8")]
    pub username: ::prost::alloc::string::String,
}
#[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
pub struct SignedPeerCertificate {
    /// A serialized PeerCertificate. Kept as bytes so the signature covers exactly what was signed.
    #[prost(bytes = "vec", tag = "1")]
    pub certificate: ::prost::alloc::vec::Vec<u8>,
    /// Ed25519 signature (64 bytes), with the same server key as SignedOfflineGrant, over
    ///    "dental/peer-certificate/v1" || certificate
    /// so it can never pass for the signature of an offline grant or a sealed box.
    #[prost(bytes = "vec", tag = "2")]
    pub signature: ::prost::alloc::vec::Vec<u8>,
}

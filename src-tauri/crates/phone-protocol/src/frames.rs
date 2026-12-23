//! The frames of the LAN and phone channels on the wire, and what can go wrong with a channel.

use std::io::{self, Read, Write};
use std::net::TcpStream;

use crate::crypto;

/// Largest frame accepted, sealed: anything bigger is a broken or hostile peer.
pub const MAX_FRAME: usize = 1 << 20;

/// Why a channel could not be opened or broke.
#[derive(Debug)]
pub enum ChannelError {
    Io(io::Error),
    /// The other side is not a valid installation of this clinic, or broke the protocol.
    Refused(&'static str),
}

impl std::fmt::Display for ChannelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChannelError::Io(e) => write!(f, "{e}"),
            ChannelError::Refused(why) => f.write_str(why),
        }
    }
}

impl From<io::Error> for ChannelError {
    fn from(e: io::Error) -> Self {
        ChannelError::Io(e)
    }
}

impl From<crypto::CryptoError> for ChannelError {
    fn from(e: crypto::CryptoError) -> Self {
        ChannelError::Refused(e.0)
    }
}

pub type Result<T> = std::result::Result<T, ChannelError>;

/// Writes one frame: a 4-byte big-endian length, then the payload (at most `MAX_FRAME`).
pub fn write_frame(stream: &mut TcpStream, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).ok().filter(|&len| len as usize <= MAX_FRAME).ok_or(io::ErrorKind::InvalidInput)?;
    let mut buffer = Vec::with_capacity(4 + payload.len());
    buffer.extend_from_slice(&len.to_be_bytes());
    buffer.extend_from_slice(payload);
    stream.write_all(&buffer)
}

/// Reads one frame of at most `max` bytes; a longer one is refused.
pub fn read_frame(stream: &mut impl Read, max: usize) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(ChannelError::Refused("frame too large"));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok(payload)
}

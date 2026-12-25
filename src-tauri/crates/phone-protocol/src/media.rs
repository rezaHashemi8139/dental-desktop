//! Photos and recordings on their way from the phone to the computer, in pieces between the other
//! frames: a recording of three minutes is larger than one frame (FR-37). A piece goes sealed like any
//! frame but is no JSON, which would need base64:
//!   0x00 || number of its `Attach` request (8 bytes, big-endian) || up to `PIECE_BYTES` bytes
//! A JSON frame never starts with 0x00.

use serde::Deserialize;
#[cfg(any(test, feature = "phone"))]
use serde::Serialize;
use zeroize::Zeroizing;

/// The most bytes of one piece.
pub const PIECE_BYTES: usize = 256 * 1024;
/// Pieces on their way at the same time: the phone sends the next one when the computer said that an earlier one
/// arrived. On a slow network a ping or «توقف» waits behind these only.
pub const PIECES_AHEAD: usize = 2;
/// The most photos of one message; the computer may allow fewer.
pub const MAX_PHOTOS: usize = 4;
const MAX_PHOTO_BYTES: usize = 2 * 1024 * 1024;
/// Three minutes in the phone's form (PCM, 16 bits, one channel, 16 kHz) are 5,760,044 bytes.
const MAX_AUDIO_BYTES: usize = 6 * 1024 * 1024;

const PIECE: u8 = 0;
const HEAD: usize = 1 + size_of::<u64>();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Photo,
    /// The colleague spoke it just now.
    Recording,
    /// A sound file, so perhaps someone else's words.
    AudioFile,
}

impl Kind {
    pub fn max_bytes(self) -> usize {
        match self {
            Self::Photo => MAX_PHOTO_BYTES,
            Self::Recording | Self::AudioFile => MAX_AUDIO_BYTES,
        }
    }
}

/// A piece of the attachment or file that request `request` announced; from the computer, of its offered file with
/// this number (files.rs).
pub struct Piece {
    pub request: u64,
    plain: Zeroizing<Vec<u8>>,
}

impl Piece {
    /// The frame `plain` as a piece, or `plain` again when it is none.
    pub fn open(plain: Zeroizing<Vec<u8>>) -> Result<Self, Zeroizing<Vec<u8>>> {
        let request = plain.first().filter(|first| **first == PIECE).and_then(|_| plain.get(1..HEAD)?.try_into().ok());
        match request.map(u64::from_be_bytes) {
            Some(request) if (HEAD + 1..=HEAD + PIECE_BYTES).contains(&plain.len()) => Ok(Self { request, plain }),
            _ => Err(plain),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.plain[HEAD..]
    }
}

/// The frame of a piece, before it is sealed.
pub fn piece_frame(request: u64, bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    Zeroizing::new([&[PIECE], &request.to_be_bytes()[..], bytes].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_has_the_documented_form() {
        let plain = piece_frame(0x0102, b"\xff\xd8");
        assert_eq!(plain.as_slice(), b"\x00\x00\x00\x00\x00\x00\x00\x01\x02\xff\xd8");
        let opened = Piece::open(plain).ok().unwrap();
        assert_eq!((opened.request, opened.bytes()), (0x0102, &b"\xff\xd8"[..]));
    }

    #[test]
    fn anything_else_is_no_piece() {
        let too_long = vec![7; PIECE_BYTES + 1];
        for plain in [piece_frame(1, b""), piece_frame(1, &too_long), Zeroizing::new(b"{}".to_vec()), Zeroizing::new(vec![0; 5]), Zeroizing::default()] {
            assert!(Piece::open(plain).is_err());
        }
        assert!(Piece::open(piece_frame(u64::MAX, &too_long[1..])).is_ok());
    }

    #[test]
    fn three_minutes_of_sound_fit() {
        assert!(Kind::Recording.max_bytes() >= 44 + 3 * 60 * 16_000 * 2);
    }
}

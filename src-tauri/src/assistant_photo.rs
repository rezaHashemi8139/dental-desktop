//! A photo on its way to the assistant with a message (company: ai-assistant/dev-notes-voice.md).
//!
//! Whoever sends one (the page, the phone) first turns it upright, shrinks it and writes it again as
//! JPEG, which drops where, when and with what it was taken. This module only checks that: what
//! still carries such data is refused, so a forgotten step is an error and never a leak. A photo is
//! kept nowhere: not on disk, not in the history, not in a log.

use zeroize::Zeroizing;

use crate::message::Message;
use crate::proto;

/// The most photos of one message (FR-6); the server may allow fewer (`AssistantAccess::max_photos`).
pub const MAX_PHOTOS: usize = 4;
/// The largest photo, as the server has it.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// The longest side in pixels.
const MAX_SIDE: u16 = 1600;

const FORMAT: &str = "assistant.photo.errors.format";
const TOO_LARGE: &str = "assistant.photo.errors.tooLarge";
pub const TOO_MANY: &str = "assistant.photo.errors.tooMany";

/// A photo the server takes. Its bytes are wiped when it is dropped.
#[derive(Debug)]
pub struct Photo {
    data: Zeroizing<Vec<u8>>,
}

impl Photo {
    /// Tells it by its content, never by a file name or a type someone states.
    pub fn new(data: Vec<u8>) -> Result<Self, Message> {
        let data = Zeroizing::new(data);
        if data.len() > MAX_BYTES {
            return Err(Message::new(TOO_LARGE));
        }
        let (width, height) = plain_jpeg_size(&data).ok_or_else(|| Message::new(FORMAT))?;
        if width.max(height) > MAX_SIDE {
            return Err(Message::new(TOO_LARGE));
        }
        Ok(Self { data })
    }

    pub fn into_attachment(self) -> proto::AssistantAttachment {
        let mut data = self.data;
        proto::AssistantAttachment { mime_type: "image/jpeg".to_owned(), data: std::mem::take(&mut *data) }
    }
}

/// The size of a JPEG that says nothing but the picture itself. None for anything else: another
/// format, a cut file, or one with EXIF, XMP, IPTC, a comment or a segment nobody here knows.
fn plain_jpeg_size(data: &[u8]) -> Option<(u16, u16)> {
    if !data.starts_with(b"\xff\xd8") || !data.ends_with(b"\xff\xd9") {
        return None;
    }
    let mut size = None;
    let mut rest = &data[2..];
    loop {
        let [0xff, marker, high, low, ..] = *rest else { return None };
        let length = usize::from(u16::from_be_bytes([high, low]));
        let content = rest.get(4..2 + length)?;
        match marker {
            // The picture itself starts here.
            0xda => return size.filter(|(width, height)| *width > 0 && *height > 0),
            // The frame: precision, height, width.
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                let [_, h1, h2, w1, w2, ..] = *content else { return None };
                size = Some((u16::from_be_bytes([w1, w2]), u16::from_be_bytes([h1, h2])));
            }
            // Tables, the resolution and the colours.
            0xc4 | 0xcc | 0xdb | 0xdd | 0xe0 => {}
            0xe2 if content.starts_with(b"ICC_PROFILE\0") => {}
            0xee if content.starts_with(b"Adobe") => {}
            _ => return None,
        }
        rest = &rest[2 + length..];
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn segment(marker: u8, content: &[u8]) -> Vec<u8> {
        let length = u16::try_from(content.len() + 2).unwrap().to_be_bytes();
        [&[0xff, marker], &length[..], content].concat()
    }

    /// A JPEG of this size with `extra` before its frame. The picture itself is nonsense.
    fn jpeg_with(width: u16, height: u16, extra: &[u8]) -> Vec<u8> {
        let [h1, h2] = height.to_be_bytes();
        let [w1, w2] = width.to_be_bytes();
        [
            b"\xff\xd8".to_vec(),
            segment(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"),
            extra.to_vec(),
            segment(0xdb, &[0; 65]),
            segment(0xc0, &[8, h1, h2, w1, w2, 1, 1, 0x11, 0]),
            segment(0xc4, &[0; 20]),
            segment(0xda, &[1, 1, 0, 0, 63, 0]),
            b"picture\xff\xd9".to_vec(),
        ]
        .concat()
    }

    pub(crate) fn jpeg() -> Vec<u8> {
        jpeg_with(1600, 1200, b"")
    }

    fn refusal(data: Vec<u8>) -> String {
        Photo::new(data).expect_err("a refusal").key
    }

    #[test]
    fn a_plain_jpeg_goes_as_it_is() {
        for data in [jpeg(), jpeg_with(1, 1600, &segment(0xe2, b"ICC_PROFILE\0\x01\x01")), jpeg_with(9, 9, &segment(0xee, b"Adobe\0d"))] {
            let attachment = Photo::new(data.clone()).unwrap().into_attachment();
            assert_eq!((attachment.mime_type.as_str(), attachment.data), ("image/jpeg", data));
        }
    }

    /// AC-46: nothing that tells where, when or by whom a photo was taken leaves the computer.
    #[test]
    fn hidden_data_is_refused() {
        for (marker, content) in [
            (0xe1, &b"Exif\0\0GPS"[..]),
            (0xe1, b"http://ns.adobe.com/xap/1.0/\0<x/>"),
            (0xed, b"Photoshop 3.0\0"),
            (0xfe, b"a comment"),
            (0xe2, b"MPF\0"),
        ] {
            assert_eq!(refusal(jpeg_with(10, 10, &segment(marker, content))), FORMAT, "{marker:x}");
        }
    }

    #[test]
    fn anything_else_is_refused() {
        let mut cut = jpeg();
        cut.truncate(cut.len() - 1);
        let no_frame = [b"\xff\xd8".to_vec(), segment(0xda, &[0; 6]), b"\xff\xd9".to_vec()].concat();
        let long_segment = b"\xff\xd8\xff\xe0\xff\xff\xff\xd9".to_vec();
        for data in [Vec::new(), b"\x89PNG\r\n\x1a\n".to_vec(), b"%PDF-1.7".to_vec(), b"\xff\xd8\xff\xd9".to_vec(), cut, no_frame, long_segment, jpeg_with(0, 5, b"")] {
            assert_eq!(refusal(data.clone()), FORMAT, "{data:?}");
        }
        assert_eq!(refusal(jpeg_with(1601, 10, b"")), TOO_LARGE);
        assert_eq!(refusal(jpeg_with(10, 1601, b"")), TOO_LARGE);
        let mut big = jpeg();
        big.splice(big.len() - 2..big.len() - 2, vec![0; MAX_BYTES]);
        assert_eq!(refusal(big), TOO_LARGE);
    }
}

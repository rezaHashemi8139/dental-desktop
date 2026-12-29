//! What a connected phone attached and did not use yet (FR-37): its photos and one recording, in memory
//! only, wiped when dropped. One attachment comes at a time, in order. What is refused before its first byte is
//! read costs nothing; its pieces already on their way are ignored.

pub use phone_protocol::media::Kind;
use phone_protocol::media::{Piece, MAX_PHOTOS};
use zeroize::Zeroizing;

use crate::message::Message;
use crate::phone_channel::Status;

/// Only a changed phone app asks for more than its screen offers: it gets no reason.
pub const UNEXPECTED: &str = "mobile.errors.unexpected";
const TOO_MANY_PHOTOS: &str = "mobile.photos.max";

/// The phone broke the rules of the transfer: its link ends.
#[derive(Debug, PartialEq, Eq)]
pub struct Broken;

/// A photo or recording from the phone, checked by its first bytes only.
pub struct Attachment {
    /// The number of the request that announced it.
    pub request: u64,
    pub kind: Kind,
    pub data: Zeroizing<Vec<u8>>,
}

struct Coming {
    attachment: Attachment,
    size: usize,
}

#[derive(Default)]
pub struct Attachments {
    ready: Vec<Attachment>,
    coming: Option<Coming>,
    /// Refused or dropped before it was complete.
    ignored: Option<u64>,
}

/// What a piece led to.
#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// So many bytes are here.
    Part(usize),
    Complete,
    /// Complete, but not what it says.
    WrongContent,
    Ignored,
}

impl Attachments {
    /// Decides about an attachment before any of it is read, and returns why it is refused, if it is; `status`:
    /// what the assistant takes now.
    pub fn announce(&mut self, request: u64, kind: Kind, size: usize, status: &Status) -> Result<Option<Message>, Broken> {
        if self.coming.is_some() {
            return Err(Broken);
        }
        let refusal = self.refusal(kind, size, status);
        if refusal.is_some() {
            self.ignored = Some(request);
            return Ok(refusal);
        }
        // All of it at once: growing would leave copies behind that nobody wipes.
        let data = Zeroizing::new(Vec::with_capacity(size));
        self.coming = Some(Coming { attachment: Attachment { request, kind, data }, size });
        Ok(None)
    }

    fn refusal(&self, kind: Kind, size: usize, status: &Status) -> Option<Message> {
        if size == 0 || size > kind.max_bytes() {
            return Some(Message::new(UNEXPECTED));
        }
        let is_photo = |kind: Kind| kind == Kind::Photo;
        let same = self.ready.iter().filter(|ready| is_photo(ready.kind) == is_photo(kind)).count();
        if is_photo(kind) {
            let allowed = status.photos.min(MAX_PHOTOS);
            return (same >= allowed).then(|| Message::new(TOO_MANY_PHOTOS).with("number", allowed));
        }
        (!status.voice || same > 0).then(|| Message::new(UNEXPECTED))
    }

    pub fn add(&mut self, piece: &Piece) -> Result<Added, Broken> {
        let Some(coming) = self.coming.as_mut().filter(|coming| coming.attachment.request == piece.request) else {
            return if self.ignored == Some(piece.request) { Ok(Added::Ignored) } else { Err(Broken) };
        };
        let data = &mut coming.attachment.data;
        if data.len() + piece.bytes().len() > coming.size {
            return Err(Broken);
        }
        data.extend_from_slice(piece.bytes());
        if data.len() < coming.size {
            return Ok(Added::Part(data.len()));
        }
        let attachment = self.coming.take().expect("just filled").attachment;
        if !begins_as(attachment.kind, &attachment.data) {
            return Ok(Added::WrongContent);
        }
        self.ready.push(attachment);
        Ok(Added::Complete)
    }

    /// Forgets everything; returns the request whose attachment was still coming.
    pub fn clear(&mut self) -> Option<u64> {
        self.ready.clear();
        let coming = self.coming.take()?.attachment.request;
        self.ignored = Some(coming);
        Some(coming)
    }

    /// Those that `requests` announced, in that order, and forgets the rest; None when one is not here.
    pub fn take(&mut self, requests: &[u64]) -> Option<Vec<Attachment>> {
        let mut ready = std::mem::take(&mut self.ready);
        requests.iter().map(|request| Some(ready.swap_remove(ready.iter().position(|ready| ready.request == *request)?))).collect()
    }
}

/// A first look, by content and never by what the phone says. Whoever uses it checks the rest.
fn begins_as(kind: Kind, data: &[u8]) -> bool {
    match kind {
        Kind::Photo => data.starts_with(b"\xff\xd8\xff"),
        Kind::Recording | Kind::AudioFile => data.starts_with(b"RIFF") && data.get(8..16) == Some(b"WAVEfmt "),
    }
}

#[cfg(test)]
mod tests {
    use phone_protocol::media::{piece_frame, PIECE_BYTES};

    use super::*;
    use crate::phone_channel::SpeechModel;

    const ALL: Status = Status { offline: false, can_create_patients: false, photos: 3, voice: true, speech_model: SpeechModel { installed: false, offer: None, downloading: None } };

    fn piece(request: u64, bytes: &[u8]) -> Piece {
        Piece::open(piece_frame(request, bytes)).ok().unwrap()
    }

    fn jpeg(size: usize) -> Vec<u8> {
        let mut data = b"\xff\xd8\xff".to_vec();
        data.resize(size, 7);
        data
    }

    fn wav(size: usize) -> Vec<u8> {
        let mut data = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        data.resize(size, 7);
        data
    }

    fn announce(attachments: &mut Attachments, request: u64, kind: Kind, size: usize) {
        assert!(matches!(attachments.announce(request, kind, size, &ALL), Ok(None)));
    }

    fn attach(attachments: &mut Attachments, request: u64, kind: Kind, data: &[u8]) -> Added {
        announce(attachments, request, kind, data.len());
        data.chunks(PIECE_BYTES).map(|bytes| attachments.add(&piece(request, bytes)).unwrap()).last().unwrap()
    }

    fn refusal(attachments: &mut Attachments, kind: Kind, size: usize, status: &Status) -> String {
        attachments.announce(99, kind, size, status).unwrap().unwrap().key
    }

    #[test]
    fn photos_and_a_recording_come_in_pieces() {
        let mut attachments = Attachments::default();
        let photo = jpeg(PIECE_BYTES + 5);
        announce(&mut attachments, 1, Kind::Photo, photo.len());
        assert_eq!(attachments.add(&piece(1, &photo[..PIECE_BYTES])), Ok(Added::Part(PIECE_BYTES)));
        assert_eq!(attachments.add(&piece(1, &photo[PIECE_BYTES..])), Ok(Added::Complete));
        assert_eq!(attach(&mut attachments, 2, Kind::Photo, &jpeg(9)), Added::Complete);
        assert_eq!(attach(&mut attachments, 3, Kind::Recording, &wav(5_760_044)), Added::Complete);

        let taken = attachments.take(&[3, 1]).unwrap();
        assert_eq!((taken[0].kind, taken[0].data.len()), (Kind::Recording, 5_760_044));
        assert_eq!((taken[1].request, taken[1].data.as_slice()), (1, photo.as_slice()));
        assert!(attachments.take(&[2]).is_none(), "what the message did not name is gone");
    }

    /// AC-104: refused before the first byte; what is on its way already is ignored.
    #[test]
    fn what_is_too_large_too_many_or_off_is_refused_unread() {
        let mut attachments = Attachments::default();
        for (kind, size) in [(Kind::Photo, 2 * 1024 * 1024 + 1), (Kind::AudioFile, 6 * 1024 * 1024 + 1), (Kind::Photo, 0)] {
            assert_eq!(refusal(&mut attachments, kind, size, &ALL), UNEXPECTED);
        }
        assert_eq!(attachments.add(&piece(99, b"\xff\xd8\xff")), Ok(Added::Ignored));
        assert_eq!(refusal(&mut attachments, Kind::Recording, 50, &Status { voice: false, ..ALL }), UNEXPECTED);
        assert_eq!(refusal(&mut attachments, Kind::Photo, 50, &Status { photos: 0, ..ALL }), TOO_MANY_PHOTOS);

        attach(&mut attachments, 1, Kind::Recording, &wav(50));
        assert_eq!(refusal(&mut attachments, Kind::AudioFile, 50, &ALL), UNEXPECTED, "a second one");
        for request in 2..=4 {
            attach(&mut attachments, request, Kind::Photo, &jpeg(50));
        }
        let refused = attachments.announce(5, Kind::Photo, 50, &ALL).unwrap().unwrap();
        assert_eq!((refused.key.as_str(), refused.params["number"].as_u64()), (TOO_MANY_PHOTOS, Some(3)));
        assert!(attachments.announce(5, Kind::Photo, 50, &Status { photos: 9, ..ALL }).unwrap().is_none(), "the fourth, if the server allows it");
        attachments.clear();
        announce(&mut attachments, 6, Kind::AudioFile, 50);
    }

    /// AC-104: bytes that nobody announced, too many of them or out of order end the link.
    #[test]
    fn a_broken_transfer_is_noticed() {
        let mut attachments = Attachments::default();
        assert_eq!(attachments.add(&piece(1, b"x")), Err(Broken), "not announced");
        announce(&mut attachments, 1, Kind::Photo, 4);
        assert_eq!(attachments.add(&piece(2, b"x")), Err(Broken), "of another one");
        assert!(attachments.announce(2, Kind::Photo, 4, &ALL).is_err(), "before the first one is complete");
        assert_eq!(attachments.add(&piece(1, b"\xff\xd8\xff\xe0\0")), Err(Broken), "more than announced");
    }

    #[test]
    fn the_content_counts() {
        let mut attachments = Attachments::default();
        for (request, kind, data) in [(1, Kind::Photo, b"\x89PNG\r\n".to_vec()), (2, Kind::AudioFile, b"OggS".to_vec()), (3, Kind::Recording, jpeg(60))] {
            assert_eq!(attach(&mut attachments, request, kind, &data), Added::WrongContent);
        }
        assert!(attachments.ready.is_empty());
    }

    /// AC-103: a transfer that ended early leaves nothing here.
    #[test]
    fn a_stopped_transfer_leaves_nothing() {
        let mut attachments = Attachments::default();
        attach(&mut attachments, 1, Kind::Photo, &jpeg(50));
        announce(&mut attachments, 2, Kind::Photo, 50);
        assert_eq!((attachments.clear(), attachments.clear()), (Some(2), None));
        assert_eq!(attachments.add(&piece(2, b"x")), Ok(Added::Ignored));
        assert!(attachments.take(&[1]).is_none());
    }
}

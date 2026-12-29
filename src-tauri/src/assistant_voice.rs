//! A recording on its way to becoming text, on this computer (speech.rs) or by dental-server's
//! AssistantService (a turn with audio).
//!
//! Voice takes two steps: the words of a recording come back, the colleague reads and
//! corrects them, and sends them as a message of his own. Nothing here acts on what was heard, and
//! the sound is kept nowhere: not on disk, not in the history, not in a log.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::message::Message;
use crate::proto;

/// The largest recording. 3 minutes, the server's limit, are 5,760,044 bytes in the phone's WAV
/// form; the server itself allows more bytes.
pub const MAX_BYTES: usize = 6 * 1024 * 1024;

const FORMAT: &str = "assistant.voice.errors.format";
const TOO_LARGE: &str = "assistant.voice.errors.tooLarge";
const EMPTY: &str = "assistant.voice.errors.empty";
const WAV: &str = "audio/wav";
const WAV_HEADER_BYTES: usize = 44;
/// Nothing was understood in the recording.
pub const NOTHING_HEARD: &str = "assistant.voice.errors.nothingHeard";
/// The colleague stopped it: there is nothing to tell him.
pub const STOPPED: &str = "assistant.voice.errors.stopped";

/// Where a recording comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioSource {
    /// The colleague spoke it just now: the text he then sends counts as typed.
    Recorded,
    /// A file, so perhaps someone else's words: nothing is booked from it without a card.
    File,
}

/// A recording in one of the forms the server takes. Its bytes are wiped when it is dropped.
pub struct Clip {
    pub source: AudioSource,
    mime_type: &'static str,
    data: Zeroizing<Vec<u8>>,
}

impl Clip {
    /// Tells the form by the content, never by a file name or a type someone states. The server
    /// measures the recording itself; this only spares a wait for what it would refuse.
    pub fn new(source: AudioSource, data: Vec<u8>) -> Result<Self, Message> {
        let data = Zeroizing::new(data);
        if data.is_empty() {
            return Err(Message::new(EMPTY));
        }
        if data.len() > MAX_BYTES {
            return Err(Message::new(TOO_LARGE));
        }
        let mime_type = mime_type(&data).ok_or_else(|| Message::new(FORMAT))?;
        Ok(Self { source, mime_type, data })
    }

    /// The sound itself, 16 kHz mono from -1 to 1, of a WAV file; None for the packed forms.
    pub fn samples(&self) -> Option<Zeroizing<Vec<f32>>> {
        let sound = self.data.get(WAV_HEADER_BYTES..).filter(|_| self.mime_type == WAV)?;
        let sample = |bytes: &[u8]| f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0;
        Some(Zeroizing::new(sound.chunks_exact(2).map(sample).collect()))
    }

    pub fn into_attachment(self) -> proto::AssistantAttachment {
        let mut data = self.data;
        proto::AssistantAttachment { mime_type: self.mime_type.to_owned(), data: std::mem::take(&mut *data) }
    }
}

/// The server takes WebM, MP3 and one form of WAV: PCM, 16 bits, one channel, 16 kHz, with its data
/// right after a plain header.
fn mime_type(data: &[u8]) -> Option<&'static str> {
    const WAV_FORMAT: [u8; 20] = *b"\x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0";
    if data.starts_with(b"\x1a\x45\xdf\xa3") {
        return Some("audio/webm");
    }
    // An ID3 tag, or the first frame of MPEG audio layer III.
    if data.starts_with(b"ID3") || matches!(data, [0xff, second, ..] if second & 0xe6 == 0xe2) {
        return Some("audio/mpeg");
    }
    let wav = data.len() > WAV_HEADER_BYTES
        && data.starts_with(b"RIFF")
        && &data[8..16] == b"WAVEfmt "
        && data[16..36] == WAV_FORMAT
        && &data[36..40] == b"data";
    wav.then_some(WAV)
}

/// What was understood, for the colleague to read and correct.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub text: String,
}

impl Transcript {
    pub fn new(words: &str) -> Result<Self, Message> {
        let text = words.trim();
        if text.is_empty() {
            return Err(Message::new(NOTHING_HEARD));
        }
        Ok(Self { text: text.to_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(data: Vec<u8>) -> String {
        Clip::new(AudioSource::File, data).err().expect("a refusal").key
    }

    fn wav(channels: u8) -> Vec<u8> {
        let mut data = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0\x01\0\x02\0".to_vec();
        data[22] = channels;
        data
    }

    #[test]
    fn a_recording_is_known_by_its_content() {
        for (data, mime_type) in [
            (b"\x1a\x45\xdf\xa3rest".to_vec(), "audio/webm"),
            (b"ID3rest".to_vec(), "audio/mpeg"),
            (b"\xff\xfb\x90rest".to_vec(), "audio/mpeg"),
            (wav(1), "audio/wav"),
        ] {
            let attachment = Clip::new(AudioSource::File, data.clone()).unwrap().into_attachment();
            assert_eq!((attachment.mime_type.as_str(), attachment.data), (mime_type, data));
        }
    }

    #[test]
    fn only_a_wav_file_gives_its_samples() {
        let samples = |data| Clip::new(AudioSource::Recorded, data).unwrap().samples().map(|samples| samples.to_vec());
        assert_eq!(samples(wav(1)), Some(vec![1.0 / 32_768.0, 2.0 / 32_768.0]));
        assert_eq!(samples(b"ID3rest".to_vec()), None);
    }

    /// The longest file from a phone: 3 minutes of 16-bit samples at 16 kHz after a header of 44 bytes.
    #[test]
    fn three_minutes_from_the_phone_fit() {
        let samples = 3 * 60 * 16_000 * 2_usize;
        let size = u32::try_from(samples).unwrap();
        let mut data = wav(1)[..44].to_vec();
        data[4..8].copy_from_slice(&(size + 36).to_le_bytes());
        data[40..44].copy_from_slice(&size.to_le_bytes());
        data.resize(44 + samples, 0);
        assert_eq!(data.len(), 5_760_044);
        let attachment = Clip::new(AudioSource::File, data).unwrap().into_attachment();
        assert_eq!((attachment.mime_type.as_str(), attachment.data.len()), ("audio/wav", 5_760_044));
    }

    #[test]
    fn anything_else_is_refused_before_it_is_sent() {
        assert_eq!(refusal(Vec::new()), EMPTY);
        assert_eq!(refusal(vec![0x1a; MAX_BYTES + 1]), TOO_LARGE);
        // OGG, M4A, AAC (ADTS), a stereo WAV, a cut WAV and a picture.
        for data in [b"OggSrest".to_vec(), b"\0\0\0\x20ftypM4A ".to_vec(), b"\xff\xf1\x50".to_vec(), wav(2), wav(1)[..44].to_vec(), b"\x89PNG".to_vec()] {
            assert_eq!(refusal(data.clone()), FORMAT, "{data:?}");
        }
    }
}

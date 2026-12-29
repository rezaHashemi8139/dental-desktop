//! Persian speech to text on this computer: the model Shenava Koochik (Apache-2.0), run by sherpa-onnx.
//! A recording then never leaves the computer. The model comes with the app (scripts/speech-model.mjs).
//!
//! It is loaded for each recording and dropped after it: that takes about a second, and leaves its memory
//! free the rest of the time. A long recording is heard in pieces, cut where it is quietest: 2 minutes at
//! once took 1.3 GB, and pieces are quicker and no less accurate. What the computer has free at that
//! moment decides how long a piece is and how many threads work (`Plan`).

use std::path::{Path, PathBuf};

use sherpa_onnx::{OfflineNemoEncDecCtcModelConfig, OfflineRecognizer, OfflineRecognizerConfig};
use sysinfo::System;

use crate::message::Message;

/// The one language the model knows.
const LANGUAGE: &str = "fa";
/// 16 kHz mono, as `Clip::samples` gives it.
const SAMPLE_RATE: usize = 16_000;
const MODEL_DIR: &str = "speech";
const MODEL_FILE: &str = "model.int8.onnx";
const TOKENS_FILE: &str = "tokens.txt";

/// Measured: what the loaded model takes, and each second heard at once on top of it.
const MODEL_BYTES: u64 = 220 << 20;
const BYTES_PER_SECOND: u64 = 10 << 20;
/// Shorter pieces save no memory worth it and cut more sentences; longer ones are slower.
const MIN_PIECE_SECONDS: u64 = 10;
const MAX_PIECE_SECONDS: u64 = 30;
/// More threads make it hardly faster.
const MAX_THREADS: f32 = 4.0;
/// How long a stretch has to be quiet to count as a pause: 0.2 seconds.
const PAUSE: usize = SAMPLE_RATE / 5;

/// How to go about a recording without slowing the computer down.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    threads: i32,
    piece_seconds: usize,
}

impl Plan {
    /// At most half of the free memory and of the idle processors.
    fn new(free_memory: u64, idle_processors: f32) -> Self {
        let for_sound = (free_memory / 2).saturating_sub(MODEL_BYTES);
        Self {
            threads: (idle_processors / 2.0).clamp(1.0, MAX_THREADS) as i32,
            piece_seconds: (for_sound / BYTES_PER_SECOND).clamp(MIN_PIECE_SECONDS, MAX_PIECE_SECONDS) as usize,
        }
    }

    /// For the computer as it is now; the most careful plan if that is not known.
    fn for_now() -> Self {
        let Ok(mut system) = System::new() else { return Self::new(0, 0.0) };
        system.refresh_memory();
        // The use is what happened between two looks.
        system.refresh_cpu_usage();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        system.refresh_cpu_usage();
        let idle = 1.0 - system.global_cpu_usage() / 100.0;
        Self::new(system.available_memory(), system.cpus().len() as f32 * idle)
    }
}

#[derive(Clone)]
pub struct Speech {
    model: PathBuf,
    tokens: PathBuf,
}

impl Speech {
    pub fn new(resource_dir: &Path) -> Self {
        let dir = resource_dir.join(MODEL_DIR);
        Self { model: dir.join(MODEL_FILE), tokens: dir.join(TOKENS_FILE) }
    }

    /// Whether speech in `language` can be turned into text here.
    pub fn understands(&self, language: &str) -> bool {
        language == LANGUAGE && self.model.is_file() && self.tokens.is_file()
    }

    /// The words spoken in `samples`; empty if there are none. Takes a while: not for the main thread.
    pub fn words(&self, samples: &[f32]) -> Result<String, Message> {
        self.words_by(&Plan::for_now(), samples)
    }

    fn words_by(&self, plan: &Plan, samples: &[f32]) -> Result<String, Message> {
        let failed = |reason: &str| Message::error("errors.unknown", reason);
        let path = |file: &Path| Some(file.to_string_lossy().into_owned());
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.nemo_ctc = OfflineNemoEncDecCtcModelConfig { model: path(&self.model) };
        config.model_config.tokens = path(&self.tokens);
        config.model_config.num_threads = plan.threads;
        let recognizer = OfflineRecognizer::create(&config).ok_or_else(|| failed("the speech model could not be loaded"))?;
        let mut words = Vec::new();
        for piece in pieces(samples, plan.piece_seconds * SAMPLE_RATE) {
            let stream = recognizer.create_stream();
            stream.accept_waveform(SAMPLE_RATE as i32, piece);
            recognizer.decode(&stream);
            let heard = stream.get_result().ok_or_else(|| failed("the speech model gave no result"))?.text;
            words.push(heard.trim().to_owned());
        }
        words.retain(|heard| !heard.is_empty());
        Ok(words.join(" "))
    }
}

/// `samples` in pieces of at most `longest`, and none under half of that unless it is the only one.
fn pieces(samples: &[f32], longest: usize) -> Vec<&[f32]> {
    let mut pieces = Vec::new();
    let mut rest = samples;
    while rest.len() > longest {
        let (piece, later) = rest.split_at(quietest(rest, longest / 2, longest.min(rest.len() - longest / 2)));
        pieces.push(piece);
        rest = later;
    }
    pieces.push(rest);
    pieces
}

/// The middle of the quietest pause between `from` and `to`; `to` if they are closer than a pause.
fn quietest(samples: &[f32], from: usize, to: usize) -> usize {
    let loudness = |start: &usize| samples[*start..start + PAUSE].iter().map(|sample| sample * sample).sum::<f32>();
    (from..(to + 1).saturating_sub(PAUSE))
        .step_by(PAUSE / 4)
        .min_by(|a, b| loudness(a).total_cmp(&loudness(b)))
        .map_or(to, |start| start + PAUSE / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    #[test]
    fn a_busy_or_small_computer_gets_shorter_pieces_and_fewer_threads() {
        let plan = |free_memory, idle| {
            let Plan { threads, piece_seconds } = Plan::new(free_memory, idle);
            (threads, piece_seconds)
        };
        assert_eq!(plan(16_000 * MB, 18.0), (4, 30));
        assert_eq!(plan(16_000 * MB, 0.3), (1, 30), "strong, but busy");
        assert_eq!(plan(800 * MB, 4.0), (2, 18));
        assert_eq!(plan(300 * MB, 2.0), (1, 10));
        assert_eq!(plan(0, 0.0), (1, 10));
    }

    #[test]
    fn a_long_recording_is_cut_in_its_pauses() {
        let second = SAMPLE_RATE;
        let mut samples = vec![0.5; 65 * second];
        samples[22 * second..23 * second].fill(0.0);
        samples[40 * second..41 * second].fill(0.0);
        let found = pieces(&samples, 30 * second);
        assert_eq!(found.iter().map(|piece| piece.len()).sum::<usize>(), samples.len(), "nothing is lost");
        assert!((22 * second..23 * second).contains(&found[0].len()));
        assert!((40 * second..41 * second).contains(&(found[0].len() + found[1].len())));
        assert_eq!(found.len(), 3);

        assert_eq!(pieces(&samples[..30 * second], 30 * second).len(), 1, "a short one stays whole");
        for length in [30 * second + 1, 31 * second, 45 * second, 61 * second] {
            let lengths: Vec<_> = pieces(&samples[..length], 30 * second).iter().map(|piece| piece.len()).collect();
            assert!(lengths.iter().all(|piece| (15 * second..=30 * second).contains(piece)), "{lengths:?}");
        }
    }

    #[test]
    fn needs_the_whole_model_and_persian() {
        let resources = std::env::temp_dir().join(format!("dental-speech-{}", std::process::id()));
        let speech = Speech::new(&resources);
        std::fs::create_dir_all(resources.join(MODEL_DIR)).unwrap();
        std::fs::write(&speech.model, "damaged").unwrap();
        assert!(!speech.understands(LANGUAGE));
        std::fs::write(&speech.tokens, "").unwrap();
        assert!(speech.understands(LANGUAGE) && !speech.understands("de"));
        assert_eq!(speech.words(&[0.0; SAMPLE_RATE]).unwrap_err().key, "errors.unknown");
        std::fs::remove_dir_all(&resources).unwrap();
    }

    /// With the real model, which `pnpm start` fetches; `DENTAL_SPEECH_WAV` is a recording in the form
    /// `Clip::samples` reads.
    ///
    ///   cargo test --lib speech -- --ignored --nocapture
    #[test]
    #[ignore = "needs the model"]
    fn writes_what_was_said() {
        use crate::assistant_voice::{AudioSource, Clip};
        let speech = Speech::new(Path::new(env!("CARGO_MANIFEST_DIR")));
        let wav = std::fs::read(std::env::var("DENTAL_SPEECH_WAV").unwrap()).unwrap();
        let samples = Clip::new(AudioSource::Recorded, wav).unwrap().samples().expect("a WAV file");
        for plan in [Plan::for_now(), Plan::new(0, 0.0)] {
            let started = std::time::Instant::now();
            let text = speech.words_by(&plan, &samples).unwrap();
            println!("{plan:?}, {:?}: {text}", started.elapsed());
            assert!(!text.is_empty());
        }
        assert_eq!(speech.words(&[0.0; 2 * SAMPLE_RATE]).unwrap(), "", "silence has no words");
    }
}

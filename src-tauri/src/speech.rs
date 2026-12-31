//! Persian speech to text on this computer, by TinyASR (Apache-2.0, crates/tinyasr).
//! A recording then never leaves the computer. The model is downloaded once (speech_model.rs).
//!
//! It is loaded for each recording and dropped after it, which leaves its memory free the rest of the time.

use std::path::PathBuf;

use sysinfo::System;
use tinyasr::{Models, Transcription};

use crate::message::Message;

/// The one language the model knows.
pub const LANGUAGE: &str = "fa";
/// The kind of model this module runs, as scripts/speech-model.mjs names it.
pub const ENGINE: &str = "tinyasr";
/// More threads make it hardly faster.
const MAX_THREADS: f32 = 4.0;
/// Only the likeliest word each time: with more, fast speech can come back without any words (TinyASR's issue 91).
const BEAM: usize = 1;
/// Half a second of quiet before the recording: speech that starts at once can otherwise be lost (TinyASR's issue 107).
const LEAD_IN: [f32; tinyasr::SAMPLE_RATE as usize / 2] = [0.0; tinyasr::SAMPLE_RATE as usize / 2];

pub struct ModelFiles {
    pub model: PathBuf,
    /// Tells speech from silence.
    pub vad: PathBuf,
}

/// At most half of the idle processors, so the computer does not slow down.
fn threads(idle_processors: f32) -> usize {
    (idle_processors / 2.0).clamp(1.0, MAX_THREADS) as usize
}

/// None are idle if that is not known.
fn idle_processors() -> f32 {
    let Ok(mut system) = System::new() else { return 0.0 };
    // The use is what happened between two looks.
    system.refresh_cpu_usage();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    system.refresh_cpu_usage();
    system.cpus().len() as f32 * (1.0 - system.global_cpu_usage() / 100.0)
}

/// The words spoken in `samples`, 16 kHz mono as `Clip::samples` gives it; empty if there are none. Takes a while:
/// not for the main thread.
pub fn words(files: &ModelFiles, samples: &[f32]) -> Result<String, Message> {
    let mut models = Models::load_file(&files.model, &files.vad).map_err(|e| Message::error("errors.unknown", e))?;
    models.set_threads(threads(idle_processors()));
    let mut transcription = Transcription::new(&models, LANGUAGE, BEAM).map_err(|e| Message::error("errors.unknown", e))?;
    transcription.push(&LEAD_IN);
    transcription.push(samples);
    transcription.finish();
    let words: Vec<String> = transcription.flatten().map(|word| word.text).collect();
    Ok(words.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_or_small_computer_gets_fewer_threads() {
        assert_eq!([18.0, 4.0, 0.3, 0.0].map(threads), [4, 2, 1, 1]);
    }

    #[test]
    fn a_damaged_model_is_an_error() {
        let model = std::env::temp_dir().join(format!("dental-speech-damaged-{}", std::process::id()));
        std::fs::write(&model, "damaged").unwrap();
        let files = ModelFiles { vad: model.clone(), model };
        assert_eq!(words(&files, &LEAD_IN).unwrap_err().key, "errors.unknown");
        std::fs::remove_file(&files.model).unwrap();
    }

    /// With the real model, which `node scripts/speech-model.mjs` puts beside the server; `DENTAL_SPEECH_WAV` is a
    /// recording in the form `Clip::samples` reads.
    ///
    ///   cargo test --lib speech -- --ignored --nocapture
    #[test]
    #[ignore = "needs the model"]
    fn writes_what_was_said() {
        use crate::assistant_voice::{AudioSource, Clip};
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dental-server/updates");
        let files = ModelFiles { model: dir.join("tinyasr-2.0.0-fa.tzf"), vad: dir.join("tinyasr-2.0.0-silero_vad.onnx") };
        let wav = std::fs::read(std::env::var("DENTAL_SPEECH_WAV").unwrap()).unwrap();
        let samples = Clip::new(AudioSource::Recorded, wav).unwrap().samples().expect("a WAV file");
        let started = std::time::Instant::now();
        let text = words(&files, &samples).unwrap();
        println!("{:?}: {text}", started.elapsed());
        assert!(!text.is_empty());
        assert_eq!(words(&files, &LEAD_IN).unwrap(), "", "silence has no words");
    }
}

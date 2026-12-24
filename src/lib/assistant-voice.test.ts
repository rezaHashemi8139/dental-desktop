import assert from "node:assert/strict";
import { test } from "node:test";
import { clock, MAX_AUDIO_BYTES, MAX_RECORDING_MS, microphoneError, recordingFull, withTranscript } from "./assistant-voice.ts";

test("the words heard never replace what was written", () => {
  assert.equal(withTranscript("", "سلام"), "سلام");
  assert.equal(withTranscript("  \n", "سلام"), "سلام");
  assert.equal(withTranscript("برای فردا \n", "سارا نمونه"), "برای فردا\nسارا نمونه");
});

test("a recording ends at two minutes, or while it still fits", () => {
  assert.equal(recordingFull(MAX_RECORDING_MS - 1, 480_000, 4_000), false);
  assert.equal(recordingFull(MAX_RECORDING_MS, 480_000, 4_000), true);
  assert.equal(recordingFull(1_000, MAX_AUDIO_BYTES - 1_000, 4_000), true);
});

test("each reason the microphone fails for has its own text", () => {
  const named = (name: string) => Object.assign(new Error(), { name });
  assert.equal(microphoneError(named("NotAllowedError")), "assistant.voice.errors.notAllowed");
  assert.equal(microphoneError(named("NotFoundError")), "assistant.voice.errors.noMicrophone");
  assert.equal(microphoneError(named("NotReadableError")), "assistant.voice.errors.microphone");
  assert.equal(microphoneError("?"), "assistant.voice.errors.microphone");
});

test("times are written with the language's digits", () => {
  assert.equal(clock(42_900, "en"), "0:42");
  assert.equal(clock(MAX_RECORDING_MS, "fa"), "۲:۰۰");
});

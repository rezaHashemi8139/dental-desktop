/**
 * A recording for «دندان هوشمند», spoken or picked as a file, until it became text. Spoken words are sent
 * at once; those of a file go into the message box, where the colleague reads them first. The sound lives in
 * memory only.
 * No I/O here, so it is unit-tested (assistant-voice.test.ts).
 */

/** As in src-tauri/src/assistant_voice.rs, which checks again. */
export const MAX_AUDIO_BYTES = 6 * 1024 * 1024;
export const MAX_RECORDING_MS = 2 * 60_000;
export const RECORDING_TYPE = "audio/webm;codecs=opus";
/** For the file dialog only: the forms are told apart by their content, in Rust. */
export const AUDIO_FILES = ".webm,.mp3,.wav";
/** Longest message (Rust `MAX_TEXT_CHARS`); what was heard may be longer and is then shortened by hand. */
export const MAX_MESSAGE_CHARS = 2000;

/** Nothing to tell: the colleague stopped it himself. */
export const STOPPED = "assistant.voice.errors.stopped";
export const TOO_LARGE = "assistant.voice.errors.tooLarge";

export interface VoiceClip {
  source: "recorded" | "file";
  data: Blob;
  /** A file's own name. */
  name: string | null;
}

/** The box's text with the words heard added below what was already written. */
export function withTranscript(box: string, transcript: string): string {
  return box.trim() ? `${box.trimEnd()}\n${transcript}` : transcript;
}

/** Whether a recording has to end now: at 2 minutes, or before the next second no longer fits. */
export function recordingFull(ms: number, bytes: number, lastSecond: number): boolean {
  return ms >= MAX_RECORDING_MS || bytes + 2 * lastSecond > MAX_AUDIO_BYTES;
}

/** Why the microphone gave nothing, as a locale key: the reason decides what the colleague can do. */
export function microphoneError(error: unknown): string {
  const name = error instanceof Error ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") return "assistant.voice.errors.notAllowed";
  if (name === "NotFoundError") return "assistant.voice.errors.noMicrophone";
  return "assistant.voice.errors.microphone";
}

/** A time as minutes and seconds, in the language's digits. */
export function clock(ms: number, language: string): string {
  const seconds = Math.floor(ms / 1000);
  const digits = (value: number, minimumIntegerDigits: number) => value.toLocaleString(language, { minimumIntegerDigits, useGrouping: false });
  return `${digits(Math.floor(seconds / 60), 1)}:${digits(seconds % 60, 2)}`;
}

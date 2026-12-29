import type { RustMessage } from "@/i18n/message";
import { MAX_AUDIO_BYTES } from "./assistant-voice.ts";

/**
 * A recording as the one form of WAV that Rust, the server and the speech model on this computer all read:
 * 16 kHz, one channel, 16 bits (src-tauri/src/assistant_voice.rs).
 */

const SAMPLE_RATE = 16_000;
const HEADER_BYTES = 44;
const SAMPLE_BYTES = 2;

/** `channels`: samples from -1 to 1 at 16 kHz, mixed into one channel. */
export function wavFile(channels: Float32Array[]): Uint8Array<ArrayBuffer> {
  const length = channels[0].length;
  const dataBytes = length * SAMPLE_BYTES;
  const file = new Uint8Array(HEADER_BYTES + dataBytes);
  const view = new DataView(file.buffer);
  const ascii = (at: number, text: string) => file.set(new TextEncoder().encode(text), at);
  ascii(0, "RIFF");
  view.setUint32(4, HEADER_BYTES - 8 + dataBytes, true);
  ascii(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, SAMPLE_RATE, true);
  view.setUint32(28, SAMPLE_RATE * SAMPLE_BYTES, true);
  view.setUint16(32, SAMPLE_BYTES, true);
  view.setUint16(34, 8 * SAMPLE_BYTES, true);
  ascii(36, "data");
  view.setUint32(40, dataBytes, true);
  for (let i = 0; i < length; i++) {
    const mixed = channels.reduce((sum, channel) => sum + channel[i], 0) / channels.length;
    view.setInt16(HEADER_BYTES + i * SAMPLE_BYTES, Math.max(-1, Math.min(1, mixed)) * 0x7fff, true);
  }
  return file;
}

/** Decodes a recording or an audio file; throws a `RustMessage` if it is no sound or too long. */
export async function toWav(sound: Blob): Promise<Uint8Array<ArrayBuffer>> {
  const refuse = (key: string): RustMessage => ({ key });
  // Decoding brings the sound to the rate of its context.
  const context = new OfflineAudioContext(1, 1, SAMPLE_RATE);
  const audio = await context.decodeAudioData(await sound.arrayBuffer()).catch(() => {
    throw refuse("assistant.voice.errors.format");
  });
  if (HEADER_BYTES + audio.length * SAMPLE_BYTES > MAX_AUDIO_BYTES) throw refuse("assistant.reasons.ai_attachment_too_large");
  return wavFile(Array.from({ length: audio.numberOfChannels }, (_, channel) => audio.getChannelData(channel)));
}

/**
 * Photos for «دندان هوشمند» before they are sent. Every photo is drawn again as a small JPEG, which
 * drops where, when and with what it was taken; Rust refuses one that still says so
 * (src-tauri/src/assistant_photo.rs). They live in memory only.
 * No I/O here, so it is unit-tested (assistant-photo.test.ts).
 */

/** As in assistant_photo.rs, which checks again. */
export const MAX_SIDE = 1600;
export const MAX_PHOTO_BYTES = 2 * 1024 * 1024;
/** The largest file that is opened at all. */
export const MAX_FILE_BYTES = 50 * 1024 * 1024;

export const PHOTO_TYPES = ["image/jpeg", "image/png", "image/webp"];
const AUDIO_NAME = /\.(webm|mp3|wav)$/i;

export interface Photo {
  id: number;
  /** "data:image/jpeg;base64,…" */
  url: string;
}

/** What Rust takes: the bytes in base64. */
export const photoData = (photo: Photo) => photo.url.slice(photo.url.indexOf(",") + 1);

/** The size of a photo once its longest side fits. */
export function fittedSize(width: number, height: number): { width: number; height: number } {
  const scale = Math.min(1, MAX_SIDE / Math.max(width, height));
  const side = (length: number) => Math.max(1, Math.round(length * scale));
  return { width: side(width), height: side(height) };
}

export interface SortedFiles<F> {
  photos: F[];
  audio: F | null;
  /** The first file that can be neither. */
  refused: F | null;
}

/** Tells picked, dropped or pasted files apart, by what may be sent now. */
export function sortFiles<F extends { name: string; type: string }>(files: F[], allowed: { photos: boolean; audio: boolean }): SortedFiles<F> {
  const isPhoto = (file: F) => allowed.photos && PHOTO_TYPES.includes(file.type);
  const isAudio = (file: F) => allowed.audio && AUDIO_NAME.test(file.name);
  return {
    photos: files.filter(isPhoto),
    audio: files.find(isAudio) ?? null,
    refused: files.find((file) => !isPhoto(file) && !isAudio(file)) ?? null,
  };
}

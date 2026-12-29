import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The part that turns Persian speech into text on this computer, from Rust
 * (src-tauri/src/speech_model.rs): it is downloaded on its own, and the server
 * is asked for another version while online.
 */
export interface SpeechModelStatus {
  installedVersion: string | null;
  /** Another version on the server, or the first one; the size is in bytes. */
  offer: { version: string; size: number } | null;
  /** How much of it is here while it is downloaded, in percent. */
  downloading: number | null;
}

/** The one language the model knows (src-tauri/src/speech.rs). */
export const SPEECH_LANGUAGE = "fa";
/** The version on offer whose download was put off on this computer. */
const PUT_OFF_KEY = "speech-model-put-off";

let status: SpeechModelStatus = { installedVersion: null, offer: null, downloading: null };
const listeners = new Set<() => void>();

function update(next: SpeechModelStatus) {
  status = next;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Call once at startup, before the first render. */
export async function initSpeechModel(): Promise<void> {
  await listen<SpeechModelStatus>("speech-model", (event) => update(event.payload));
  update(await invoke<SpeechModelStatus>("speech_model_status"));
}

/** Downloads the version on offer, which is used from then on. Throws a RustMessage if it fails. */
export async function installSpeechModel(): Promise<void> {
  await invoke("install_speech_model");
}

/** Whether to offer the download before a recording: always without a model, and once for each new version. */
export function asksForDownload({ installedVersion, offer }: SpeechModelStatus): boolean {
  if (!offer) return false;
  return !installedVersion || localStorage.getItem(PUT_OFF_KEY) !== offer.version;
}

/** The model that is here stays in use, without asking about this version again. */
export function putOffDownload(version: string) {
  localStorage.setItem(PUT_OFF_KEY, version);
}

export function useSpeechModel(): SpeechModelStatus {
  return useSyncExternalStore(subscribe, () => status);
}

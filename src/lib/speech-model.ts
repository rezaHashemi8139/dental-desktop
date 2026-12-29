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

export function useSpeechModel(): SpeechModelStatus {
  return useSyncExternalStore(subscribe, () => status);
}

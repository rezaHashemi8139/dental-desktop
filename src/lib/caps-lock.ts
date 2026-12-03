import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * Whether Caps Lock is on, pushed by Rust the moment it changes
 * (src-tauri/src/caps_lock.rs), so no key press is needed to notice it.
 */

const EVENT = "caps-lock";

let capsLock = false;
let started = false;
const listeners = new Set<() => void>();

function update(on: boolean) {
  capsLock = on;
  listeners.forEach((listener) => listener());
}

/** Starts following Rust on first use. */
function start() {
  started = true;
  let changed = false;
  void listen<boolean>(EVENT, (event) => {
    changed = true;
    update(event.payload);
  });
  // An event that arrived first is newer than this answer.
  void invoke<boolean>("caps_lock_state").then((on) => changed || update(on));
}

function subscribe(listener: () => void) {
  if (!started) start();
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useCapsLock(): boolean {
  return useSyncExternalStore(subscribe, () => capsLock);
}

import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The lock after too many wrong passwords in a row at the login or lock screen.
 * Rust decides it and how long it lasts (src-tauri/src/login_lockout.rs); while it
 * lasts the app shows nothing but the time left (src/components/login-lockout-screen.tsx).
 * The countdown here is for display only: when it runs out, Rust is asked again.
 */
let endsAt: number | null = null;
let refreshTimer: number | undefined;
const listeners = new Set<() => void>();

function show(secondsLeft: number) {
  window.clearTimeout(refreshTimer);
  endsAt = secondsLeft > 0 ? performance.now() + secondsLeft * 1000 : null;
  if (endsAt !== null) refreshTimer = window.setTimeout(refresh, secondsLeft * 1000);
  listeners.forEach((listener) => listener());
}

async function refresh() {
  show(await invoke<number>("login_lockout_status").catch(() => 0));
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Call once at startup, before the first render: a lock still running shows at once. */
export async function initLoginLockout(): Promise<void> {
  await listen<number>("login-lockout", (event) => show(event.payload));
  await refresh();
}

/** When the lock ends (a `performance.now()` time), or null when there is none. */
export function useLoginLockoutEnd(): number | null {
  return useSyncExternalStore(subscribe, () => endsAt);
}

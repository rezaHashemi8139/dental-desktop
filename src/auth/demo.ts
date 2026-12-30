import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "i18next";

/**
 * Demo mode, from Rust (src-tauri/src/demo.rs): an invented clinic around today, which never reaches the server or
 * this computer's own data. It is entered while nobody is logged in, and tried with the account given here.
 */
export interface DemoStatus {
  /** False in builds made without demo mode. */
  available: boolean;
  active: boolean;
  username: string;
  password: string;
}

let status: DemoStatus = { available: false, active: false, username: "", password: "" };
/** The guide starts by itself once in each demo. */
let guidePending = false;
const listeners = new Set<() => void>();

async function refresh() {
  status = await invoke<DemoStatus>("demo_status");
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Call once at startup, before the first render. */
export const initDemo = refresh;

/** Makes the clinic, with names and texts in the current language. Throws a RustMessage on failure. */
export async function enterDemo(): Promise<void> {
  const roles = { doctor: t("roles.templates.doctor.name"), receptionist: t("roles.templates.receptionist.name") };
  await invoke("enter_demo", { sample: { ...t("demo.sample", { returnObjects: true }), roles } });
  guidePending = true;
  await refresh();
}

/** Ends the demo and any login in it. Throws a RustMessage on failure. */
export async function leaveDemo(): Promise<void> {
  await invoke("leave_demo");
  guidePending = false;
  await refresh();
}

/** Whether the guide should start by itself now: true once after the demo began. */
export function takeDemoGuide(): boolean {
  const pending = guidePending;
  guidePending = false;
  return pending;
}

export function useDemo(): DemoStatus {
  return useSyncExternalStore(subscribe, () => status);
}

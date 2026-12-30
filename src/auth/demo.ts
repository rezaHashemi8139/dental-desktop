import { invoke } from "@tauri-apps/api/core";
import { t } from "i18next";
import { getSession } from "@/auth/store";

/**
 * Demo mode, from Rust (src-tauri/src/demo.rs): the demo app that `pnpm build` makes is always in it, the app
 * itself never. It has an invented clinic around today, which never reaches the server, and is tried with the
 * account given here.
 */
export interface DemoStatus {
  active: boolean;
  username: string;
  password: string;
}

let status: DemoStatus = { active: false, username: "", password: "" };
/** The guide starts by itself once each time the demo is opened. */
let guidePending = false;

/**
 * Call once at startup, before the first render, when the language and the login are known: makes the demo's
 * clinic, with names and texts in the current language.
 */
export async function initDemo(): Promise<void> {
  status = await invoke<DemoStatus>("demo_status");
  if (!status.active || getSession()) return;
  const roles = { doctor: t("roles.templates.doctor.name"), receptionist: t("roles.templates.receptionist.name") };
  await invoke("enter_demo", { sample: { ...t("demo.sample", { returnObjects: true }), roles } });
  guidePending = true;
}

/** Whether the guide should start by itself now: true once after the demo began. */
export function takeDemoGuide(): boolean {
  const pending = guidePending;
  guidePending = false;
  return pending;
}

export function useDemo(): DemoStatus {
  return status;
}

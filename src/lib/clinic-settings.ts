import { useEffect, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useSession } from "@/auth/store";

/**
 * Settings of the clinic on this computer (src-tauri/src/clinic_settings.rs):
 * which optional parts of the app are in use. Kept in the local clinic database,
 * never sent to the server. Everyone reads them; only a manager changes them
 * (Rust checks it again).
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */
export interface ClinicSettings {
  /** Working hours and their report (src/pages/work-hours-page.tsx). Off by default. */
  workHoursEnabled: boolean;
}

export function getClinicSettings(): Promise<ClinicSettings> {
  return invoke<ClinicSettings>("clinic_settings");
}

/** Managers only. Every component using `useClinicSettings` follows the change. */
export async function setWorkHoursEnabled(enabled: boolean): Promise<ClinicSettings> {
  const next = await invoke<ClinicSettings>("set_work_hours_enabled", { enabled });
  publish(next);
  return next;
}

/** The settings of the open clinic; null while unknown (logged out, locked, billing-only, loading). */
let current: ClinicSettings | null = null;
const listeners = new Set<() => void>();

function publish(next: ClinicSettings | null) {
  current = next;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The read in progress: the sidebar, settings and pages all ask at login, and share one. */
let loading: Promise<void> | null = null;

function load(): Promise<void> {
  loading ??= getClinicSettings()
    .then(publish, (e) => console.warn("Could not read the clinic settings:", e))
    .finally(() => {
      loading = null;
    });
  return loading;
}

/**
 * The clinic settings, read again whenever a user opens the clinic (log in,
 * unlock). Null while nobody can use the clinic, and until they are read.
 */
export function useClinicSettings(): ClinicSettings | null {
  const session = useSession();
  const usable = !!session && !session.locked && !session.billing;
  const user = usable ? session.userId : null;
  useEffect(() => {
    if (user) void load();
    else if (current) publish(null);
  }, [user]);
  return useSyncExternalStore(subscribe, () => current);
}

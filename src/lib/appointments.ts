import { useEffect, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useSession } from "@/auth/store";
import type { SyncState } from "@/lib/patients";
import { useSyncStatus } from "@/lib/sync";

/**
 * Patients' appointments with this clinic (src-tauri/src/appointments.rs): booked
 * here, offline too, and synced by Rust with the clinic's other computers only.
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */
export interface AppointmentInput {
  patientId: string;
  /** User id of the doctor who sees the patient; null for none. */
  doctorId: string | null;
  /** Unix milliseconds. */
  scheduledAt: number;
}

export interface Appointment {
  id: string;
  patientId: string;
  /** "First Last"; "" while the patient has not reached this computer. */
  patientName: string;
  doctorId: string | null;
  /** Unix milliseconds. */
  scheduledAt: number;
  /** User id of who booked it; null if unknown. */
  recordedBy: string | null;
  syncState: SyncState;
  /** "done" once the patient's visit was closed from it (src/pages/close-visit-page.tsx). */
  status: AppointmentStatus;
}

/** appointments::STATUSES in src-tauri/src/appointments.rs. */
export type AppointmentStatus = "scheduled" | "done";

/** Bumped after every change, so every view of the appointments reads them again. */
let revision = 0;
const listeners = new Set<() => void>();

/** Makes every view of the appointments read them again, after a change made here. */
export function appointmentsChanged() {
  revision += 1;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** A number that changes with every appointment booked, changed or cancelled here, to read again what depends on them. */
export function useAppointmentsRevision(): number {
  return useSyncExternalStore(subscribe, () => revision);
}

/** The clinic's appointments in [from, to) (unix milliseconds), of one patient or of all, earliest first. */
export function listAppointments(from: number, to: number, patientId?: string): Promise<Appointment[]> {
  return invoke<Appointment[]>("list_appointments", { from, to, patientId: patientId ?? null });
}

/** Books an appointment, or changes one (`id`); `setNotDone` also sets a done one back to not done. */
export async function saveAppointment(appointment: AppointmentInput, id?: string, setNotDone = false): Promise<Appointment> {
  const saved = await invoke<Appointment>("save_appointment", { id: id ?? null, appointment, setNotDone });
  appointmentsChanged();
  return saved;
}

export async function deleteAppointment(id: string): Promise<void> {
  await invoke<void>("delete_appointment", { id });
  appointmentsChanged();
}

export interface AppointmentRange {
  /** Unix milliseconds, from `from` up to but not including `to`. */
  from: number;
  to: number;
  /** Only this patient's; all if not given. */
  patientId?: string;
}

/**
 * The appointments in `range`, earliest first; read again after every change, every
 * sync (other computers of the clinic book too) and whenever the user changes.
 * Undefined while loading, or while there is no usable session or no range (null).
 */
export function useAppointments(range: AppointmentRange | null): Appointment[] | undefined {
  const session = useSession();
  const current = useAppointmentsRevision();
  const { lastSyncedAt } = useSyncStatus();
  const usable = !!session && !session.locked && !session.billing;
  const key = usable && range ? `${session.userId}/${range.from}/${range.to}/${range.patientId ?? ""}` : "";
  const [result, setResult] = useState<{ key: string; appointments: Appointment[] } | null>(null);

  useEffect(() => {
    if (!key || !range) return;
    let active = true;
    listAppointments(range.from, range.to, range.patientId).then(
      (appointments) => active && setResult({ key, appointments }),
      (e) => console.warn("Could not list the appointments:", e),
    );
    return () => {
      active = false;
    };
    // `key` stands for the session and range; a new revision or sync reads them again.
  }, [key, current, lastSyncedAt]);

  // The previous range's appointments are not shown for the new one.
  return result && result.key === key ? result.appointments : undefined;
}

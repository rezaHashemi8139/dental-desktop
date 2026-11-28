import { invoke } from "@tauri-apps/api/core";
import type { SyncState } from "@/lib/patients";

/**
 * A patient's medical alerts (src-tauri/src/medical_alerts.rs): what every dentist
 * must know before treating them. Shared with every clinic that treats the
 * patient. Nothing is overwritten: each change is a new version that the server
 * keeps; only the current version of each alert is shown here (the history is the
 * admin panel's). Saved on this computer first and synced by Rust.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

export const ALERT_CATEGORIES = ["allergy", "medication", "condition", "note"] as const;
export type AlertCategory = (typeof ALERT_CATEGORIES)[number];

export const ALERT_SEVERITIES = ["critical", "warning", "info"] as const;
export type AlertSeverity = (typeof ALERT_SEVERITIES)[number];

/** The longest title and details the server takes, in characters. */
export const MAX_ALERT_TITLE = 200;
export const MAX_ALERT_DETAILS = 2000;

export interface MedicalAlertInput {
  patientId: string;
  category: AlertCategory;
  severity: AlertSeverity;
  title: string;
  details: string;
}

/** The current version of an alert. */
export interface MedicalAlert {
  /** The alert: what to edit or remove. */
  entryId: string;
  patientId: string;
  category: AlertCategory;
  severity: AlertSeverity;
  title: string;
  details: string;
  /** Unix milliseconds. Who recorded it, and where, is for the admin panel only. */
  recordedAt: number;
  syncState: SyncState;
}

/** A patient's alerts: the most serious first, then the latest recorded. */
export function listMedicalAlerts(patientId: string): Promise<MedicalAlert[]> {
  return invoke<MedicalAlert[]>("list_medical_alerts", { patientId });
}

/** Adds an alert, or records a new version of one (`entryId`). */
export function saveMedicalAlert(alert: MedicalAlertInput, entryId?: string): Promise<MedicalAlert> {
  return invoke<MedicalAlert>("save_medical_alert", { entryId: entryId ?? null, alert });
}

/** Removes an alert; the server keeps its earlier versions. */
export function removeMedicalAlert(entryId: string): Promise<void> {
  return invoke("remove_medical_alert", { entryId });
}

import { invoke } from "@tauri-apps/api/core";
import { fileDate } from "@/lib/backup";
import type { SyncState } from "@/lib/patients";
import type { ToothState } from "@/lib/tooth-state";

/**
 * The profile of a patient's mouth (src-tauri/src/teeth.rs): the state of each tooth. Shared with every clinic
 * that treats the patient. Saved on this computer first and synced by Rust.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

export interface ToothRecord extends ToothState {
  syncState: SyncState;
}

/** The recorded teeth of a patient; one that is not listed is healthy and in its place. */
export function listPatientTeeth(patientId: string): Promise<ToothRecord[]> {
  return invoke<ToothRecord[]>("list_patient_teeth", { patientId });
}

export function savePatientTooth(patientId: string, tooth: ToothState): Promise<void> {
  return invoke("save_patient_tooth", { patientId, tooth });
}

/** File extension of the pictures of the 3D teeth, without the dot. */
export const TEETH_PICTURE_EXTENSION = "jpg";

/** Saves a picture (a JPEG in base64) as `path`, from a Save dialog. */
export function saveTeethPicture(path: string, picture: string): Promise<void> {
  return invoke("save_teeth_picture", { path, picture });
}

/** A suggested file name, e.g. "teeth-2026-11-24.jpg". */
export function teethPictureFileName(date = new Date()): string {
  return `teeth-${fileDate(date)}.${TEETH_PICTURE_EXTENSION}`;
}

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { PersonIdentityInput } from "@/auth/setup";
import { atLocalTime, localIsoDate } from "@/i18n/calendar";
import { nextIsoDay } from "@/lib/reminders";
import { useSyncStatus } from "@/lib/sync";
import type { FeeInput } from "@/lib/treatment-fees";

/**
 * Patients and treatments (src-tauri/src/patients.rs). Every change is saved in
 * the local database first and synced by Rust when online (src/lib/sync.ts), so
 * these work offline too. No financial data belongs here: fees and payments live
 * in local-only tables and never reach the server.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** "new": the server never stored it; "changed": waiting to be sent; "rejected": the server refused it. */
export type SyncState = "new" | "changed" | "synced" | "rejected";

export type Gender = "" | "male" | "female";

export const BLOOD_TYPES = ["aPositive", "aNegative", "bPositive", "bNegative", "abPositive", "abNegative", "oPositive", "oNegative"] as const;
/** "" for not given. */
export type BloodType = "" | (typeof BLOOD_TYPES)[number];
/** How each blood type is shown, the same in every language. */
export const BLOOD_TYPE_SYMBOLS: Record<(typeof BLOOD_TYPES)[number], string> = {
  aPositive: "A+",
  aNegative: "A−",
  bPositive: "B+",
  bNegative: "B−",
  abPositive: "AB+",
  abNegative: "AB−",
  oPositive: "O+",
  oNegative: "O−",
};

export interface PatientInput extends PersonIdentityInput {
  firstName: string;
  lastName: string;
  /** Optional; "" for none. */
  fatherName: string;
  /** The name of the supplementary insurance; "" for none. */
  supplementaryInsurance: string;
  /** Gregorian "YYYY-MM-DD", or "". */
  birthDate: string;
  gender: Gender;
  bloodType: BloodType;
  phone: string;
  /** Optional landline (fixed-line) phone; "" for none. */
  landline: string;
  /** Optional; "" for none. */
  email: string;
  address: string;
  medicalNotes: string;
}

export interface Patient {
  /** 32 hex digits, derived from the identification code: the same on every computer. */
  id: string;
  /** The identification code. */
  identity: string;
  firstName: string;
  lastName: string;
  /** "" for none. */
  fatherName: string;
  /** "" for none. */
  supplementaryInsurance: string;
  birthDate: string;
  gender: Gender;
  bloodType: BloodType;
  phone: string;
  landline: string;
  email: string;
  address: string;
  medicalNotes: string;
  /** Unix milliseconds. */
  createdAt: number;
  updatedAt: number;
  syncState: SyncState;
  /** This computer's own number for the patient, from 1001; never sent to the server. */
  fileNumber: number;
}

/** A file number in the language's digits, without grouping: 1001, not 1,001. */
export function formatFileNumber(fileNumber: number, languageCode: string): string {
  return fileNumber.toLocaleString(languageCode, { useGrouping: false });
}

export interface TreatmentInput {
  patientId: string;
  /** User id (hex) of who performed it, if known. */
  performedBy?: string | null;
  /** Unix milliseconds. */
  performedAt: number;
  /** The treatment type (TreatmentType.id): required, and active unless the treatment already has it. */
  treatmentTypeId: string;
  tooth: string;
  /** Optional detail on top of the type. */
  procedure: string;
  notes: string;
}

export interface Treatment {
  id: string;
  patientId: string;
  performedBy: string | null;
  performedAt: number;
  tooth: string;
  procedure: string;
  notes: string;
  createdAt: number;
  updatedAt: number;
  syncState: SyncState;
  /** User id of who recorded it; null if unknown (older treatments). */
  recordedBy: string | null;
  /** The computer it was recorded on; "" if unknown. */
  recordedInstallationName: string;
  /** null on treatments recorded before types existed. */
  treatmentTypeId: string | null;
  /** null without a type, or while the type has not been pulled yet. */
  treatmentTypeName: string | null;
  /** Why the server refused it (RejectedRecord.reason), while syncState is "rejected". */
  rejectedReason: string;
}

/** A patient's history in every clinic, from the server. */
export interface PatientHistory {
  identity: string;
  firstName: string;
  lastName: string;
  fatherName: string;
  supplementaryInsurance: string;
  birthDate: string;
  gender: Gender;
  bloodType: BloodType;
  phone: string;
  landline: string;
  email: string;
  address: string;
  medicalNotes: string;
  /** Newest first. */
  treatments: {
    /** The treatment's id, as Treatment.id. */
    id: string;
    /** Recorded by this clinic: it is (or was, deleted but not synced yet) among listTreatments. */
    thisClinic: boolean;
    performedAt: number;
    tooth: string;
    /** The type's current name; "" if it has none (recorded before types existed). */
    treatmentTypeName: string;
    procedure: string;
    notes: string;
    clinicName: string;
    clinicCity: string;
    performedByName: string;
  }[];
}

/** A patient in the list. */
export interface ListedPatient extends Patient {
  /** Their earliest appointment today (unix milliseconds); null for none, or if the role may not see appointments. */
  appointmentAt: number | null;
  /** Whether they owe the clinic something; always false if the role may not see finances. */
  owes: boolean;
}

/** One page of the patient list. */
export interface PatientPage {
  patients: ListedPatient[];
  /** Matching patients on every page. */
  total: number;
  pageSize: number;
  /** Nobody matches the query: these have a name similar to it. */
  similar: boolean;
}

/**
 * Page `page` (from 1) of the patients whose name, identification code, phone or
 * landline contains `query` (all if empty), `pageSize` per page. Those with an
 * appointment today come first, by its time, if the role may see appointments; the others by name.
 */
export function listPatients(query = "", page = 1, pageSize = 20): Promise<PatientPage> {
  const today = localIsoDate(Date.now());
  return invoke<PatientPage>("list_patients", {
    query,
    page,
    pageSize,
    dayStart: atLocalTime(today, "00:00"),
    dayEnd: atLocalTime(nextIsoDay(today), "00:00"),
  });
}

export function getPatient(id: string): Promise<Patient | null> {
  return invoke<Patient | null>("get_patient", { id });
}

/**
 * Adds a patient, or updates one (`id`). Adding someone whose identity is already
 * here updates them instead: one person is never stored twice. The identity can
 * change only until the server has the patient.
 */
export function savePatient(patient: PatientInput, id?: string): Promise<Patient> {
  return invoke<Patient>("save_patient", { id: id ?? null, patient });
}

export function listTreatments(patientId: string): Promise<Treatment[]> {
  return invoke<Treatment[]>("list_treatments", { patientId });
}

/**
 * Adds a treatment, or updates one (`id`), with its `fee` and its discount, or
 * null for none. The fee stays on this computer (src/lib/treatment-fees.ts).
 */
export function saveTreatment(treatment: TreatmentInput, fee: FeeInput | null, id?: string): Promise<Treatment> {
  return invoke<Treatment>("save_treatment", { id: id ?? null, treatment, fee });
}

export function deleteTreatment(id: string): Promise<void> {
  return invoke("delete_treatment", { id });
}

/** A member of the clinic known on this computer (see LocalUser in src-tauri/src/localdb.rs). */
export interface LocalUser {
  id: string;
  username: string;
  fullName: string;
  /** Gregorian "YYYY-MM-DD", or "" if unknown: a copy of their account's, for birthdays on the home calendar. */
  birthDate: string;
  /** A copy of their account's: only doctors can be picked as having performed a treatment. */
  isDoctor: boolean;
  /** Their role on this computer (src/lib/roles.ts). */
  role: string;
}

/** The clinic's members known on this computer: whose names treatments show, and the doctors among them. */
export function listLocalUsers(): Promise<LocalUser[]> {
  return invoke<LocalUser[]>("list_local_users");
}

/** This computer's copy of the staff, read again when the user `userId` changes and after each sync; none while it is undefined. */
export function useLocalUsers(userId: string | undefined): LocalUser[] {
  const [users, setUsers] = useState<LocalUser[]>([]);
  const { lastSyncedAt } = useSyncStatus();
  useEffect(() => {
    if (!userId) return;
    let current = true;
    listLocalUsers().then(
      (users) => current && setUsers(users),
      (e) => console.warn("Could not list the users:", e),
    );
    return () => {
      current = false;
    };
  }, [userId, lastSyncedAt]);
  return users;
}


/**
 * A patient's treatments in every clinic. Needs an online session; the server
 * records who looked, from which clinic, and when.
 */
export function patientHistory(identity: PersonIdentityInput): Promise<PatientHistory> {
  return invoke<PatientHistory>("patient_history", { identity: identity.identity });
}

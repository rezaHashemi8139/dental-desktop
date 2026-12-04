import { invoke } from "@tauri-apps/api/core";

/**
 * Employment at the clinic (src-tauri/src/employment.rs), kept and enforced by the
 * server: an employee whose employment ended cannot log in to this clinic on any
 * computer, and every start and end stays in their history. Ending and restarting
 * someone's employment is for the clinic owner, at this clinic or at several of
 * their own clinics at once; any other employee may end their own, at this clinic
 * only. Everything needs the server. Each call throws a RustMessage
 * (src/i18n/message.ts) on failure.
 */

/** Longest reason for ending an employment (employment::MAX_REASON_CHARS). */
export const MAX_EMPLOYMENT_REASON = 500;

export type EmploymentStatus = "active" | "ended";

export interface Employee {
  /** Server user id, 32 hex digits. */
  userId: string;
  /** Empty until the person signs up. */
  username: string;
  fullName: string;
  isOwner: boolean;
  /** May be picked as having performed a treatment. */
  isDoctor: boolean;
  /** Medical council code; "" when none is on file. */
  medicalCode: string;
  status: EmploymentStatus;
  /** When the current (or latest) employment period started, unix seconds. */
  startedAt: number;
  /** When it ended, unix seconds; null while active. */
  endedAt: number | null;
}

export type ActorType = "clinicOwner" | "employee" | "clinicMember" | "system";

export interface Actor {
  type: ActorType;
  /** Empty when nobody is named (the system, or a deleted account). */
  fullName: string;
}

/** One employment period, from a start to its end, if it ended. */
export interface EmploymentPeriod {
  startedAt: number;
  startedBy: Actor;
  /** The owner started it again after an earlier period ended. */
  restarted: boolean;
  endedAt: number | null;
  endedBy: Actor | null;
  /** Why it ended, as given; empty for none. */
  reason: string;
}

/** Everyone who works or worked at the clinic, in the order they were added. */
export function listEmployees(): Promise<Employee[]> {
  return invoke<Employee[]>("list_employees");
}

/** An employee's employment periods, oldest first. */
export function employmentHistory(userId: string): Promise<EmploymentPeriod[]> {
  return invoke<EmploymentPeriod[]>("employment_history", { userId });
}

/** One of the owner's clinics where an employee works or worked. */
export interface EmployeeClinic {
  /** Server clinic id, 32 hex digits. */
  clinicId: string;
  name: string;
  /** The clinic this computer belongs to. */
  current: boolean;
  status: EmploymentStatus;
}

/** The owner's clinics where an employee works or worked, this one first (the clinic owner). */
export function employeeClinics(userId: string): Promise<EmployeeClinic[]> {
  return invoke<EmployeeClinic[]>("employee_clinics", { userId });
}

/**
 * Ends an employee's employment at the owner's clinics `clinicIds`, all or none
 * (the clinic owner). Returns them as they are at this clinic. `reason` is optional.
 */
export function endEmployment(userId: string, clinicIds: string[], reason: string): Promise<Employee> {
  return invoke<Employee>("end_employment", { userId, clinicIds, reason });
}

/** Starts a new employment period at the owner's clinics `clinicIds` where it ended, all or none (the clinic owner). */
export function restartEmployment(userId: string, clinicIds: string[]): Promise<Employee> {
  return invoke<Employee>("restart_employment", { userId, clinicIds });
}

/**
 * Ends the logged-in employee's own employment, proven with their account
 * password. Rust ends the session with it: call `sessionClosed` afterwards.
 */
export function endMyEmployment(accountPassword: string, reason: string): Promise<void> {
  return invoke<void>("end_my_employment", { accountPassword, reason });
}

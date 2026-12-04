import { invoke } from "@tauri-apps/api/core";
import type { PersonIdentityInput } from "@/auth/setup";
import type { RustMessage } from "@/i18n/message";

/**
 * Adding a user to the clinic (src-tauri/src/members.rs). Only the new user's
 * own details go to the server, with no username or password: they are not
 * registered until they sign up with the same identification code. Any clinic
 * member may add one. One added without the server waits on this computer
 * (src-tauri/src/member_queue.rs) until a sync sends it. Until they register,
 * colleagues whose role allows it may change all their details. Throws a RustMessage
 * (src/i18n/message.ts) on failure.
 */

export interface MemberInput extends PersonIdentityInput {
  fullName: string;
  /** Optional: empty for none. */
  phone: string;
  /** Optional: empty for none. */
  email: string;
  /** Gregorian "YYYY-MM-DD", or "" for none. When adding, used only for a new account, like `isDoctor`. */
  birthDate: string;
  /** When adding, used only for a new account; an existing one keeps its own. */
  isDoctor: boolean;
  /** Medical council code, required for a doctor; "" for none. When adding, used only for a new account. */
  medicalCode: string;
}

/** Same rules as the server (dental-server/proto/dental/v1/member.proto). */
export const MEDICAL_CODE_PATTERN = /^[A-Za-z0-9./-]{3,32}$/;

export interface CreatedMember {
  /** Server user id, 32 hex digits: also a LocalUser id from now on. */
  id: string;
  /** Empty until the person signs up: they cannot log in before that. */
  username: string;
  fullName: string;
  /** False when the person already had an account: it keeps its own details. */
  created: boolean;
  /** As asked for a new account; as it already was for an existing one. */
  isDoctor: boolean;
}

/** A user added without the server: they cannot sign up until a sync sends them. */
export interface PendingMember {
  id: string;
  fullName: string;
  /** Why the server refused them (they are not sent again); null while waiting. */
  error: RustMessage | null;
}

/** What adding a user did. */
export type AddedMember = ({ status: "created" } & CreatedMember) | ({ status: "queued" } & PendingMember);

/** The account the server already has for an identification code. */
export interface FoundMember {
  /** Server user id, 32 hex digits. */
  id: string;
  /** Empty until the person signs up. */
  username: string;
  fullName: string;
  isDoctor: boolean;
}

/**
 * Creates the account (or finds the person's existing one) and lets it log in to
 * this clinic; without the server, keeps it for the next sync.
 */
export function createMember(member: MemberInput): Promise<AddedMember> {
  return invoke<AddedMember>("create_member", { member });
}

/** The account the server has for `identity`, null if none. Online sessions only. */
export function findMember(identity: string): Promise<FoundMember | null> {
  return invoke<FoundMember | null>("find_member", { identity });
}

/** Lets an account `findMember` returned log in to this clinic. Online sessions only. */
export function addFoundMember(userId: string): Promise<CreatedMember> {
  return invoke<CreatedMember>("add_found_member", { userId });
}

export function listPendingMembers(): Promise<PendingMember[]> {
  return invoke<PendingMember[]>("list_pending_members");
}

export function deletePendingMember(id: string): Promise<void> {
  return invoke<void>("delete_pending_member", { id });
}

/** The details of a colleague who has not registered yet, to change them. Online only. */
export function memberProfile(userId: string): Promise<MemberInput> {
  return invoke<MemberInput>("member_profile", { userId });
}

/**
 * Changes every detail of a colleague who has not registered yet, the
 * identification code included. Once registered, their details are their own.
 * Online only.
 */
export function updateMember(userId: string, member: MemberInput): Promise<void> {
  return invoke<void>("update_member", { userId, member });
}

/**
 * Marks a registered colleague's account as a doctor or not: only doctors can be
 * picked as having performed a treatment. A doctor needs a medical council code:
 * pass it when none is on file, "" otherwise. Clinic owner only. Returns the flag as stored.
 */
export function setMemberDoctor(userId: string, isDoctor: boolean, medicalCode = ""): Promise<boolean> {
  return invoke<boolean>("set_member_doctor", { userId, isDoctor, medicalCode });
}

/**
 * Copies the staff's birth dates and doctor flags from the server to this
 * computer (online only; offline it does nothing), so one set on another
 * computer shows here too.
 */
export function refreshMemberDetails(): Promise<void> {
  return invoke<void>("refresh_member_details");
}

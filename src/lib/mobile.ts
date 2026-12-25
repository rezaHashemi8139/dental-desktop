import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { RustMessage } from "@/i18n/message";

/**
 * The phone bridge (src-tauri/src/phone_bridge.rs): Rust runs the connection; this page only shows
 * the QR screen, which conversation the phone has open and the files on their way.
 */

/** The QR screen over the whole window (mobile FR-11). */
export interface QrScreen {
  /** The code as an SVG document, drawn as an image. */
  svg: string;
  fullName: string;
  seconds: number;
}

/** Calls `handle` when the QR screen opens (a screen) or closes (null); resolves to the unsubscribe function. */
export function onQrScreen(handle: (screen: QrScreen | null) => void): Promise<() => void> {
  return listen<QrScreen | null>("mobile-qr", ({ payload }) => handle(payload));
}

/** «انصراف» on the QR screen: the code is burnt and the phone is told. */
export function cancelQr(): Promise<void> {
  return invoke("mobile_qr_cancel");
}

/** The id of the conversation the connected phone shows, if any: read-only here (FR-29d). */
export function attachedConversation(): Promise<string | null> {
  return invoke<string | null>("mobile_attached_conversation");
}

/** Calls `handle` with a conversation's id when the phone opened it, ended a request in it or let go of it. */
export function onPhoneConversation(handle: (conversation: string) => void): Promise<() => void> {
  return listen<string>("mobile-conversation", ({ payload }) => handle(payload));
}

/** Calls `handle` with a conversation's id when the phone deleted it (FR-34). */
export function onPhoneDeleted(handle: (conversation: string) => void): Promise<() => void> {
  return listen<string>("mobile-conversation-deleted", ({ payload }) => handle(payload));
}

/** Whether a phone is connected to the user's account here, also while it is locked or away (FR-31). */
export function phoneConnected(): Promise<boolean> {
  return invoke<boolean>("mobile_connected");
}

/** Calls `handle` when `phoneConnected` or `listPhones` may have changed. */
export function onPhoneConnection(handle: (connected: boolean) => void): Promise<() => void> {
  return listen<boolean>("mobile-connection", ({ payload }) => handle(payload));
}

/** «قطع اتصال گوشی»: the phone comes back only with a new login. */
export function disconnectPhone(): Promise<void> {
  return invoke("mobile_disconnect");
}

/** A phone the user connected to this computer (src-tauri/src/phone_keys.rs). */
export interface Phone {
  id: string;
  /** What its owner calls it; "" if unknown. */
  name: string;
  model: string;
  /** Unix milliseconds, as `lastConnectedAt`. */
  firstConnectedAt: number;
  lastConnectedAt: number;
  /** "away": locked or out of reach, it comes back by itself. null: not connected. */
  connection: "online" | "away" | null;
}

/** The user's own phones, the last connected first; needs `mobile.use`. */
export function listPhones(): Promise<Phone[]> {
  return invoke<Phone[]>("mobile_phones");
}

/** Ends the phone's connection and forgets it: it comes back only with username and password. */
export function removePhone(id: string): Promise<void> {
  return invoke("mobile_phone_remove", { id });
}

/** The way a file goes: from the phone to this computer, or to the phone. */
export type FileDirection = "fromPhone" | "toPhone";

/** A file between the phone and this computer (src-tauri/src/phone_files.rs). */
export interface PhoneFile {
  direction: FileDirection;
  id: number;
  name: string;
  /** In bytes, as `done`. */
  size: number;
  done: number;
  /** "asking": the receiver has not chosen yet where to save it. "closed": ended here, nothing more to show. */
  state: "asking" | "moving" | "saved" | "failed" | "closed";
  /** Why it failed. */
  message: RustMessage | null;
}

/** Calls `handle` when a file is asked for, moves on or ends. */
export function onPhoneFile(handle: (file: PhoneFile) => void): Promise<() => void> {
  return listen<PhoneFile>("mobile-file", ({ payload }) => handle(payload));
}

/** Offers the phone the file at `path`; needs `mobile.files`. */
export function sendFileToPhone(path: string): Promise<void> {
  return invoke("mobile_file_send", { path });
}

/** Saves the file the phone wants to send as `path`. */
export function savePhoneFile(id: number, path: string): Promise<void> {
  return invoke("mobile_file_save", { id, path });
}

/** Declines the file or stops it on its way. */
export function endPhoneFile({ direction, id }: PhoneFile): Promise<void> {
  return invoke("mobile_file_end", { direction, id });
}

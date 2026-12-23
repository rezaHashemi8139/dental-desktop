import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The phone bridge (src-tauri/src/phone_bridge.rs): Rust runs the connection; this page only shows
 * the QR screen and which conversation the phone has open.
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

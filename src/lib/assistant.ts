import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Calendar } from "@/i18n/calendar";
import type { AssistantAccess } from "@/lib/assistant-access";
import type { AssistantEvent } from "@/lib/assistant-chat";
import type { VoiceClip } from "@/lib/assistant-voice";
import { toWav } from "@/lib/voice-wav";
import type { PaymentMethod } from "@/lib/payments";

/**
 * «دندان هوشمند» (src-tauri/src/assistant.rs). Rust runs every turn, every tool call and every
 * check; this page only shows the events Rust emits and sends clicks back as tokens. Each
 * call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** Where a conversation or action started: on this computer or on the phone (mobile FR-29c). */
export type Origin = "desktop" | "phone";

export interface ConversationItem {
  id: string;
  title: string;
  updatedAt: number;
  origin: Origin;
}

export interface StoredMessage {
  kind: "user" | "assistant" | "card";
  text: string;
  images: number;
  voiceNotes: number;
  tool: string;
  outcome: string;
  patientId: string | null;
  appointmentId: string | null;
  clashWarning: boolean;
  checkNotRun: boolean;
  missingPermission: string;
  createdAt: number;
}

export interface LoggedAction {
  recordedAt: number;
  colleague: string;
  tool: string;
  outcome: string;
  confirmed: boolean;
  scheduledAt: number | null;
  clashWarning: boolean;
  checkNotRun: boolean;
  missingPermission: string;
  fileNumber: number | null;
  /** Only with patients.view. */
  patientName: string | null;
  /** Of a payment, stored amount; only for those who may see the clinic's money. */
  amount: number | null;
  origin: Origin;
}

/** Calls `handle` with each event and the conversation it belongs to; resolves to the unsubscribe function. */
export function onAssistantEvents(handle: (conversation: string, event: AssistantEvent) => void): Promise<() => void> {
  return listen<{ conversation: string; event: AssistantEvent }>("assistant", ({ payload }) => handle(payload.conversation, payload.event));
}

/** Whether the clinic can use the assistant now; for the owner also the text to read, in `language` if there is one. */
export function assistantAccess(language: string): Promise<AssistantAccess> {
  return invoke<AssistantAccess>("assistant_access", { language });
}

/** The owner's switch: on with the text he read, off with null. Resolves to whether it is on now. */
export function setAssistantEnabled(enabled: boolean, disclosure: { version: number; language: string } | null): Promise<boolean> {
  return invoke<boolean>("assistant_set_enabled", { enabled, disclosure });
}

export function newConversation(): Promise<string> {
  return invoke<string>("assistant_new_conversation");
}

function timeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone ?? "";
}

/** What an empty conversation suggests to write: sentences of the assistant, or none. Creates no conversation. */
export async function suggestMessages(calendar: Calendar, language: string): Promise<string[]> {
  const items = await invoke<{ text: string }[]>("assistant_suggest", { calendar, language, timeZone: timeZone() });
  return items.map(({ text }) => text);
}

/** Sends a message with its photos (JPEG in base64); resolves when the turn waits for a click or ends. */
export function sendMessage(conversation: string, text: string, photos: string[], calendar: Calendar, language: string): Promise<void> {
  return invoke("assistant_send", { conversation, text, photos, calendar, language, timeZone: timeZone() });
}

/** Turns a recording into text; nothing is sent or done with it here. */
export async function transcribe(conversation: string, clip: VoiceClip, calendar: Calendar, language: string): Promise<string> {
  // The bytes go as the request's body, so the other arguments are headers.
  const headers = { conversation, source: clip.source, calendar, language, "time-zone": timeZone() };
  const { text } = await invoke<{ text: string }>("assistant_transcribe", await toWav(clip.data), { headers });
  return text;
}

/** The text of a recording was dropped from the message box: what is sent next is typed. */
export function discardTranscript(conversation: string): Promise<void> {
  return invoke("assistant_discard_transcript", { conversation });
}

/** A click on a card button: `confirm` true for its action, false for «انصراف». */
export function decide(conversation: string, token: string, confirm: boolean, calendar: Calendar): Promise<void> {
  return invoke("assistant_decide", { conversation, token, confirm, calendar });
}

/** «بررسی دوباره» on a card whose other computers were not checked: syncs and checks again. */
export function recheckCard(conversation: string, token: string, calendar: Calendar): Promise<void> {
  return invoke("assistant_recheck", { conversation, token, calendar });
}

/** «ثبت دریافتی»: the click sends only the method and the tick for the excess; Rust checks both. */
export function recordPayment(
  conversation: string,
  token: string,
  click: { method: PaymentMethod | null; advance: boolean },
  calendar: Calendar,
): Promise<void> {
  return invoke("assistant_pay", { conversation, token, click, calendar });
}

/** «تغییر در فرم»: the card stops waiting and only offers the payment form. */
export function payInForm(conversation: string, token: string, method: PaymentMethod | null, calendar: Calendar): Promise<void> {
  return invoke("assistant_payment_form", { conversation, token, method, calendar });
}

/** Tells Rust which currency this computer shows, so it knows what an amount without a unit may mean. */
export function setAssistantCurrency(currency: string): Promise<void> {
  return invoke("assistant_set_currency", { currency });
}

export function retryTurn(conversation: string, calendar: Calendar): Promise<void> {
  return invoke("assistant_retry", { conversation, calendar });
}

export function stopTurn(conversation: string): Promise<void> {
  return invoke("assistant_stop", { conversation });
}

/** «برگرداندن» on a booking or a payment. */
export function undoAction(conversation: string, token: string): Promise<void> {
  return invoke("assistant_undo", { conversation, token });
}

/** How many conversations a page of the list has (PAGE_SIZE in assistant_history.rs). */
const CONVERSATIONS_PAGE = 20;

/** The newest `pages` pages of the user's own conversations, and whether there are `older` ones. */
export async function listConversations(pages: number): Promise<{ items: ConversationItem[]; older: boolean }> {
  const read = await Promise.all(
    // Page 0 is the first one, and tidies up too (lib.rs).
    Array.from({ length: pages }, (_, index) => invoke<ConversationItem[]>("assistant_conversations", { page: index && index + 1 })),
  );
  return { items: read.flat(), older: read[pages - 1].length === CONVERSATIONS_PAGE };
}

/** A conversation as it is now (src-tauri lib.rs `OpenedConversation`). */
export interface OpenedConversation {
  messages: StoredMessage[];
  /** What its latest turns showed, after `messages`: a waiting card still has its buttons. */
  live: AssistantEvent[];
  /** A request runs in it, also one of an earlier visit to the page. */
  running: boolean;
}

export function openConversation(conversation: string): Promise<OpenedConversation> {
  return invoke<OpenedConversation>("assistant_messages", { conversation });
}

/** Called with a conversation's id when nothing runs in it any more. */
export function onAssistantIdle(handler: (conversation: string) => void): Promise<() => void> {
  return listen<string>("assistant-idle", (event) => handler(event.payload));
}

export function deleteConversation(conversation: string): Promise<void> {
  return invoke("assistant_delete_conversation", { conversation });
}

export function listActions(page: number): Promise<LoggedAction[]> {
  return invoke<LoggedAction[]>("assistant_actions", { page });
}

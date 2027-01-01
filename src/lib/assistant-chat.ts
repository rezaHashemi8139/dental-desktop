import type { Photo } from "@/lib/assistant-photo";
import type { MedicalAlert } from "@/lib/medical-alerts";
import type { PaymentKind, PaymentMethod } from "@/lib/payments";

/**
 * The assistant page's conversation as a list of items, built from the events Rust emits
 * (src-tauri/src/assistant.rs `Event`). No I/O here, so it is unit-tested (assistant-chat.test.ts).
 */

export interface PatientView {
  id: string;
  firstName: string;
  lastName: string;
  fatherName: string;
  fileNumber: number | null;
  /** Gregorian "YYYY-MM-DD" or "". */
  birthDate: string;
  /** "…1234", or "". */
  maskedPhone: string;
  nextAppointment: number | null;
}

export interface SlotView {
  /** Unix milliseconds. */
  at: number;
  doctorId: string | null;
  doctorName: string;
}

export interface AppointmentView {
  id: string;
  patient: PatientView;
  slot: SlotView;
}

export type ClashView =
  | {
      kind: "doctor";
      slot: SlotView;
      patientName: string;
      fileNumber: number | null;
      /** Every time (unix milliseconds) the doctor is booked that day, earliest first. */
      taken: number[];
    }
  | { kind: "patient"; slot: SlotView };

/** What a chooser asks: which of several with the name, or whether one with a similar name was meant. */
export type ChooserQuestion = "whichPatient" | "meantPatient" | "meantDoctor";

/** A chooser row (FR-21); with a booking request it books in one click (T6). */
export interface ChooserRow {
  token: string;
  /** For meantDoctor the doctor, with a name alone. */
  patient: PatientView;
  booking: SlotView | null;
  /** Keys under assistant.reasons: this row's local warnings. */
  warnings: string[];
}

export type CardAction = "create" | "move" | "cancel" | "undo";

/** A payment card (src-tauri/src/assistant_payment.rs `PaymentCard`). Amounts are stored amounts. */
export type PaymentCardView = { type: "payment"; patient: PatientView } & (
  | { step: "amount"; options: { token: string; amount: number; unit: "IRT" | "IRR" }[]; noneToken: string }
  | {
      step: "confirm";
      token: string;
      amount: number;
      /** null: not said, so the colleague picks it here. */
      method: PaymentMethod | null;
      /** What the patient owes now; below 0 for a credit. */
      debt: number;
      /** How much of the amount is more than the debt. */
      excess: number;
      /** The same amount, already recorded today. */
      repeated: { at: number; recordedBy: string } | null;
      changed: boolean;
    }
  /** Only the payment form can record it; what was not clear is null. */
  | { step: "form"; reason: PaymentFormReason; amount: number | null; method: PaymentMethod | null }
  | {
      step: "recorded";
      amount: number;
      method: PaymentMethod;
      paidAt: number;
      undoToken: string | null;
      undoUntil: number | null;
      /** Set by the page alone, for one recorded in the form. */
      kind?: PaymentKind;
    }
  | { step: "undone"; amount: number }
  | { step: "cancelled"; amount: number | null }
);

export type PaymentFormReason = "refund" | "discount" | "otherDay" | "photo" | "amount" | "edit";

export type AssistantCard =
  /** FR-23: with the critical and warning medical alerts. */
  | { type: "patient"; patient: PatientView; alerts: MedicalAlert[] }
  | { type: "appointments"; rows: AppointmentView[]; tooMany: boolean }
  | { type: "notFound"; firstName: string; lastName: string }
  | { type: "tooMany" }
  | { type: "chooser"; asks: ChooserQuestion; rows: ChooserRow[]; /** null once answered. */ noneToken: string | null }
  | {
      type: "confirm";
      token: string;
      action: CardAction;
      patient: PatientView;
      current: SlotView | null;
      proposed: SlotView | null;
      /** Keys under assistant.reasons, in the order the spec lists them. */
      reasons: string[];
      clash: ClashView | null;
      /** Unix seconds of the last sync, when the other computers could not be checked. */
      lastSyncedAt: number | null;
      /** This card replaced one whose data changed. */
      changed: boolean;
    }
  | {
      type: "done";
      action: CardAction;
      patient: PatientView;
      slot: SlotView;
      undoToken: string | null;
      /** Unix milliseconds after which the undo is refused. */
      undoUntil: number | null;
      /** Booked without a card (FR-26). */
      automatic: boolean;
      already: boolean;
    }
  | PaymentCardView
  /** Opens the "add colleague" form with what the colleague wrote; "" for what is not known. */
  | { type: "memberForm"; doctor: boolean; fullName: string; mobile: string; medicalCode: string }
  | { type: "cancelled"; action: CardAction }
  | { type: "denied"; permission: string }
  | { type: "failed"; key: string }
  | { type: "dateChoice"; options: string[] }
  | { type: "timeChoice"; options: string[] };

export type AssistantEvent =
  /** `images`: how many photos went with it; not there for none. `photos`: added by the page that sent them, never by Rust. */
  | { kind: "sent"; text: string; images?: number; photos?: Photo[] }
  | { kind: "working"; tool: string }
  | { kind: "card"; callId: string; card: AssistantCard }
  | { kind: "text"; text: string }
  | { kind: "notice"; key: string; retry: boolean }
  | { kind: "ended" };

/** One line of the conversation as the page shows it. */
export type ChatItem =
  /** Of the photos only the number is kept (FR-13); `photos` is empty once the conversation is read from the history. */
  | { id: number; kind: "user"; text: string; images: number; photos: Photo[] }
  | { id: number; kind: "assistant"; text: string }
  | { id: number; kind: "card"; callId: string; card: AssistantCard }
  | { id: number; kind: "notice"; key: string; retry: boolean }
  /** A tool the turn ran, kept in the transcript as a status line (design: step lines). */
  | { id: number; kind: "step"; tool: string }
  /** A card of a stored conversation: what it was for and how it ended, not its details. */
  | { id: number; kind: "past"; tool: string; outcome: string };

export interface ChatState {
  items: ChatItem[];
  /** The latest status line while a turn runs: the tool being run. */
  working: string | null;
  ended: boolean;
  nextId: number;
}

export const EMPTY_CHAT: ChatState = { items: [], working: null, ended: false, nextId: 1 };

/** A pick that books nothing gets no card in return: its chooser is answered once the turn goes on. */
function closeChoosers(state: ChatState): ChatState {
  const items = state.items.map((i) => (i.kind === "card" && i.card.type === "chooser" ? { ...i, card: { ...i.card, noneToken: null } } : i));
  return { ...state, items };
}

/** Applies one event: a card replaces the earlier card of the same call (a confirmation becoming done). */
export function applyEvent(before: ChatState, event: AssistantEvent): ChatState {
  // An undo belongs to an earlier turn: a chooser may still wait.
  const state = event.kind === "card" && event.callId === "undo" ? before : closeChoosers(before);
  const id = state.nextId;
  const next = { ...state, nextId: id + 1 };
  switch (event.kind) {
    case "sent":
      return { ...next, items: [...state.items, { id, kind: "user", text: event.text, images: event.images ?? 0, photos: event.photos ?? [] }] };
    case "text":
      return { ...next, working: null, items: [...state.items, { id, kind: "assistant", text: event.text }] };
    case "working":
      return { ...next, working: event.tool, items: [...state.items, { id, kind: "step", tool: event.tool }] };
    case "notice":
      return { ...next, working: null, items: [...state.items, { id, kind: "notice", key: event.key, retry: event.retry }] };
    case "ended":
      return { ...next, working: null, ended: true };
    case "card": {
      const item: ChatItem = { id, kind: "card", callId: event.callId, card: event.card };
      const earlier = state.items.findIndex((i) => i.kind === "card" && i.callId === event.callId && event.callId !== "undo");
      if (earlier < 0) return { ...next, items: [...state.items, item] };
      return { ...next, items: state.items.map((i, index) => (index === earlier ? item : i)) };
    }
  }
}

/** After an undo went through, its card no longer offers Undo (Rust refuses a second one). */
export function spendUndo(state: ChatState, token: string): ChatState {
  const items = state.items.map((i) =>
    i.kind === "card" && "undoToken" in i.card && i.card.undoToken === token ? { ...i, card: { ...i.card, undoToken: null } } : i,
  );
  return { ...state, items };
}

/** Only retry notices offer a retry, and only the latest one. */
export function retryOffered(state: ChatState): boolean {
  const last = state.items[state.items.length - 1];
  return last?.kind === "notice" && last.retry;
}

/** The status line's locale key for a tool being run (FR-44). */
export function workingKey(tool: string): string {
  return `assistant.working.${tool}`;
}

/** A stored conversation as the page shows it (FR-13): texts, and each card as its tool and outcome. */
export function fromStored(messages: { kind: string; text: string; images: number; tool: string; outcome: string }[]): ChatState {
  const items: ChatItem[] = messages.map((message, index) => {
    const id = index + 1;
    if (message.kind === "card") return { id, kind: "past", tool: message.tool, outcome: message.outcome };
    if (message.kind === "user") return { id, kind: "user", text: message.text, images: message.images, photos: [] };
    return { id, kind: "assistant", text: message.text };
  });
  return { ...EMPTY_CHAT, items, nextId: items.length + 1 };
}

/** A conversation as it is now: what is stored, then what its latest turns showed. */
export function fromOpened({ messages, live }: { messages: Parameters<typeof fromStored>[0]; live: AssistantEvent[] }): ChatState {
  return live.reduce(applyEvent, fromStored(messages));
}

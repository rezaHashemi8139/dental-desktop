import type { MedicalAlert } from "@/lib/medical-alerts";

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

/** A chooser row (FR-21); with a booking request it books in one click (T6). */
export interface ChooserRow {
  token: string;
  patient: PatientView;
  booking: SlotView | null;
  /** Keys under assistant.reasons: this row's local warnings. */
  warnings: string[];
}

export type CardAction = "create" | "move" | "cancel" | "undo";

export type AssistantCard =
  /** FR-23: with the critical and warning medical alerts. */
  | { type: "patient"; patient: PatientView; alerts: MedicalAlert[] }
  | { type: "appointments"; rows: AppointmentView[]; tooMany: boolean }
  | { type: "notFound"; firstName: string; lastName: string }
  | { type: "tooMany" }
  | { type: "chooser"; rows: ChooserRow[]; noneToken: string }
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
  | { type: "cancelled"; action: CardAction }
  | { type: "denied"; permission: string }
  | { type: "failed"; key: string }
  | { type: "dateChoice"; options: string[] }
  | { type: "timeChoice"; options: string[] };

export type AssistantEvent =
  /** `images`: how many photos went with it; not there for none. */
  | { kind: "sent"; text: string; images?: number }
  | { kind: "working"; tool: string }
  | { kind: "card"; callId: string; card: AssistantCard }
  | { kind: "text"; text: string }
  | { kind: "notice"; key: string; retry: boolean }
  | { kind: "ended" };

/** One line of the conversation as the page shows it. */
export type ChatItem =
  /** Of the photos only the number is kept (FR-13). */
  | { id: number; kind: "user"; text: string; images: number }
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

/** Applies one event: a card replaces the earlier card of the same call (a confirmation becoming done). */
export function applyEvent(state: ChatState, event: AssistantEvent): ChatState {
  const id = state.nextId;
  const next = { ...state, nextId: id + 1 };
  switch (event.kind) {
    case "sent":
      return { ...next, items: [...state.items, { id, kind: "user", text: event.text, images: event.images ?? 0 }] };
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
    i.kind === "card" && i.card.type === "done" && i.card.undoToken === token ? { ...i, card: { ...i.card, undoToken: null } } : i,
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
    if (message.kind === "user") return { id, kind: "user", text: message.text, images: message.images };
    return { id, kind: "assistant", text: message.text };
  });
  return { ...EMPTY_CHAT, items, nextId: items.length + 1 };
}

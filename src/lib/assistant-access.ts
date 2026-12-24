/**
 * The clinic owner's switch for the assistant as the page shows it. Whether it is on is known only
 * from the server's answers; an answer that did not come is never shown as "off" or "on".
 * No I/O here, so it is unit-tested (assistant-access.test.ts).
 */

/** What the owner reads before turning the assistant on: always the server's text, shown unchanged. */
export interface Disclosure {
  version: number;
  text: string;
  /** The language of `text`; not the app's if the server has no text in that. */
  language: string;
}

/** The server's answer (src-tauri/src/assistant_access.rs `AssistantAccess`). */
export interface AssistantAccess {
  available: boolean;
  /** A locale key: why not, if it is not available. */
  reason: string | null;
  /** The owner's switch; on and still not available if something else is missing. */
  clinicEnabled: boolean;
  /** Recordings can be sent now. */
  voice: boolean;
  /** The owner's own switch for voice. */
  voiceEnabled: boolean;
  /** Voice can be switched on: the text covers it and the server takes recordings. */
  voiceOffered: boolean;
  /** How many photos a message may have now; 0 as long as the owner has not accepted a text that covers photos. */
  maxPhotos: number;
  /** The owner's prepaid balance in whole rials, which can be below 0; 0 for anyone else, null while not known. */
  balanceRials: number | null;
  /** For the owner only; null while the clinic cannot be turned on. */
  disclosure: Disclosure | null;
}

/** After a switch voice, photos and the balance are not known yet; the read that follows tells. */
const TEXT_ONLY = { voice: false, voiceEnabled: false, voiceOffered: false, maxPhotos: 0, balanceRials: null };

export const DISCLOSURE_OUTDATED = "assistant.reasons.ai_disclosure_outdated";
const CLINIC_NOT_ENABLED = "assistant.reasons.ai_clinic_not_enabled";
/** Paused by the provider, or the clinic left the server's list while the owner's yes is valid. */
const PAUSED = "assistant.reasons.ai_disabled";

/** The owner's prepaid balance is used up. */
const BALANCE_EMPTY = "assistant.reasons.ai_balance_empty";

/** Refusals of a request which say that the state, not the request, is the reason. */
const STATE_REFUSALS = [CLINIC_NOT_ENABLED, DISCLOSURE_OUTDATED, PAUSED, BALANCE_EMPTY];

export function refusedByState(key: string): boolean {
  return STATE_REFUSALS.includes(key);
}

/** Whether a failed acceptance was clearly refused; after any other failure the server may have stored it. */
export function isRefusal(key: string): boolean {
  return key.startsWith("assistant.reasons.") || key === "assistant.errors.ownerOnly";
}

export interface AccessState {
  /**
   * - "reading": the page opened and the server has not answered yet;
   * - "known": `access` is the server's answer;
   * - "unknown": no answer; `access` may no longer be true;
   * - "turningOff": the owner clicked, the server has not answered;
   * - "offNotSure": turning off failed, so it may still be on.
   */
  status: "reading" | "known" | "unknown" | "turningOff" | "offNotSure";
  /** The server's last answer. */
  access: AssistantAccess | null;
  /** What the owner's last click did, until the state changes. */
  note: "turnedOn" | "turnedOff" | null;
  /** An acceptance got no answer: the server may have stored it. */
  unansweredAcceptance: boolean;
  /** `access` comes from a switch, which says only on or off; the full answer is still to be read. */
  incomplete: boolean;
}

export const INITIAL_ACCESS: AccessState = {
  status: "reading",
  access: null,
  note: null,
  unansweredAcceptance: false,
  incomplete: false,
};

export type AccessEvent =
  | { type: "read"; access: AssistantAccess }
  | { type: "readFailed" }
  | { type: "connectionLost" }
  /** The server confirmed an acceptance of `disclosure`. */
  | { type: "turnedOn"; disclosure: Disclosure }
  | { type: "acceptanceUnanswered" }
  | { type: "turningOff" }
  | { type: "turnedOff" }
  | { type: "turningOffFailed" }
  | { type: "messageSent" };

export function nextAccess(state: AccessState, event: AccessEvent): AccessState {
  switch (event.type) {
    case "read": {
      const on = event.access.clinicEnabled;
      const note = on && state.unansweredAcceptance ? "turnedOn" : state.note;
      const stillTrue = note === (on ? "turnedOn" : "turnedOff");
      return { ...INITIAL_ACCESS, status: "known", access: event.access, note: stillTrue ? note : null };
    }
    case "readFailed":
      // What a switch just confirmed stays true without the rest of the answer.
      if (state.status === "known" && state.incomplete) return state;
      return state.status === "known" || state.status === "reading" ? { ...state, status: "unknown", note: null } : state;
    case "connectionLost":
      return state.status === "known" ? { ...state, status: "unknown", note: null } : state;
    case "turnedOn":
      return {
        status: "known",
        access: { available: true, reason: null, clinicEnabled: true, ...TEXT_ONLY, disclosure: event.disclosure },
        note: "turnedOn",
        unansweredAcceptance: false,
        incomplete: true,
      };
    case "acceptanceUnanswered":
      return { ...state, status: "unknown", note: null, unansweredAcceptance: true };
    case "turningOff":
      return { ...state, status: "turningOff", note: null };
    case "turnedOff": {
      // A clinic no longer on the server's list cannot be turned on again; the next read tells.
      const disclosure = state.access?.reason === PAUSED ? null : (state.access?.disclosure ?? null);
      return {
        status: "known",
        access: { available: false, reason: CLINIC_NOT_ENABLED, clinicEnabled: false, ...TEXT_ONLY, disclosure },
        note: "turnedOff",
        unansweredAcceptance: false,
        incomplete: true,
      };
    }
    case "turningOffFailed":
      return { ...state, status: "offNotSure" };
    case "messageSent":
      return state.note === "turnedOn" ? { ...state, note: null } : state;
  }
}

/** Whether the server has to be asked again until it answers. */
export function needsReading(state: AccessState): boolean {
  return state.status === "unknown" || state.status === "offNotSure" || state.incomplete;
}

type AccessTextKey = "turnedOn" | "turnedOff" | "offNotSure" | "notYet" | "paused" | "needsServer";

export interface AccessLine {
  icon: "success" | "done" | "info" | "offline" | "warning";
  /** A locale key. */
  key: string;
}

export interface AccessView {
  /** The state with its buttons above the content; "turnOff" is the button alone, claiming no state. */
  bar: "reading" | "off" | "on" | "turningOff" | "turnOff" | null;
  line: AccessLine | null;
  /** At the message box: the owner's or the colleagues' "off", nothing at all, or what the conversation has there. */
  foot: "off" | "askOwner" | "none" | "chat";
  /** Nothing on the page may lead to a request to the AI: new conversations, retries and card buttons. */
  blocked: boolean;
  /** The message box is disabled. */
  locked: boolean;
}

export interface AccessContext {
  isOwner: boolean;
  /** The server cannot be reached, or the login has not reached it yet. */
  offline: boolean;
  tab: "chat" | "log";
}

const text = (icon: AccessLine["icon"], key: AccessTextKey): AccessLine => ({ icon, key: `assistant.access.${key}` });

export function accessView(state: AccessState, context: AccessContext): AccessView {
  if (!context.isOwner) return colleagueView(state, context.offline);

  const waiting = { foot: "chat", blocked: true, locked: true } as const;
  const { access } = state;
  if (state.status === "turningOff") return { ...waiting, bar: "turningOff", line: null };
  if (state.status === "offNotSure") return { ...waiting, bar: "turnOff", line: text("warning", "offNotSure") };
  if (context.offline) return { ...waiting, bar: null, line: text("offline", "needsServer") };
  if (state.status === "reading") return { ...waiting, bar: "reading", line: null };
  if (state.status === "unknown" || !access) {
    // It was on: turning it off stays possible while a later read gets no answer (AC-136).
    return { ...waiting, bar: access?.clinicEnabled ? "turnOff" : null, line: text("offline", "needsServer") };
  }
  return access.clinicEnabled ? onView(state, access) : offView(state, access, context.tab);
}

/** A colleague sees only the server's "off"; a slow or failed read locks nothing, the server checks every request. */
function colleagueView({ access }: AccessState, offline: boolean): AccessView {
  const off = !offline && access !== null && !access.clinicEnabled;
  return { bar: null, line: null, foot: off ? "askOwner" : "chat", blocked: off, locked: off || offline };
}

function onView(state: AccessState, access: AssistantAccess): AccessView {
  const line = !access.available
    ? access.reason === PAUSED
      ? text("warning", "paused")
      : { icon: "warning" as const, key: access.reason ?? "assistant.reasons.unavailable" }
    : state.note === "turnedOn"
      ? text("success", "turnedOn")
      : null;
  return { bar: "on", line, foot: "chat", blocked: false, locked: !access.available };
}

function offView(state: AccessState, access: AssistantAccess, tab: AccessContext["tab"]): AccessView {
  const turnedOff = state.note === "turnedOff" ? text("done", "turnedOff") : null;
  const off = { blocked: true, locked: true };
  if (!access.disclosure) return { ...off, bar: null, line: turnedOff ?? text("info", "notYet"), foot: "none" };
  const outdated = access.reason === DISCLOSURE_OUTDATED ? { icon: "warning" as const, key: DISCLOSURE_OUTDATED } : null;
  // On the chat tab the band at the message box says "off" and has the button, so the bar is left out.
  return { ...off, bar: tab === "log" ? "off" : null, line: turnedOff ?? outdated, foot: "off" };
}

/** The owner's switch for voice as it can be shown: null unless the assistant is on and voice can be switched. */
export function voiceSwitch({ status, access }: AccessState, isOwner: boolean): "on" | "off" | null {
  if (!isOwner || status !== "known" || !access?.clinicEnabled || !access.disclosure || !access.voiceOffered) return null;
  return access.voiceEnabled ? "on" : "off";
}

/** The prepaid balance as it can be shown: only to the owner, and only as the server just gave it. */
export function shownBalance({ status, access }: AccessState, isOwner: boolean): number | null {
  if (!isOwner || status !== "known" || !access?.disclosure) return null;
  return access.balanceRials;
}

export interface DisclosureBlock {
  /** The first block: the text's title. */
  title: boolean;
  /** The first line of a block with more lines, or "". */
  heading: string;
  /** The rest, with its line breaks. */
  body: string;
}

const BLOCK_END = "\n\n";

/** The text's parts, told apart by position only: nothing in it is read as a mark, HTML or a link. */
export function disclosureBlocks(disclosure: string): DisclosureBlock[] {
  return disclosure.split(BLOCK_END).map((block, index) => {
    const cut = index === 0 ? -1 : block.indexOf("\n");
    return { title: index === 0, heading: block.slice(0, Math.max(cut, 0)), body: block.slice(Math.max(cut, 0)) };
  });
}

import type { CloseoutInput, CloseoutPaymentInput, CloseoutTreatmentInput } from "./closeout.ts";
import { formatTeeth, parseTeeth } from "./teeth.ts";

/**
 * The close-visit page's rules that need no React (src/pages/close-visit-page.tsx): what counts as entered,
 * the bill, the payment choices, the checks before saving and the request sent to Rust, which checks
 * everything again (src-tauri/src/closeout.rs). Amounts are stored amounts (src/i18n/currency.ts).
 */

/** MAX_CLOSEOUT_TREATMENTS in src-tauri/src/closeout.rs. */
export const MAX_CLOSEOUT_TREATMENTS = 20;
/** The doctor option of the next appointment that leaves it without one (a select item cannot be ""). */
export const NO_DOCTOR = "none";
const DAY_MS = 86_400_000;
/** Amounts are compared to the money's smallest unit (round_money in src-tauri/src/invoices.rs). */
const MONEY_EPSILON = 1e-6;

export interface TreatmentRow {
  /** Stable React key; never sent. */
  key: number;
  /** Gregorian "YYYY-MM-DD"; null while being typed. */
  performedOn: string | null;
  performedBy: string;
  treatmentTypeId: string;
  /** As typed: FDI codes, Persian digits allowed. */
  tooth: string;
  procedure: string;
  notes: string;
  fee: number | null;
  discount: number | null;
  noCharge: boolean;
}

export type PaymentChoice = "full" | "todayOnly" | "none" | "other";

export interface PaymentState {
  /** Nothing is picked for the user (FR-15). */
  choice: PaymentChoice | null;
  otherAmount: number | null;
  method: string;
  reference: string;
  /** Gregorian "YYYY-MM-DD", null while being typed. */
  paidOn: string | null;
  /** "HH:MM". */
  paidTime: string;
  notes: string;
  advance: boolean;
}

export interface NextAppointmentState {
  /** "" for none; null while being typed. */
  scheduledOn: string | null;
  /** "HH:MM", or "" for none. Never filled in for the user. */
  scheduledTime: string;
  /** A doctor's id, or NO_DOCTOR. */
  doctorId: string;
}

/** What the session may record on the page (the sections shown). */
export interface CloseoutAccess {
  treatments: boolean;
  finance: boolean;
  appointments: boolean;
  markDone: boolean;
}

export interface CloseoutState {
  rows: TreatmentRow[];
  payment: PaymentState;
  next: NextAppointmentState;
  /** The visit's appointment will be marked done (only when one is bound and not done yet). */
  markDone: boolean;
}

/** What a row starts with: the day and doctor filled in. */
export function emptyRow(key: number, performedOn: string, performedBy: string): TreatmentRow {
  return {
    key,
    performedOn,
    performedBy,
    treatmentTypeId: "",
    tooth: "",
    procedure: "",
    notes: "",
    fee: null,
    discount: null,
    noCharge: false,
  };
}

/** A row counts once anything but its filled-in day and doctor has a value (FR-9). */
export function isRowEntered(row: TreatmentRow): boolean {
  return (
    row.treatmentTypeId !== "" ||
    row.tooth.trim() !== "" ||
    row.procedure.trim() !== "" ||
    row.notes.trim() !== "" ||
    row.fee !== null ||
    row.discount !== null ||
    row.noCharge
  );
}

export function enteredRows(rows: TreatmentRow[]): TreatmentRow[] {
  return rows.filter(isRowEntered);
}

/** What a row's fee comes to after its discount; 0 without a fee. */
export function rowTotal(row: TreatmentRow): number {
  return row.fee === null || row.noCharge ? 0 : Math.max(0, row.fee - (row.discount ?? 0));
}

export interface Bill {
  debtBefore: number;
  visitFees: number;
  /** debtBefore + visitFees; below 0 for a credit. */
  due: number;
  /** Whether the visit adds any fee: then a payment choice is required (FR-15). */
  hasFees: boolean;
}

export function billOf(debtBefore: number, rows: TreatmentRow[]): Bill {
  const charged = enteredRows(rows).filter((row) => row.fee !== null && !row.noCharge);
  const visitFees = charged.reduce((sum, row) => sum + rowTotal(row), 0);
  return { debtBefore, visitFees, due: debtBefore + visitFees, hasFees: charged.length > 0 };
}

/** The choices offered (FR-14): "full" only while something is owed, "today's fees only" only over an older debt. */
export function paymentChoices(bill: Bill): PaymentChoice[] {
  const choices: PaymentChoice[] = [];
  if (bill.due > MONEY_EPSILON) choices.push("full");
  if (bill.debtBefore > MONEY_EPSILON && bill.visitFees > MONEY_EPSILON) choices.push("todayOnly");
  choices.push("none", "other");
  return choices;
}

/** The amount the choice pays now; null for none (or an "other" amount not typed yet). */
export function paymentAmount(payment: PaymentState, bill: Bill): number | null {
  switch (payment.choice) {
    case "full":
      return bill.due > MONEY_EPSILON ? bill.due : null;
    case "todayOnly":
      return bill.visitFees > MONEY_EPSILON ? bill.visitFees : null;
    case "other":
      return payment.otherAmount;
    default:
      return null;
  }
}

/** How much of `amount` is above what is owed: an advance that needs its tick (FR-17). */
export function overpayment(amount: number | null, bill: Bill): number {
  if (amount === null) return 0;
  const extra = amount - Math.max(bill.due, 0);
  return extra > MONEY_EPSILON ? extra : 0;
}

/** Latin digits for Persian and Arabic-Indic ones. */
export function latinDigits(text: string): string {
  return text.replace(/[۰-۹]/g, (d) => String(d.charCodeAt(0) - 0x06f0)).replace(/[٠-٩]/g, (d) => String(d.charCodeAt(0) - 0x0660));
}

/**
 * The tooth field as stored: FDI codes in order ("11,12"), "" when empty, or null when it is not FDI.
 * Persian digits, the Persian comma and spaces are accepted.
 */
export function normalizeTooth(text: string): string | null {
  const latin = latinDigits(text).replace(/[،؛;\s]+/g, ",").replace(/^,+|,+$/g, "");
  const teeth = parseTeeth(latin);
  return teeth === null ? null : formatTeeth(teeth);
}

const TYPED_TIME = /^(\d{1,2})[:.٫](\d{2})$|^(\d{1,2})(\d{2})$/;
const HOURS_PER_DAY = 24;
const MINUTES_PER_HOUR = 60;

/**
 * A time typed on the 24-hour clock as "HH:MM": "17:30", "1730", "7.30" or "۱۷:۳۰"; "" when empty, null when
 * it is not a time of day (F1: the native time field shows AM/PM in WebView2).
 */
export function parseTimeOfDay(text: string): string | null {
  const typed = latinDigits(text).replace(/\s/g, "");
  if (!typed) return "";
  const match = TYPED_TIME.exec(typed);
  if (!match) return null;
  const hours = Number(match[1] ?? match[3]);
  const minutes = Number(match[2] ?? match[4]);
  if (hours >= HOURS_PER_DAY || minutes >= MINUTES_PER_HOUR) return null;
  return `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}`;
}

/** Gregorian "YYYY-MM-DD" `days` after `iso`. */
export function addDays(iso: string, days: number): string {
  const [year, month, day] = iso.split("-").map(Number);
  const date = new Date(Date.UTC(year, month - 1, day) + days * DAY_MS);
  return date.toISOString().slice(0, 10);
}

/** An error key per field, by part of the page; empty when the page can be saved. */
export interface CloseoutErrors {
  rows: Record<number, Partial<Record<"treatmentTypeId" | "performedBy" | "performedOn" | "tooth" | "fee" | "discount", string>>>;
  payment: Partial<Record<"choice" | "amount" | "advance" | "reference" | "paidOn" | "paidTime", string>>;
  next: Partial<Record<"scheduledOn" | "scheduledTime", string>>;
}

const TIME = /^([01]\d|2[0-3]):[0-5]\d$/;
const REFERENCE = /^[A-Za-z0-9./-]*$/;
const REFERENCE_MAX = 64;

export function errorCount(errors: CloseoutErrors): number {
  const rows = Object.values(errors.rows).reduce((sum, row) => sum + Object.keys(row).length, 0);
  return rows + Object.keys(errors.payment).length + Object.keys(errors.next).length;
}

/**
 * The checks of the page before saving (AC-18, AC-24, AC-25, AC-29, AC-34, AC-35, AC-38, AC-45, AC-46).
 * `toMillis` turns a day and "HH:MM" into unix milliseconds.
 */
export function validate(
  state: CloseoutState,
  access: CloseoutAccess,
  bill: Bill,
  now: number,
  toMillis: (iso: string, hhmm: string) => number,
): CloseoutErrors {
  const errors: CloseoutErrors = { rows: {}, payment: {}, next: {} };
  if (access.treatments) {
    state.rows.forEach((row, index) => {
      if (!isRowEntered(row)) return;
      const rowErrors: CloseoutErrors["rows"][number] = {};
      if (!row.treatmentTypeId) rowErrors.treatmentTypeId = "treatments.errors.typeRequired";
      if (!row.performedBy) rowErrors.performedBy = "treatments.errors.performerRequired";
      if (!row.performedOn) rowErrors.performedOn = "treatments.errors.invalidDate";
      if (normalizeTooth(row.tooth) === null) rowErrors.tooth = "visitCloseout.toothInvalid";
      if (access.finance) {
        if (row.fee === null && !row.noCharge) rowErrors.fee = "visitCloseout.feeOrNoCharge";
        else if (row.fee !== null && !row.noCharge && row.fee <= 0) rowErrors.fee = "treatments.errors.invalidFee";
        if (!row.noCharge && row.discount !== null && (row.discount <= 0 || row.fee === null || row.discount > row.fee)) {
          rowErrors.discount = "treatments.errors.invalidDiscount";
        }
      }
      if (Object.keys(rowErrors).length > 0) errors.rows[index] = rowErrors;
    });
  }
  if (access.finance) {
    const payment = state.payment;
    if (payment.choice === null && bill.hasFees) errors.payment.choice = "visitCloseout.pay.required";
    const amount = paymentAmount(payment, bill);
    if (payment.choice === "other" && (amount === null || amount <= 0)) errors.payment.amount = "payments.errors.invalidAmount";
    if (amount !== null && amount > 0) {
      if (overpayment(amount, bill) > 0 && !payment.advance) errors.payment.advance = "visitCloseout.pay.advanceRequired";
      const reference = latinDigits(payment.reference).replace(/\s/g, "");
      if (reference.length > REFERENCE_MAX || !REFERENCE.test(reference)) errors.payment.reference = "payments.errors.invalidReference";
      if (!payment.paidOn) errors.payment.paidOn = "payments.errors.invalidDate";
      if (!TIME.test(payment.paidTime)) errors.payment.paidTime = "visitCloseout.timeInvalid";
    }
  }
  if (access.appointments) {
    const { scheduledOn, scheduledTime } = state.next;
    if (scheduledOn === null) errors.next.scheduledOn = "visitCloseout.next.dateRequired";
    else if (scheduledOn && !scheduledTime) errors.next.scheduledTime = "visitCloseout.next.timeRequired";
    else if (!scheduledOn && scheduledTime) errors.next.scheduledOn = "visitCloseout.next.dateRequired";
    else if (scheduledOn && !TIME.test(scheduledTime)) errors.next.scheduledTime = "visitCloseout.timeInvalid";
    else if (scheduledOn && toMillis(scheduledOn, scheduledTime) < now - (now % 60_000)) {
      errors.next.scheduledTime = "appointments.errors.inPast";
    }
  }
  return errors;
}

/**
 * When the next appointment is, only once its day is picked and its time is a whole "HH:MM": a time still being
 * typed ("1") gives null, never an invalid date (QA BUG-01).
 */
export function nextAppointmentAt(next: NextAppointmentState, toMillis: (iso: string, hhmm: string) => number): number | null {
  if (!next.scheduledOn || !TIME.test(next.scheduledTime)) return null;
  const at = toMillis(next.scheduledOn, next.scheduledTime);
  return Number.isFinite(at) ? at : null;
}

/** Whether there is anything to save: an entered row, a payment, a next appointment or the done mark (AC-49, AC-76). */
export function hasContent(state: CloseoutState, access: CloseoutAccess, bill: Bill): boolean {
  return (
    (access.treatments && enteredRows(state.rows).length > 0) ||
    (access.finance && (paymentAmount(state.payment, bill) ?? 0) > 0) ||
    (access.appointments && !!state.next.scheduledOn) ||
    (access.markDone && state.markDone)
  );
}

/** The parts the user typed something into, beyond what the page filled in (FR-26). */
export function enteredParts(state: CloseoutState, access: CloseoutAccess): ("treatments" | "payment" | "next")[] {
  const parts: ("treatments" | "payment" | "next")[] = [];
  if (access.treatments && enteredRows(state.rows).length > 0) parts.push("treatments");
  if (access.finance && state.payment.choice !== null) parts.push("payment");
  if (access.appointments && (!!state.next.scheduledOn || !!state.next.scheduledTime)) parts.push("next");
  return parts;
}

/**
 * The request for Rust, from a state that passed `validate`. `performedAt` turns a row's day into the
 * treatment's time; `toMillis` a day and "HH:MM" into unix milliseconds.
 */
export function buildCloseoutInput(
  token: string,
  state: CloseoutState,
  access: CloseoutAccess,
  bill: Bill,
  performedAt: (iso: string) => number,
  toMillis: (iso: string, hhmm: string) => number,
): CloseoutInput {
  const treatments: CloseoutTreatmentInput[] = access.treatments
    ? enteredRows(state.rows).map((row) => ({
        performedBy: row.performedBy || null,
        performedAt: performedAt(row.performedOn!),
        treatmentTypeId: row.treatmentTypeId,
        tooth: normalizeTooth(row.tooth) ?? "",
        procedure: row.procedure.trim(),
        notes: row.notes.trim(),
        fee: access.finance && !row.noCharge && row.fee !== null ? { amount: row.fee, discount: row.discount ?? 0 } : null,
        noCharge: access.finance && row.noCharge,
      }))
    : [];
  const amount = access.finance ? paymentAmount(state.payment, bill) : null;
  const payment: CloseoutPaymentInput | null =
    amount !== null && amount > 0
      ? {
          amount,
          method: state.payment.method,
          paidAt: toMillis(state.payment.paidOn!, state.payment.paidTime),
          reference: state.payment.method === "cash" ? "" : latinDigits(state.payment.reference).replace(/\s/g, ""),
          notes: state.payment.notes.trim(),
          advance: state.payment.advance && overpayment(amount, bill) > 0,
        }
      : null;
  const { doctorId } = state.next;
  const scheduledAt = access.appointments ? nextAppointmentAt(state.next, toMillis) : null;
  return {
    token,
    treatments,
    payment,
    nextAppointment:
      scheduledAt !== null ? { doctorId: doctorId === NO_DOCTOR ? null : doctorId, scheduledAt } : null,
    markAppointmentDone: access.markDone && state.markDone,
  };
}

/**
 * A pre-filled close-out (FR-28), for the AI assistant later: only fills fields. Whatever it says, the
 * token, "no charge", the payment choice, the advance tick and the appointment to mark done are not taken
 * from it (RC-8, AC-90).
 */
export interface CloseoutDraft {
  treatments?: Partial<Pick<TreatmentRow, "performedOn" | "performedBy" | "treatmentTypeId" | "tooth" | "procedure" | "notes" | "fee" | "discount">>[];
  payment?: Partial<Pick<PaymentState, "otherAmount" | "method" | "reference" | "notes">>;
  next?: Partial<NextAppointmentState>;
}

/** `state` with `draft`'s fields filled in, and nothing else of it. */
export function applyDraft(state: CloseoutState, draft: CloseoutDraft, nextKey: () => number): CloseoutState {
  const template = state.rows[0];
  const rows = (draft.treatments ?? []).slice(0, MAX_CLOSEOUT_TREATMENTS).map((row) => ({
    ...emptyRow(nextKey(), row.performedOn ?? template.performedOn ?? "", row.performedBy ?? template.performedBy),
    treatmentTypeId: row.treatmentTypeId ?? "",
    tooth: row.tooth ?? "",
    procedure: row.procedure ?? "",
    notes: row.notes ?? "",
    fee: row.fee ?? null,
    discount: row.discount ?? null,
  }));
  return {
    rows: rows.length > 0 ? rows : state.rows,
    payment: {
      ...state.payment,
      otherAmount: draft.payment?.otherAmount ?? state.payment.otherAmount,
      method: draft.payment?.method ?? state.payment.method,
      reference: draft.payment?.reference ?? state.payment.reference,
      notes: draft.payment?.notes ?? state.payment.notes,
    },
    next: {
      scheduledOn: draft.next?.scheduledOn ?? state.next.scheduledOn,
      scheduledTime: draft.next?.scheduledTime ?? state.next.scheduledTime,
      doctorId: draft.next?.doctorId ?? state.next.doctorId,
    },
    markDone: state.markDone,
  };
}

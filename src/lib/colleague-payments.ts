import { invoke } from "@tauri-apps/api/core";
import type { PaymentMethod } from "@/lib/payments";

/**
 * What the clinic paid its colleagues (src-tauri/src/colleague_payments.rs):
 * salaries, advances, bonuses, doctors' shares and more. Financial data: stored on
 * this computer only, never sent to the server. A role sees everyone's payments,
 * or only the user's own, and records them with its own permissions.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** What a payment was for (KINDS in src-tauri/src/colleague_payments.rs). */
export const COLLEAGUE_PAYMENT_KINDS = ["salary", "advance", "bonus", "share", "other"] as const;
export type ColleaguePaymentKind = (typeof COLLEAGUE_PAYMENT_KINDS)[number];

export interface ColleaguePaymentInput {
  /** Local user id of who was paid. */
  userId: string;
  kind: ColleaguePaymentKind;
  /** Stored amount (src/i18n/currency.ts), always positive. */
  amount: number;
  method: PaymentMethod;
  /** Unix milliseconds. */
  paidAt: number;
  reference: string;
  notes: string;
}

export interface ColleaguePayment extends ColleaguePaymentInput {
  id: string;
  /** Local user id of who recorded it. */
  recordedBy: string;
  createdAt: number;
  updatedAt: number;
}

/** What one colleague was paid in the period. */
export interface ColleagueTotal {
  userId: string;
  total: number;
  count: number;
}

export interface ColleaguePaymentList {
  /** Newest first. */
  payments: ColleaguePayment[];
  /** Each colleague paid, the most paid first. */
  totals: ColleagueTotal[];
  total: number;
}

/** Payments in [from, to) (unix milliseconds) to `userId`, or to everyone the user may see. */
export function listColleaguePayments(from: number, to: number, userId?: string): Promise<ColleaguePaymentList> {
  return invoke<ColleaguePaymentList>("list_colleague_payments", { filter: { userId: userId ?? null, from, to } });
}

export function saveColleaguePayment(payment: ColleaguePaymentInput, id?: string): Promise<ColleaguePayment> {
  return invoke<ColleaguePayment>("save_colleague_payment", { id: id ?? null, payment });
}

export function deleteColleaguePayment(id: string): Promise<void> {
  return invoke("delete_colleague_payment", { id });
}

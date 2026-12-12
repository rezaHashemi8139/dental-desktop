import { invoke } from "@tauri-apps/api/core";

/**
 * What a patient owes: an optional fee for each treatment, less an optional
 * discount, set in the treatment dialog (saveTreatment in src/lib/patients.ts) and listed as their debts
 * (src-tauri/src/treatment_fees.rs). Financial data: stored on this computer
 * only, never sent to the server. Only whoever set a fee, or a manager, can
 * change or remove it.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** A fee as typed in the treatment dialog. */
export interface FeeInput {
  /** Stored amount (src/i18n/currency.ts) before the discount, always positive. */
  amount: number;
  /** Taken off `amount`; 0 for none, never more than it. */
  discount: number;
}

export interface TreatmentFee extends FeeInput {
  treatmentId: string;
  /** What is owed: amount − discount. */
  total: number;
  /** Local user id of who set it. */
  recordedBy: string;
  /** What it is for: the treatment's date (unix milliseconds), procedure, tooth and type (as in Treatment). */
  performedAt: number;
  procedure: string;
  tooth: string;
  treatmentTypeId: string | null;
  treatmentTypeName: string | null;
}

export interface TreatmentFeeList {
  /** Newest treatment first. */
  fees: TreatmentFee[];
  /** The sum of the fees' totals, discounts taken off. */
  total: number;
}

export function listTreatmentFees(patientId: string): Promise<TreatmentFeeList> {
  return invoke<TreatmentFeeList>("list_treatment_fees", { patientId });
}

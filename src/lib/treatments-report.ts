import { invoke } from "@tauri-apps/api/core";
import type { Treatment } from "@/lib/patients";

/**
 * The treatments report (src-tauri/src/treatments_report.rs): the treatments performed
 * in a period, each with its patient, its fee and what was received for it. Payments are
 * recorded for a patient, so Rust works out what was received for each treatment: the
 * patient's payments settle their treatments from the oldest to the newest. Financial
 * data: read from this computer only.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** Every optional field narrows the report. */
export interface TreatmentsReportFilter {
  /** Performed in [from, to), unix milliseconds. */
  from: number;
  to: number;
  treatmentTypeId?: string;
  /** A LocalUser id. */
  performedBy?: string;
  /** From 1. */
  page: number;
  pageSize: number;
}

/** Stored amounts (src/i18n/currency.ts); all 0 for a treatment without a fee. */
export interface TreatmentAmounts {
  /** Before the discount. */
  fee: number;
  /** The fee's own, and the share of those given with payments. */
  discount: number;
  /** What is owed: fee − discount. */
  total: number;
  received: number;
  /** total − received. */
  remaining: number;
}

export interface TreatmentsReportRow
  extends Pick<Treatment, "performedAt" | "performedBy" | "procedure" | "tooth" | "treatmentTypeId" | "treatmentTypeName"> {
  treatmentId: string;
  patientId: string;
  /** Empty while the patient has not been synced to this computer yet. */
  patientName: string;
  amounts: TreatmentAmounts;
}

export interface TreatmentsReport {
  /** One page, newest first. */
  rows: TreatmentsReportRow[];
  pageSize: number;
  /** Over every page, like `patients` and `totals`. */
  treatments: number;
  patients: number;
  totals: TreatmentAmounts;
}

export function treatmentsReport(filter: TreatmentsReportFilter): Promise<TreatmentsReport> {
  return invoke<TreatmentsReport>("treatments_report", { filter });
}

import { invoke } from "@tauri-apps/api/core";
import { fromGregorian, localIsoDate, toGregorian, type Calendar } from "@/i18n/calendar";
import type { PaymentMethod } from "@/lib/payments";
import { calendarMonth, localMidnight } from "@/lib/work-hours";

/**
 * The clinic's financial summary (src-tauri/src/reports.rs): income, expenses, what
 * patients owe, and how busy the clinic was, over a month or a year of the calendar
 * in use, split into its days or months. Financial data: read from this computer only.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** The figures of a period, or of one of its days or months. Amounts are stored amounts (src/i18n/currency.ts). */
export interface ReportTotals {
  /** Payments received from patients. */
  received: number;
  /** Money paid back to patients. */
  refunded: number;
  /** Running costs and payments of suppliers' invoices. */
  expenses: number;
  /** Fees of the treatments performed, paid or not. */
  billed: number;
  treatments: number;
  appointments: number;
  /** Patients treated at the clinic for the first time. */
  newPatients: number;
}

export interface ProcedureTotal {
  procedure: string;
  count: number;
  billed: number;
}

export interface MethodTotal {
  method: PaymentMethod;
  total: number;
  count: number;
}

export interface FinancialReport {
  totals: ReportTotals;
  /** The period before, to compare with. */
  previous: ReportTotals;
  /** One per `ReportRange.edges` bucket, in order. */
  buckets: ReportTotals[];
  /** The most frequent first. */
  procedures: ProcedureTotal[];
  /** Payments received by method, the largest first. */
  methods: MethodTotal[];
  /** What patients owe the clinic now, over every period. */
  receivable: number;
}

/** A month split into its days, or a year into its months. */
export type ReportPeriod = "month" | "year";

export interface ReportRange {
  /** Unix milliseconds: where each day or month starts, then where the period ends. */
  edges: number[];
  /** Where the period before starts; it ends at `edges[0]`. */
  previousFrom: number;
}

/** Income: what patients paid less what was paid back to them. */
export function income(totals: ReportTotals): number {
  return totals.received - totals.refunded;
}

/** What is left of the income once the clinic's expenses are paid. */
export function profit(totals: ReportTotals): number {
  return income(totals) - totals.expenses;
}

/** The month or year of `calendar` that `anchor` falls in, split into days or months. */
export function reportRange(period: ReportPeriod, anchor: number, calendar: Calendar): ReportRange {
  return period === "month" ? monthRange(anchor, calendar) : yearRange(anchor, calendar);
}

function monthRange(anchor: number, calendar: Calendar): ReportRange {
  const month = calendarMonth(anchor, calendar);
  const edges: number[] = [];
  // Days, not 24 hours, apart: a day with a clock change is shorter or longer.
  for (const day = new Date(month.start); day.getTime() < month.end; day.setDate(day.getDate() + 1)) {
    edges.push(day.getTime());
  }
  edges.push(month.end);
  return { edges, previousFrom: calendarMonth(month.start - 1, calendar).start };
}

const MONTHS_IN_YEAR = 12;

function yearRange(anchor: number, calendar: Calendar): ReportRange {
  const { year } = fromGregorian(localIsoDate(anchor), calendar)!;
  const monthStart = (month: number, inYear = year) => localMidnight(toGregorian({ year: inYear, month, day: 1 }, calendar)!);
  const edges = Array.from({ length: MONTHS_IN_YEAR }, (_, index) => monthStart(index + 1));
  edges.push(monthStart(1, year + 1));
  return { edges, previousFrom: monthStart(1, year - 1) };
}

export function financialReport(range: ReportRange): Promise<FinancialReport> {
  return invoke<FinancialReport>("financial_report", { edges: range.edges, previousFrom: range.previousFrom });
}

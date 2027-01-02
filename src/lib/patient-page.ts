import type { AlertSeverity } from "@/lib/medical-alerts";
import type { Payment } from "@/lib/payments";
import type { TreatmentFee } from "@/lib/treatment-fees";

/**
 * Rules of the patient page (src/pages/patient-page.tsx) that need no React:
 * the order of its work sections, which alert titles may be cut, how the closed
 * alerts row is fitted, and the patient's financial entries as one list.
 * Kept free of runtime imports so `node --test` can run them with Node alone.
 */

/** Rows per page of the patient page's lists until the user picks another number (D-015); shorter lists show no pager. */
export const PATIENT_PAGE_SIZE = 5;

/** From this page width (in rem) the work sections stand in two columns (D-022). */
export const TWO_COLUMNS_FROM_REM = 55;

/** A warning title up to this many characters is never shortened in the closed alerts row (D-034). */
export const WARNING_FULL_TITLE = 40;

/** Age in full years on the day `today`; both are Gregorian "YYYY-MM-DD", whatever calendar is shown. */
export function ageInYears(birthDate: string, today: string): number {
  const years = Number(today.slice(0, 4)) - Number(birthDate.slice(0, 4));
  return today.slice(5) < birthDate.slice(5) ? years - 1 : years;
}

export type WorkSection = "appointments" | "treatments" | "finance";

/** Which work sections the role may see, and what decides their order. */
export interface WorkAccess {
  appointments: boolean;
  treatments: boolean;
  finance: boolean;
  /** `finance.record`: the desk comes first, so do appointments. */
  financeRecord: boolean;
  /** `treatments.create`: the role treats, so treatments come before finance in one column. */
  treatmentsCreate: boolean;
}

/**
 * The work sections in columns, start column first (AC-73). Two columns: appointments and
 * treatments in the start column, finance alone in the end column; without finance each
 * section is its own column. One column: the role's priority order. Sections the role may
 * not see are left out, and so are empty columns.
 */
export function workColumns(access: WorkAccess, wide: boolean): WorkSection[][] {
  const visible = (sections: WorkSection[]) => sections.filter((section) => access[section]);
  const start = visible(access.financeRecord ? ["appointments", "treatments"] : ["treatments", "appointments"]);
  if (!wide) {
    const order: WorkSection[] =
      access.financeRecord && !access.treatmentsCreate
        ? ["appointments", "finance", "treatments"]
        : [...start, "finance"];
    const column = visible(order);
    return column.length ? [column] : [];
  }
  const columns = access.finance ? [start, ["finance" as const]] : start.map((section) => [section]);
  return columns.filter((column) => column.length > 0);
}

/** Whether a page this wide (px) shows two columns, with the root font size in px. */
export function isWideLayout(width: number, rootFontSize: number): boolean {
  return width >= TWO_COLUMNS_FROM_REM * rootFontSize;
}

/** Room the closed alerts row needs beside the medical card's title and buttons; with less it takes a row of its own. */
export const CHIPS_BESIDE_TITLE_MIN_REM = 28;

/** Widths (px) of the medical card's header, its title, its buttons (blood type, "new alert") and the gap between them. */
export interface MedicalHeaderWidths {
  header: number;
  title: number;
  actions: number;
  gap: number;
}

/**
 * Whether the closed alerts row may sit between the medical card's title and buttons (D-031, BUG-002): only when the
 * room left there is wide enough to keep it a thin row, whatever the language's title and button lengths.
 */
export function chipsFitBesideTitle(widths: MedicalHeaderWidths, rootFontSize: number): boolean {
  const room = widths.header - widths.title - widths.actions - 2 * widths.gap;
  return room >= CHIPS_BESIDE_TITLE_MIN_REM * rootFontSize;
}

/** Whether a closed alert chip may end its title in "…": never critical, warnings only past 40 characters (D-034, D-035). */
export function mayShortenTitle(severity: AlertSeverity, title: string): boolean {
  if (severity === "critical") return false;
  if (severity === "warning") return [...title].length > WARNING_FULL_TITLE;
  return true;
}

/** Widths (px) of the closed alerts row's parts, as measured. */
export interface ChipWidths {
  /** Critical and warning chips, in order: always shown. */
  fixed: number[];
  /** Info chips, in order: the last ones fold into "+N" when the row is full. */
  info: number[];
  /** The "+N" chip. */
  more: number;
  /** The medical notes badge with its label and as its icon alone; 0 when the patient has no notes. */
  notesFull: number;
  notesCompact: number;
  /** Width of the row. */
  available: number;
  /** Space between chips. */
  gap: number;
}

export interface ChipFit {
  /** How many info chips are shown; the others are counted in "+N". */
  shownInfo: number;
  /** Whether the notes badge shows only its icon. */
  notesCompact: boolean;
}

/** Number of lines a flex-wrap row needs for these widths. */
export function countLines(widths: number[], available: number, gap: number): number {
  // Measured sizes are fractional; half a pixel of slack keeps a chip that fits exactly on its line.
  const slack = 0.5;
  let lines = 0;
  let used = 0;
  for (const raw of widths) {
    const width = Math.min(raw, available);
    if (lines === 0 || used + gap + width > available + slack) {
      lines += 1;
      used = width;
    } else {
      used += gap + width;
    }
  }
  return lines;
}

/**
 * Fits the closed alerts row (AC-101, D-044): as few lines as the critical and warning chips need with
 * every info chip folded and the notes badge as its icon; within that, every chip with the notes badge in
 * full, else the notes badge shrinks to its icon first and then info chips fold into "+N", last first.
 * Critical and warning chips never fold. With only info alerts, at least one info chip stays (AC-3).
 */
export function fitChips(widths: ChipWidths): ChipFit {
  const { fixed, info, more, notesFull, notesCompact, available, gap } = widths;
  const fewestInfo = fixed.length === 0 ? Math.min(1, info.length) : 0;
  const lines = (shownInfo: number, compact: boolean) => {
    const row = [...fixed, ...info.slice(0, shownInfo)];
    if (shownInfo < info.length) row.push(more);
    const notes = compact ? notesCompact : notesFull;
    if (notes > 0) row.push(notes);
    return countLines(row, available, gap);
  };
  const fewest = lines(fewestInfo, true);
  if (lines(info.length, false) <= fewest) return { shownInfo: info.length, notesCompact: false };
  // Without notes there is no badge to shrink.
  const notesCompactFirst = notesFull > 0;
  for (let shownInfo = info.length; shownInfo > fewestInfo; shownInfo -= 1) {
    if (lines(shownInfo, notesCompactFirst) <= fewest) return { shownInfo, notesCompact: notesCompactFirst };
  }
  return { shownInfo: fewestInfo, notesCompact: notesCompactFirst };
}

/** One line of the patient's financial account: a treatment's fee, or a payment or refund. */
export type FinanceEntry =
  | { kind: "charge"; at: number; fee: TreatmentFee }
  | { kind: "payment" | "refund"; at: number; payment: Payment };

/** The local calendar day of a moment, as the time of its midnight. */
function localDay(at: number): number {
  return new Date(at).setHours(0, 0, 0, 0);
}

/**
 * Fees and payments as one list, newest date first, by the date each row shows: a charge by its treatment date,
 * a payment or refund by when it was paid, both as local calendar days. On the same date every payment and refund
 * comes before every charge, whatever time of day the treatment has stored (it is not shown); within each kind the
 * lists keep their own order (AC-62, PRODUCT-011).
 */
export function financeEntries(fees: TreatmentFee[], payments: Payment[]): FinanceEntry[] {
  const moves: FinanceEntry[] = payments.map((payment) => ({ kind: payment.kind, at: payment.paidAt, payment }));
  const charges: FinanceEntry[] = fees.map((fee) => ({ kind: "charge", at: fee.performedAt, fee }));
  // A stable sort by day alone keeps moves before charges and each list's own order within a day.
  return [...moves, ...charges].sort((a, b) => localDay(b.at) - localDay(a.at));
}

/** The page of a paged list to show: `page` clamped to the pages there are (counted from 1). */
export function clampPage(page: number, total: number, pageSize = PATIENT_PAGE_SIZE): number {
  const pages = Math.max(1, Math.ceil(total / pageSize));
  return Math.min(Math.max(1, page), pages);
}

/** The rows of page `page` (counted from 1). */
export function pageRows<T>(rows: T[], page: number, pageSize = PATIENT_PAGE_SIZE): T[] {
  return rows.slice((page - 1) * pageSize, page * pageSize);
}

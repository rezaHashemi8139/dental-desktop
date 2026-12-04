import { invoke } from "@tauri-apps/api/core";
import type { PaymentMethod } from "@/lib/payments";
import type { InvoiceSection, SupplierBalance } from "@/lib/invoices";

/**
 * The clinic's own expenses (src-tauri/src/expenses.rs): payments of recurring
 * expenses such as rent, general purchases and services, and the expenses
 * dashboard (src-tauri/src/expense_summary.rs). Financial data: stored on this
 * computer only, never sent to the server. Only whoever recorded an expense, or a
 * role that manages all of them, can change or delete it.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** expenses::SECTIONS in Rust. */
export const EXPENSE_SECTIONS = ["recurring", "purchase", "service"] as const;
export type ExpenseSection = (typeof EXPENSE_SECTIONS)[number];
/** The sections whose expenses can be put in the clinic's own categories. */
export type CategorySection = Exclude<ExpenseSection, "recurring">;

/** How often a recurring expense is due (expenses::INTERVAL_UNITS). */
export const INTERVAL_UNITS = ["day", "week", "month", "year"] as const;
export type IntervalUnit = (typeof INTERVAL_UNITS)[number];
/** Most units between two payments (MAX_INTERVAL_COUNT). */
export const RECURRING_INTERVAL_MAX = 999;

export interface ExpenseCategory {
  id: string;
  section: CategorySection;
  name: string;
}

export interface RecurringInput {
  name: string;
  /** The usual stored amount, suggested for each payment; 0 if it varies. */
  amount: number;
  intervalUnit: IntervalUnit;
  intervalCount: number;
  notes: string;
}

export interface Recurring extends RecurringInput {
  id: string;
  /** No longer paid: hidden from new payments, its history kept. */
  archived: boolean;
  /** Unix milliseconds; null if never paid. */
  lastPaidAt: number | null;
  paidTotal: number;
  paymentCount: number;
}

export interface ExpenseInput {
  section: ExpenseSection;
  /** Only for purchases and services. */
  categoryId: string | null;
  /** Required for recurring payments, and only for them. */
  recurringId: string | null;
  /** "" for a recurring payment: its recurring expense's name is used. */
  title: string;
  /** Stored amount (src/i18n/currency.ts), always positive. */
  amount: number;
  method: PaymentMethod;
  /** Unix milliseconds. */
  paidAt: number;
  reference: string;
  /** Who was paid, e.g. a repair shop; "" if not given. */
  payee: string;
  notes: string;
}

export interface Expense extends ExpenseInput {
  id: string;
  /** "" without a category. */
  categoryName: string;
  /** Local user id of who recorded it. */
  recordedBy: string;
  createdAt: number;
  updatedAt: number;
}

/** Every field narrows the list. */
export interface ExpenseFilter {
  section?: ExpenseSection;
  categoryId?: string;
  recurringId?: string;
  /** Paid at or after, unix milliseconds. */
  from?: number;
  /** Paid before, unix milliseconds. */
  to?: number;
  query?: string;
  /** From 1. */
  page?: number;
}

export interface ExpensePage {
  /** Newest first. */
  expenses: Expense[];
  /** Matching expenses on every page, and their sum. */
  total: number;
  sum: number;
  pageSize: number;
}

/** What was paid in one section, of expenses or of invoices. */
export interface SectionTotal {
  section: ExpenseSection | InvoiceSection;
  total: number;
  count: number;
}

/** An expense, or a payment of a supplier's invoice. */
export interface RecentPayment {
  id: string;
  section: ExpenseSection | InvoiceSection;
  /** The expense's title, or the supplier's name. */
  title: string;
  amount: number;
  method: PaymentMethod;
  paidAt: number;
  invoiceId: string | null;
  invoiceNumber: number | null;
}

export interface ExpenseSummary {
  /** Everything paid in the period. */
  total: number;
  /** Every section, even with nothing paid. */
  sections: SectionTotal[];
  /** What the clinic owes its suppliers now. */
  outstanding: number;
  owedSuppliers: SupplierBalance[];
  /** Newest first. */
  recent: RecentPayment[];
}

export function listExpenseCategories(): Promise<ExpenseCategory[]> {
  return invoke<ExpenseCategory[]>("list_expense_categories");
}

/** Makes a category in `section`, or renames one (`id`). */
export function saveExpenseCategory(section: CategorySection, name: string, id?: string): Promise<ExpenseCategory> {
  return invoke<ExpenseCategory>("save_expense_category", { id: id ?? null, section, name });
}

/** Refused while an expense is in it. */
export function deleteExpenseCategory(id: string): Promise<void> {
  return invoke("delete_expense_category", { id });
}

/** Those in use first, then by name. */
export function listRecurringExpenses(): Promise<Recurring[]> {
  return invoke<Recurring[]>("list_recurring_expenses");
}

export function saveRecurringExpense(recurring: RecurringInput, id?: string): Promise<Recurring> {
  return invoke<Recurring>("save_recurring_expense", { id: id ?? null, recurring });
}

export function setRecurringExpenseArchived(id: string, archived: boolean): Promise<Recurring> {
  return invoke<Recurring>("set_recurring_expense_archived", { id, archived });
}

export function listExpenses(filter: ExpenseFilter): Promise<ExpensePage> {
  return invoke<ExpensePage>("list_expenses", { filter: { query: "", page: 1, ...filter } });
}

export function saveExpense(expense: ExpenseInput, id?: string): Promise<Expense> {
  return invoke<Expense>("save_expense", { id: id ?? null, expense });
}

export function deleteExpense(id: string): Promise<void> {
  return invoke("delete_expense", { id });
}

/** What was paid in [from, to) (unix milliseconds), and what is owed to suppliers now. */
export function expenseSummary(from: number, to: number): Promise<ExpenseSummary> {
  return invoke<ExpenseSummary>("expense_summary", { from, to });
}

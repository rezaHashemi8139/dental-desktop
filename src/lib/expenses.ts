import { invoke } from "@tauri-apps/api/core";
import type { PaymentMethod } from "@/lib/payments";
import type { SupplierBalance } from "@/lib/invoices";

/**
 * The clinic's running costs (src-tauri/src/expenses.rs), such as rent, bills,
 * general purchases, repairs and services, and the expenses dashboard (src-tauri/src/expense_summary.rs). Financial data: stored on this
 * computer only, never sent to the server. Only whoever recorded an expense, or a
 * role that manages all of them, can change or delete it.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/**
 * What the dashboard totals: running costs, payments of suppliers' invoices, and payments
 * to colleagues for roles that see them all (expense_summary.rs).
 */
export type ExpenseSection = "running" | "invoices" | "colleagues";

export interface ExpenseCategory {
  id: string;
  name: string;
}

export interface ExpenseInput {
  categoryId: string | null;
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
  categoryId?: string;
  /** Paid at or after, unix milliseconds. */
  from?: number;
  /** Paid before, unix milliseconds. */
  to?: number;
  query?: string;
  /** From 1. */
  page?: number;
  pageSize?: number;
}

export interface ExpensePage {
  /** Newest first. */
  expenses: Expense[];
  /** Matching expenses on every page, and their sum. */
  total: number;
  sum: number;
  pageSize: number;
}

/** What was paid in one section. */
export interface SectionTotal {
  section: ExpenseSection;
  total: number;
  count: number;
}

/** An expense, a payment of a supplier's invoice, or a payment to a colleague. */
export interface RecentPayment {
  id: string;
  section: ExpenseSection;
  /** The expense's title, the supplier's name, or the colleague's. */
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
  /** Running costs, invoices, then colleagues when shown, even with nothing paid. */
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

/** Makes a category, or renames one (`id`). */
export function saveExpenseCategory(name: string, id?: string): Promise<ExpenseCategory> {
  return invoke<ExpenseCategory>("save_expense_category", { id: id ?? null, name });
}

/** Refused while an expense is in it. */
export function deleteExpenseCategory(id: string): Promise<void> {
  return invoke("delete_expense_category", { id });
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

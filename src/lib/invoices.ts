import { invoke } from "@tauri-apps/api/core";
import type { PaymentMethod } from "@/lib/payments";

/**
 * Suppliers' invoices (src-tauri/src/invoices.rs): medical supplies bought and
 * work done outside the clinic, such as by labs, each with items and any number of payments.
 * Totals are always computed by Rust from the items and payments; nothing here is
 * trusted. Financial data: stored on this computer only, never sent to the server.
 * Every change is kept in the invoice's log.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

export type InvoiceStatus = "canceled" | "unpaid" | "partial" | "paid" | "overpaid";

/** Longest item name and unit (MAX_NAME_CHARS, MAX_UNIT_CHARS in invoices.rs). */
export const ITEM_NAME_MAX = 200;
export const ITEM_UNIT_MAX = 30;
/** Most items on one invoice (MAX_ITEMS). */
export const INVOICE_ITEMS_MAX = 200;
/** Largest quantity of an item (MAX_QUANTITY). */
export const ITEM_QUANTITY_MAX = 1e9;

export interface ItemInput {
  name: string;
  /** E.g. piece, box, kg; "" if not given. */
  unit: string;
  quantity: number;
  /** Stored amount (src/i18n/currency.ts); 0 for something free. */
  unitPrice: number;
}

export interface Item extends ItemInput {
  id: string;
  total: number;
}

export interface InvoiceInput {
  supplierId: string;
  /** Unix milliseconds. */
  issuedAt: number;
  notes: string;
  items: ItemInput[];
  /** Stored amount taken off the items' total; 0 for none, never more than it. */
  discount: number;
}

export interface Invoice {
  id: string;
  number: number;
  supplierId: string;
  supplierName: string;
  issuedAt: number;
  notes: string;
  canceledAt: number | null;
  /** The sum of its items' totals. */
  subtotal: number;
  discount: number;
  /** What is owed for it: subtotal − discount. */
  total: number;
  paid: number;
  /** total − paid (−paid once canceled); below 0 when overpaid. */
  remaining: number;
  status: InvoiceStatus;
  recordedBy: string;
  createdAt: number;
  updatedAt: number;
}

export interface InvoicePaymentInput {
  invoiceId: string;
  /** Stored amount, always positive. */
  amount: number;
  method: PaymentMethod;
  /** Unix milliseconds. */
  paidAt: number;
  reference: string;
  /** What it was for. */
  notes: string;
}

export interface InvoicePayment extends InvoicePaymentInput {
  id: string;
  recordedBy: string;
  createdAt: number;
  updatedAt: number;
}

export interface InvoiceLogEntry {
  entity: "invoice" | "payment";
  entityId: string;
  action: "create" | "update" | "cancel" | "delete";
  recordedBy: string;
  recordedAt: number;
}

export interface InvoiceDetails {
  invoice: Invoice;
  items: Item[];
  /** Newest first. */
  payments: InvoicePayment[];
  /** Newest first. */
  log: InvoiceLogEntry[];
}

/** Every field narrows the list. */
export interface InvoiceFilter {
  supplierId?: string;
  /** Only those not canceled with something still owed. */
  openOnly?: boolean;
  /** In the supplier's name or notes, or the invoice number. */
  query?: string;
  /** From 1. */
  page?: number;
  pageSize?: number;
}

export interface InvoicePage {
  /** Newest first. */
  invoices: Invoice[];
  total: number;
  pageSize: number;
}

/** What the clinic owes a supplier over its invoices that are not canceled. */
export interface SupplierBalance {
  supplierId: string;
  supplierName: string;
  invoiceCount: number;
  /** The totals of its invoices, discounts taken off. */
  invoiced: number;
  paid: number;
  /** Below 0 when the supplier was paid more. */
  outstanding: number;
}

/** An item's total as Rust computes it (round_money in invoices.rs), for showing while typing. */
export function itemTotal(quantity: number, unitPrice: number): number {
  return Math.round(quantity * unitPrice * 100) / 100;
}

export function listInvoices(filter: InvoiceFilter): Promise<InvoicePage> {
  return invoke<InvoicePage>("list_invoices", { filter: { query: "", page: 1, openOnly: false, ...filter } });
}

export function invoiceDetails(id: string): Promise<InvoiceDetails> {
  return invoke<InvoiceDetails>("invoice_details", { id });
}

/** Records an invoice with the next number, or changes one (`id`), replacing its items. */
export function saveInvoice(invoice: InvoiceInput, id?: string): Promise<Invoice> {
  return invoke<Invoice>("save_invoice", { id: id ?? null, invoice });
}

/** It no longer counts as owed; its payments and log stay. */
export function cancelInvoice(id: string): Promise<Invoice> {
  return invoke<Invoice>("cancel_invoice", { id });
}

/** Only an invoice without payments. */
export function deleteInvoice(id: string): Promise<void> {
  return invoke("delete_invoice", { id });
}

export function saveInvoicePayment(payment: InvoicePaymentInput, id?: string): Promise<InvoicePayment> {
  return invoke<InvoicePayment>("save_invoice_payment", { id: id ?? null, payment });
}

export function deleteInvoicePayment(id: string): Promise<void> {
  return invoke("delete_invoice_payment", { id });
}

/** Every supplier with invoices, the most owed first. */
export function supplierBalances(): Promise<SupplierBalance[]> {
  return invoke<SupplierBalance[]>("supplier_balances");
}

/** The units already written on invoice items, the most used first. */
export function invoiceUnits(): Promise<string[]> {
  return invoke<string[]>("invoice_units");
}

import { invoke } from "@tauri-apps/api/core";
import type { Province } from "@/auth/setup";
import type { RustMessage } from "@/i18n/message";
import type { SyncState } from "@/lib/patients";

/**
 * The clinic's suppliers and outside collaborators (src-tauri/src/suppliers.rs).
 * Their details (never anything financial) are synced and shared with every clinic
 * that uses the same supplier, so one another clinic added can be found on the
 * server and added instead of typed again. Deleting one, only possible without
 * invoices, removes it from the clinic's list only.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** suppliers::KINDS in Rust. */
export const SUPPLIER_KINDS = ["individual", "company", "workshop"] as const;
export type SupplierKind = (typeof SUPPLIER_KINDS)[number];

/** The server searches from this many characters (MIN_SEARCH_CHARS). */
export const SUPPLIER_SEARCH_MIN = 3;
/** Longest name and address (the server's limits). */
export const SUPPLIER_NAME_MAX = 200;
export const SUPPLIER_ADDRESS_MAX = 500;
/** suppliers::MAX_NOTES_CHARS in Rust. */
export const SUPPLIER_NOTES_MAX = 1000;

export interface SupplierInput {
  kind: SupplierKind;
  name: string;
  /** Typed in any common form; Rust stores "09…" or "". */
  mobile: string;
  /** With its area code; Rust stores 11 digits or "". */
  landline: string;
  address: string;
  /** From supplierCities(); 0 for none. */
  cityId: number;
}

interface SupplierDetails extends SupplierInput {
  id: string;
  /** "" if unknown. */
  cityName: string;
  provinceName: string;
  updatedAt: number;
}

export interface Supplier extends SupplierDetails {
  /** The clinic's own notes: kept on this computer, never shared. */
  notes: string;
  syncState: SyncState;
  /** Why the server refused it. */
  rejection: RustMessage | null;
  /** The supplier the server says it duplicates. */
  existingId: string | null;
  createdAt: number;
}

/** A supplier on the server that is not in the clinic's list. */
export interface FoundSupplier extends SupplierDetails {
  sameCity: boolean;
  sameProvince: boolean;
}

export interface FoundPage {
  suppliers: FoundSupplier[];
  hasMore: boolean;
}

export interface SupplierPage {
  /** By name. */
  suppliers: Supplier[];
  total: number;
  pageSize: number;
}

/** Every supplier of the clinic whose name or phone contains `query`, by name, e.g. to pick one. */
export function listSuppliers(query: string): Promise<Supplier[]> {
  return invoke<Supplier[]>("list_suppliers", { query });
}

/** Page `page` (from 1), `pageSize` a page, of the clinic's suppliers whose name or phone contains `query`. */
export function supplierPage(query: string, page: number, pageSize: number): Promise<SupplierPage> {
  return invoke<SupplierPage>("supplier_page", { query, page, pageSize });
}

/** Adds a supplier typed here, or changes one (`id`); the next sync sends it. */
export function saveSupplier(supplier: SupplierInput & Pick<Supplier, "notes">, id?: string): Promise<Supplier> {
  return invoke<Supplier>("save_supplier", { id: id ?? null, supplier });
}

/** Refused while an invoice is in its name. */
export function deleteSupplier(id: string): Promise<void> {
  return invoke("delete_supplier", { id });
}

/** Provinces and cities, also offline once fetched (sort them with sortByName). */
export function supplierCities(): Promise<Province[]> {
  return invoke<Province[]>("supplier_cities");
}

/** Online only. Page `page` (from 1) of the suppliers other clinics added. */
export function searchSuppliers(query: string, page: number): Promise<FoundPage> {
  return invoke<FoundPage>("search_suppliers", { query, page });
}

/** As Rust takes a found supplier back. */
function foundInput(found: FoundSupplier) {
  const { id, kind, name, mobile, landline, address, cityId, updatedAt } = found;
  return { id, kind, name, mobile, landline, address, cityId, updatedAt };
}

export function addFoundSupplier(found: FoundSupplier): Promise<Supplier> {
  return invoke<Supplier>("add_found_supplier", { supplier: foundInput(found) });
}

/** The supplier the server says the refused supplier `id` duplicates. */
export function findExistingSupplier(id: string): Promise<FoundSupplier> {
  return invoke<FoundSupplier>("find_existing_supplier", { id });
}

/** Uses `existing` instead of the refused supplier `id`: its invoices move there. */
export function replaceWithExistingSupplier(id: string, existing: FoundSupplier): Promise<Supplier> {
  return invoke<Supplier>("use_existing_supplier", { id, existing: foundInput(existing) });
}

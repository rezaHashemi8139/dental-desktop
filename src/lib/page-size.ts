import { useSyncExternalStore } from "react";
import { PATIENT_PAGE_SIZE } from "@/lib/patient-page";
import { rememberForUser, userPreference } from "@/lib/user-preferences";

/** The rows per page to pick from; Rust gives at most MAX_PAGE_SIZE (src-tauri/src/paging.rs). */
export const PAGE_SIZES = [5, 10, 20, 50, 100];

/** Every paged list, with its rows per page until the user picks another number. */
const DEFAULT_SIZES = {
  patients: 20,
  patientTreatments: PATIENT_PAGE_SIZE,
  patientFinance: PATIENT_PAGE_SIZE,
  otherClinics: PATIENT_PAGE_SIZE,
  expenses: 50,
  invoices: 50,
  suppliers: 20,
  treatmentsReport: 20,
};

export type PagedList = keyof typeof DEFAULT_SIZES;
type PageSizes = Record<PagedList, number>;

const STORAGE_KEY = "page-sizes";

let sizes: PageSizes = parse(readSaved()) ?? DEFAULT_SIZES;
const listeners = new Set<() => void>();

function readSaved(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    // Storage unavailable: use the defaults.
    return null;
  }
}

/** The saved sizes that are still offered, with the defaults for the others; null if `saved` is not valid. */
function parse(saved: string | null): PageSizes | null {
  if (!saved) return null;
  try {
    const picked = Object.entries(JSON.parse(saved) as Partial<PageSizes>).filter(
      ([list, size]) => list in DEFAULT_SIZES && PAGE_SIZES.includes(size),
    );
    return { ...DEFAULT_SIZES, ...Object.fromEntries(picked) };
  } catch {
    return null;
  }
}

function setSizes(next: PageSizes) {
  sizes = next;
  const saved = JSON.stringify(next);
  try {
    localStorage.setItem(STORAGE_KEY, saved);
  } catch {
    // Storage unavailable: the choice just won't be remembered.
  }
  rememberForUser(STORAGE_KEY, saved);
  listeners.forEach((listener) => listener());
}

// Each user has their own (src/lib/user-preferences.ts).
userPreference({
  key: STORAGE_KEY,
  current: () => JSON.stringify(sizes),
  apply: (saved) => {
    const next = parse(saved);
    if (!next) return false;
    setSizes(next);
    return true;
  },
});

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The rows per page of `list`, and a way to change them. */
export function usePageSize(list: PagedList) {
  const size = useSyncExternalStore(subscribe, () => sizes[list]);
  return [size, (next: number) => setSizes({ ...sizes, [list]: next })] as const;
}

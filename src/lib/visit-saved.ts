import type { Session } from "@/auth/session";

/**
 * The "visit saved" notice (src/components/visit-saved-toast.tsx), kept in memory only until it is closed,
 * times out, or the session locks, ends or changes user (SEC-F-021): it names a patient and amounts.
 */

/** What a saved visit's toast says: whose visit, and one line per part saved. */
export interface VisitSavedNotice {
  patientId: string;
  patientName: string;
  lines: string[];
}

let notice: VisitSavedNotice | null = null;
const listeners = new Set<() => void>();

function setNotice(next: VisitSavedNotice | null) {
  notice = next;
  listeners.forEach((listener) => listener());
}

export function subscribeVisitSaved(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function getVisitSaved(): VisitSavedNotice | null {
  return notice;
}

/** Shows the toast once the close-visit page has gone back to where it was opened from. */
export function showVisitSaved(next: VisitSavedNotice) {
  setNotice(next);
}

export function clearVisitSaved() {
  if (notice) setNotice(null);
}

/** Whether a notice may outlive a change from session `previous` to `next`: only for the same user, unlocked. */
export function keepsVisitSaved(previous: Session | null, next: Session | null): boolean {
  return !!previous && !!next && !next.locked && next.userId === previous.userId;
}

import { useSyncExternalStore } from "react";
import { rememberForUser, userPreference } from "@/lib/user-preferences";

/**
 * "open": always open beside the page. "collapsed": only icons, which open over the page while in use.
 * "auto": open while the window is wide enough, else collapsed.
 */
export type SidebarMode = "auto" | "open" | "collapsed";

export const SIDEBAR_MODES: SidebarMode[] = ["auto", "open", "collapsed"];

const STORAGE_KEY = "sidebar";
/** Tailwind's `lg`: narrower than this, the open sidebar leaves the page too little room. */
const wideQuery = window.matchMedia("(min-width: 64rem)");

let mode: SidebarMode = readSavedMode();
const listeners = new Set<() => void>();

function isMode(value: string | null): value is SidebarMode {
  return !!value && (SIDEBAR_MODES as string[]).includes(value);
}

function readSavedMode(): SidebarMode {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (isMode(saved)) return saved;
  } catch {
    // Storage unavailable: use the default.
  }
  return "auto";
}

// Each user has their own (src/lib/user-preferences.ts).
userPreference({
  key: STORAGE_KEY,
  current: () => mode,
  apply: (saved) => {
    if (!isMode(saved)) return false;
    setMode(saved);
    return true;
  },
});

function setMode(next: SidebarMode) {
  mode = next;
  try {
    localStorage.setItem(STORAGE_KEY, next);
  } catch {
    // Storage unavailable: the choice just won't be remembered.
  }
  rememberForUser(STORAGE_KEY, next);
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  wideQuery.addEventListener("change", listener);
  return () => {
    listeners.delete(listener);
    wideQuery.removeEventListener("change", listener);
  };
}

function isOpen(): boolean {
  return mode === "open" || (mode === "auto" && wideQuery.matches);
}

/** The chosen mode, whether the sidebar is open beside the page now, and a way to change the mode. */
export function useSidebar() {
  return { mode: useSyncExternalStore(subscribe, () => mode), open: useSyncExternalStore(subscribe, isOpen), setMode };
}

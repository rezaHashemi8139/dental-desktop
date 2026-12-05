import { useSyncExternalStore } from "react";
import { rememberForUser, userPreference } from "@/lib/user-preferences";

/** Fonts for Persian/Arabic script, all with Persian digits (see index.css). */
export type Font = "vazirmatn" | "estedad" | "shabnam";

export const FONTS: Font[] = ["vazirmatn", "estedad", "shabnam"];

const STORAGE_KEY = "font";

let font: Font = readSavedFont();
const listeners = new Set<() => void>();

function isFont(value: string | null): value is Font {
  return !!value && (FONTS as string[]).includes(value);
}

function readSavedFont(): Font {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (isFont(saved)) return saved;
  } catch {
    // Storage unavailable: use the default.
  }
  return "vazirmatn";
}

// Each user has their own (src/lib/user-preferences.ts).
userPreference({
  key: STORAGE_KEY,
  current: () => font,
  apply: (saved) => {
    if (!isFont(saved)) return false;
    setFont(saved);
    return true;
  },
});

/** Sets the `data-font` attribute used by the CSS (see index.css). */
function applyToPage() {
  document.documentElement.dataset.font = font;
}

/** Applies the saved font. Call once before rendering to avoid a flash of the wrong font. */
export function initFont() {
  applyToPage();
}

export function setFont(next: Font) {
  font = next;
  try {
    localStorage.setItem(STORAGE_KEY, next);
  } catch {
    // Storage unavailable: the choice just won't be remembered.
  }
  rememberForUser(STORAGE_KEY, next);
  applyToPage();
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The chosen font and a way to change it. */
export function useFont() {
  return { font: useSyncExternalStore(subscribe, () => font), setFont };
}

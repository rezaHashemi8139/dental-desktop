import { useSyncExternalStore } from "react";
import { DEFAULT_OPENING, MAX_OPENING } from "@/lib/mouth/mouth-scene";
import { rememberForUser, userPreference } from "@/lib/user-preferences";

/** In percent. */
export const SOLID_GUM = 100;

/** How the 3D model of a mouth is shown, the same for every patient. */
interface MouthDisplay {
  /** How solid the gum is, in percent. */
  gum: number;
  /** In degrees. */
  opening: number;
  /** Whether the palate and the tongue are shown. */
  softTissue: boolean;
}

const DEFAULT_DISPLAY: MouthDisplay = { gum: SOLID_GUM, opening: DEFAULT_OPENING, softTissue: true };

const STORAGE_KEY = "mouth-display";

let display: MouthDisplay = parse(readSaved()) ?? DEFAULT_DISPLAY;
const listeners = new Set<() => void>();

function readSaved(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    // Storage unavailable: use the defaults.
    return null;
  }
}

function isBetween(value: unknown, min: number, max: number): boolean {
  return typeof value === "number" && value >= min && value <= max;
}

/** Null if `saved` is not valid. */
function parse(saved: string | null): MouthDisplay | null {
  if (!saved) return null;
  try {
    const { gum, opening, softTissue } = JSON.parse(saved) as MouthDisplay;
    const isValid = isBetween(gum, 0, SOLID_GUM) && isBetween(opening, 0, MAX_OPENING) && typeof softTissue === "boolean";
    return isValid ? { gum, opening, softTissue } : null;
  } catch {
    return null;
  }
}

function setDisplay(next: MouthDisplay) {
  display = next;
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
  current: () => JSON.stringify(display),
  apply: (saved) => {
    const next = parse(saved);
    if (!next) return false;
    setDisplay(next);
    return true;
  },
});

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** How the user has the model shown, and a way to change some of it. */
export function useMouthDisplay() {
  const current = useSyncExternalStore(subscribe, () => display);
  return [current, (change: Partial<MouthDisplay>) => setDisplay({ ...display, ...change })] as const;
}

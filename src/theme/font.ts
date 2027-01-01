import { useSyncExternalStore } from "react";
import { useLanguage } from "@/i18n/use-language";
import { rememberForUser, userPreference } from "@/lib/user-preferences";

/** Fonts for Persian/Arabic script, all with Persian digits (see index.css). */
export type Font = "vazirmatn" | "estedad" | "shabnam" | "nazanin" | "iranSans";

const FONTS: Font[] = ["vazirmatn", "estedad", "shabnam", "nazanin", "iranSans"];

/**
 * Fonts whose licence does not let the app bring them along: offered only on a computer that has
 * them. Their names in index.css.
 */
const INSTALLED_FONTS: Partial<Record<Font, string>> = { nazanin: "Installed Nazanin", iranSans: "Installed IRANSans" };

/** The script each font is drawn for, as Intl names it ("Arab": Persian/Arabic script). */
const FONT_SCRIPTS: Record<Font, string> = {
  vazirmatn: "Arab",
  estedad: "Arab",
  shabnam: "Arab",
  nazanin: "Arab",
  iranSans: "Arab",
};

const STORAGE_KEY = "font";

let font: Font = readSavedFont();
/** The fonts that can be used on this computer, in the order of `FONTS`. */
let available: Font[] = FONTS.filter((item) => !INSTALLED_FONTS[item]);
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
  void findInstalledFonts();
}

/** Adds the fonts this computer has to `available`. */
async function findInstalledFonts() {
  const installed = await Promise.all(
    FONTS.map(async (item) => {
      const name = INSTALLED_FONTS[item];
      // Loading a font that is missing fails.
      return !name || document.fonts.load(`1em "${name}"`).then((faces) => faces.length > 0, () => false);
    }),
  );
  available = FONTS.filter((_, index) => installed[index]);
  listeners.forEach((listener) => listener());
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

/** The fonts among `fonts` drawn for a script (`Language.script`). */
function fontsFor(script: string | undefined, fonts: Font[]): Font[] {
  return fonts.filter((item) => FONT_SCRIPTS[item] === script);
}

/** The chosen font, the fonts that suit the current language, and a way to change it. */
export function useFont() {
  const { language } = useLanguage();
  const fonts = useSyncExternalStore(subscribe, () => available);
  return { font: useSyncExternalStore(subscribe, () => font), fonts: fontsFor(language.script, fonts), setFont };
}

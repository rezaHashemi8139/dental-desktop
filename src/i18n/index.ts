import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import { getConnectivity, subscribeConnectivity } from "@/auth/connectivity";
import { rememberForUser, userPreference } from "@/lib/user-preferences";

/**
 * Multi-language setup.
 *
 * A language is one JSON file that describes itself in its `_meta` section
 * (code, full name, abbreviation, text direction, version). Languages come from
 * two places:
 * - built-in: every file in `src/locales` (only Persian), bundled into the app.
 *   Removing one only hides it (saved on this computer); its text stays loaded as
 *   the fallback and it can be added back without a download;
 * - installed: downloaded from the dental server (English, German, ...) and saved
 *   by the Rust side (see `src-tauri/src/languages.rs`). These can be removed again.
 * The language in use can never be removed.
 * See `src/locales/README.md`.
 */

export type TextDirection = "ltr" | "rtl";
export type LanguageSource = "builtin" | "installed";

export interface Language {
  /** Language code, e.g. "fa". */
  code: string;
  /** Full name in the language itself, e.g. "English". */
  name: string;
  /** Short label, e.g. "FA". */
  abbr: string;
  dir: TextDirection;
  /**
   * The script it is written in, as Intl names it: "Arab" for fa, azb (Iranian Azerbaijani)
   * and lrc (Luri), "Latn" for en and de; undefined for a code Intl does not know.
   */
  script?: string;
  version: number;
  source: LanguageSource;
  /** The language's own currency (`_meta.currency`); see src/i18n/currency.ts. */
  currency: LanguageCurrency;
}

export interface LanguageCurrency {
  /** ISO 4217 code, or "IRT" for Toman. */
  default: string;
  /** Whether the currency is used with small change (cents); undefined: the currency's usual decimals. */
  minorUnit?: boolean;
}

interface LanguageMeta {
  code?: string;
  name?: string;
  abbr?: string;
  dir?: string;
  version?: number;
  currency?: { default?: unknown; minorUnit?: unknown };
}
export type LanguageFile = { _meta?: LanguageMeta } & Record<string, unknown>;

/** Currency of a language file without a valid `_meta.currency`. */
const FALLBACK_CURRENCY = "USD";
const CURRENCY_ID = /^[A-Z]{3}$/;

/** Used on first launch, before the user has picked a language. */
const DEFAULT_LANGUAGE = "fa";
/** Used for any text missing from the selected language's file: the built-in language. */
const FALLBACK_LANGUAGE = "fa";
const STORAGE_KEY = "language";
const HIDDEN_STORAGE_KEY = "hiddenLanguages";
/** The app name in the current language, read by the splash in index.html before any script loads. */
const SPLASH_STORAGE_KEY = "splashTitle";
const NAMESPACE = "translation";

// ---------------------------------------------------------------------------
// Language list (a tiny store React subscribes to via useLanguage)

/** Every registered language, including removed built-in ones. */
let allLanguages: readonly Language[] = [];
/** Languages the user can pick: all except removed built-in ones. */
let languages: readonly Language[] = [];
/** Built-in languages the user removed. Their text stays loaded as the fallback. */
let hiddenLanguages: readonly Language[] = [];
let hiddenCodes: ReadonlySet<string> = readHiddenCodes();
const listeners = new Set<() => void>();

export function getLanguages(): readonly Language[] {
  return languages;
}

/** Removed built-in languages, which can be added back without a download. */
export function getHiddenLanguages(): readonly Language[] {
  return hiddenLanguages;
}

export function subscribeLanguages(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function setLanguages(next: readonly Language[]) {
  allLanguages = [...next].sort((a, b) => a.code.localeCompare(b.code));
  const isHidden = (language: Language) => language.source === "builtin" && hiddenCodes.has(language.code);
  languages = allLanguages.filter((language) => !isHidden(language));
  hiddenLanguages = allLanguages.filter(isHidden);
  listeners.forEach((listener) => listener());
}

function readHiddenCodes(): ReadonlySet<string> {
  try {
    const saved = JSON.parse(localStorage.getItem(HIDDEN_STORAGE_KEY) ?? "[]");
    if (Array.isArray(saved)) return new Set(saved.filter((code) => typeof code === "string"));
  } catch {
    // Storage unavailable or unreadable: nothing is hidden.
  }
  return new Set();
}

function setHiddenCodes(next: ReadonlySet<string>) {
  hiddenCodes = next;
  try {
    localStorage.setItem(HIDDEN_STORAGE_KEY, JSON.stringify([...next]));
  } catch {
    // Storage unavailable: the language just comes back on the next start.
  }
  setLanguages(allLanguages);
}

export function getLanguage(code: string | undefined): Language {
  return (
    languages.find((language) => language.code === code) ??
    languages.find((language) => language.code === FALLBACK_LANGUAGE) ??
    languages[0]
  );
}

function toLanguage(file: LanguageFile, fallbackCode: string, source: LanguageSource): Language {
  const meta = file._meta ?? {};
  const code = meta.code?.trim() || fallbackCode;
  return {
    code,
    name: meta.name?.trim() || code,
    abbr: meta.abbr?.trim() || code.toUpperCase(),
    dir: meta.dir === "rtl" ? "rtl" : "ltr",
    script: scriptOf(code),
    version: Number(meta.version) || 1,
    source,
    currency: toCurrency(meta.currency),
  };
}

function scriptOf(code: string): string | undefined {
  try {
    return new Intl.Locale(code).maximize().script;
  } catch {
    return undefined;
  }
}

/** Reads `_meta.currency`; an invalid code falls back to FALLBACK_CURRENCY, a non-boolean `minorUnit` is ignored. */
export function toCurrency(meta: LanguageMeta["currency"]): LanguageCurrency {
  const code = typeof meta?.default === "string" && CURRENCY_ID.test(meta.default) ? meta.default : FALLBACK_CURRENCY;
  return typeof meta?.minorUnit === "boolean" ? { default: code, minorUnit: meta.minorUnit } : { default: code };
}

/** Adds or replaces a language. Built-in languages are never replaced by downloads. */
function register(file: LanguageFile, fallbackCode: string, source: LanguageSource): Language | null {
  const language = toLanguage(file, fallbackCode, source);
  const existing = allLanguages.find((item) => item.code === language.code);
  if (existing?.source === "builtin") {
    if (source === "builtin") console.warn(`[i18n] Language "${language.code}" is defined twice, extra file skipped.`);
    return null;
  }

  // deep=false, overwrite=true: replace the whole language, e.g. after an update.
  if (i18n.hasResourceBundle(language.code, NAMESPACE)) i18n.removeResourceBundle(language.code, NAMESPACE);
  i18n.addResourceBundle(language.code, NAMESPACE, file, false, true);
  setLanguages([...allLanguages.filter((item) => item.code !== language.code), language]);
  // Replacing the bundle alone doesn't redraw anything: re-apply the language in use.
  if (language.code === i18n.resolvedLanguage) void i18n.changeLanguage(language.code);
  return language;
}

// ---------------------------------------------------------------------------
// Installing and removing downloaded languages

export interface CatalogEntry {
  code: string;
  name: string;
  abbr: string;
  dir: TextDirection;
  version: number;
}

/** Languages offered by the language server. Throws a `RustMessage` on failure. */
export function fetchLanguageCatalog(): Promise<CatalogEntry[]> {
  return invoke<CatalogEntry[]>("get_language_catalog");
}

/** Downloads (or updates) a language. Throws a `RustMessage` on failure. */
export async function installLanguage(code: string): Promise<void> {
  const file = await invoke<LanguageFile>("install_language", { code });
  register(file, code, "installed");
}

/** How often installed languages are checked for updates while the server stays reachable. */
const LANGUAGE_UPDATE_INTERVAL_MS = 60 * 60 * 1000;

/** The update run in progress, so runs never overlap. */
let updating: Promise<void> | null = null;

function updateInstalledLanguages(): Promise<void> {
  updating ??= downloadLanguageUpdates().finally(() => {
    updating = null;
  });
  return updating;
}

/**
 * Keeps installed languages up to date: checks each time the server becomes
 * reachable (at startup, and after every offline period), then every
 * LANGUAGE_UPDATE_INTERVAL_MS while it stays reachable.
 */
function watchLanguageUpdates(): void {
  let online = false;
  let lastRun = 0;
  const run = () => {
    lastRun = Date.now();
    void updateInstalledLanguages();
  };
  subscribeConnectivity(() => {
    const now = getConnectivity().state === "online";
    if (now && !online) run();
    online = now;
  });
  setInterval(() => {
    if (online && Date.now() - lastRun >= LANGUAGE_UPDATE_INTERVAL_MS) run();
  }, LANGUAGE_UPDATE_INTERVAL_MS);
}

/**
 * Downloads every installed language the server has a newer version of. A copy
 * downloaded before new text was added lacks those keys, so they would show in
 * the fallback language. Best effort: failed updates are only logged.
 */
async function downloadLanguageUpdates(): Promise<void> {
  let catalog: CatalogEntry[];
  try {
    catalog = await fetchLanguageCatalog();
  } catch (error) {
    console.warn("[i18n] Could not check for language updates:", error);
    return;
  }
  const outdated = allLanguages.filter(
    (language) =>
      language.source === "installed" &&
      catalog.some((entry) => entry.code === language.code && entry.version > language.version),
  );
  for (const language of outdated) {
    try {
      await installLanguage(language.code);
    } catch (error) {
      console.warn(`[i18n] Could not update language "${language.code}":`, error);
    }
  }
}

/**
 * Removes a language. A downloaded one is deleted; a built-in one is only hidden
 * (see `restoreLanguage`). The language in use cannot be removed.
 */
export async function removeLanguage(code: string): Promise<void> {
  const language = languages.find((item) => item.code === code);
  if (!language) return;
  if (language.code === i18n.resolvedLanguage) throw new Error(`The active language "${code}" cannot be removed.`);

  if (language.source === "builtin") {
    setHiddenCodes(new Set([...hiddenCodes, code]));
    return;
  }
  await invoke("remove_language", { code });
  i18n.removeResourceBundle(code, NAMESPACE);
  setLanguages(allLanguages.filter((item) => item.code !== code));
}

/** Adds back a removed built-in language. */
export function restoreLanguage(code: string): void {
  if (!hiddenCodes.has(code)) return;
  setHiddenCodes(new Set([...hiddenCodes].filter((item) => item !== code)));
}

// ---------------------------------------------------------------------------
// Startup

function readSavedLanguage(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

function applyLanguage(code: string) {
  const language = getLanguage(code);
  document.documentElement.lang = language.code;
  document.documentElement.dir = language.dir;
  // Read by index.css: the font and digits follow the script, not one language.
  if (language.script) document.documentElement.dataset.script = language.script;
  else delete document.documentElement.dataset.script;
  try {
    localStorage.setItem(STORAGE_KEY, language.code);
  } catch {
    // Storage unavailable: the choice just won't be remembered.
  }
  rememberForUser(STORAGE_KEY, language.code);
  updateSplashTitle(i18n.t("app.title"), language.dir);
}

/**
 * Shows the app name in the current language under the splash logo, and remembers it
 * so the next launch's splash (drawn before the languages load) uses it right away.
 */
function updateSplashTitle(title: string, dir: string) {
  const element = document.querySelector<HTMLElement>(".splash-title");
  if (element) {
    element.textContent = title;
    element.dir = dir;
  }
  try {
    localStorage.setItem(SPLASH_STORAGE_KEY, JSON.stringify({ title, dir }));
  } catch {
    // Storage unavailable: the next splash shows the default name.
  }
}

/** Loads all languages and selects the saved one. Call once before rendering. */
export async function initI18n(): Promise<void> {
  await i18n.use(initReactI18next).init({
    resources: {},
    fallbackLng: FALLBACK_LANGUAGE,
    interpolation: {
      // React already escapes rendered text.
      escapeValue: false,
    },
  });

  const builtIn = import.meta.glob<LanguageFile>("../locales/*.json", { eager: true, import: "default" });
  for (const [path, file] of Object.entries(builtIn)) {
    register(file, path.slice(path.lastIndexOf("/") + 1, -".json".length), "builtin");
  }

  try {
    const installed = await invoke<LanguageFile[]>("list_installed_languages");
    for (const file of installed) register(file, file._meta?.code ?? "", "installed");
  } catch (error) {
    // Not running inside Tauri (plain browser) or the folder is unreadable: built-in languages still work.
    console.warn("[i18n] Could not load installed languages:", error);
  }

  const saved = readSavedLanguage();
  const has = (code: string | null) => !!code && languages.some((language) => language.code === code);
  const initial = has(saved) ? saved! : has(DEFAULT_LANGUAGE) ? DEFAULT_LANGUAGE : (languages[0]?.code ?? FALLBACK_LANGUAGE);
  // E.g. Persian was removed and the downloaded language in use is gone: bring Persian back.
  if (!has(initial)) restoreLanguage(initial);

  i18n.on("languageChanged", applyLanguage);
  await i18n.changeLanguage(initial);

  // Each user has their own (src/lib/user-preferences.ts); one that was removed since is not applied.
  userPreference({
    key: STORAGE_KEY,
    current: () => getLanguage(i18n.resolvedLanguage).code,
    apply: (saved) => {
      if (!has(saved)) return false;
      void i18n.changeLanguage(saved);
      return true;
    },
  });

  // In the background: the app starts with the copies it has, updated text follows
  // as soon as the server is reachable.
  watchLanguageUpdates();
}

export default i18n;

import { useCallback, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { useSpellNumber } from "./number-words";
import { useLanguage } from "./use-language";

/**
 * Currencies for showing and entering money.
 *
 * Amounts are always stored, compared and sent to Rust and the server as plain
 * numbers. A currency only changes how such a number is shown and typed:
 * `fromStored` turns a stored number into the number the user sees, `toStored`
 * turns what the user typed back into a stored number. Nothing else should apply
 * `factor` by hand. Every currency has factor 1 except Toman: amounts are stored
 * in Rial, so the stored number 1,250,000 is "1,250,000 ریال" with Rial and
 * "125,000 تومان" with Toman, and typing 125,000 with Toman saves 1,250,000.
 *
 * Which currency is used: "auto" (the default) follows the language file's
 * `_meta.currency` (read in index.ts), e.g. Persian:
 *
 *   "currency": { "default": "IRT", "minorUnit": false }
 *
 * `minorUnit` says whether that currency is used with small change (cents);
 * left out, the currency's usual decimals apply. The user can pick a fixed
 * currency in Settings instead. There is no exchange rate: picking another
 * currency shows the same stored numbers in it.
 */

export interface Currency {
  /** "IRR", "IRT" (Toman, not an ISO code), "USD", ... */
  id: string;
  /** ISO 4217 code for Intl. Toman uses IRR. */
  iso: string;
  /** Stored units per shown unit: Rial 1, Toman 10. */
  factor: number;
  /** Most decimal places shown and accepted; 0 when the currency has no small change. */
  decimals: number;
  /**
   * Shown as "<amount> <translated name>" (`currency.<id>` in the language file)
   * instead of the Intl currency format, which has no Toman and puts "ریال" first.
   */
  named?: boolean;
}

/** Currencies that need more than Intl knows. Any other id is an ISO 4217 code with factor 1. */
const SPECIAL_CURRENCIES: Record<string, Omit<Currency, "id">> = {
  IRR: { iso: "IRR", factor: 1, decimals: 0, named: true },
  // 1 Toman = 10 Rial: one decimal is the Rial left over (15 Rial = 1.5 Toman).
  IRT: { iso: "IRR", factor: 10, decimals: 1, named: true },
};

/** Offered in Settings besides the language's own currency. */
export const CURRENCY_OPTIONS: readonly string[] = ["IRR", "IRT", "USD", "EUR", "GBP", "TRY", "AED"];

const cache = new Map<string, Currency>();

/**
 * The currency for an id. `minorUnit` false means no small change (0 decimals);
 * otherwise the currency's usual decimals (Intl's, e.g. USD 2, JPY 0).
 * Always the same object for the same arguments.
 */
export function currencyById(id: string, minorUnit?: boolean): Currency {
  const key = `${id}:${minorUnit}`;
  let currency = cache.get(key);
  if (!currency) {
    const base = SPECIAL_CURRENCIES[id] ?? { iso: id, factor: 1, decimals: intlDecimals(id) };
    currency = { id, ...base, decimals: minorUnit === false ? 0 : base.decimals };
    cache.set(key, currency);
  }
  return currency;
}

function intlDecimals(iso: string): number {
  try {
    return new Intl.NumberFormat("en", { style: "currency", currency: iso }).resolvedOptions().maximumFractionDigits ?? 2;
  } catch {
    return 2; // Not a well-formed code (index.ts already filters these).
  }
}

// ---------------------------------------------------------------------------
// Converting between stored and shown numbers

/** Removes floating-point noise, e.g. 1.1 * 10 = 11.000000000000002 → 11. */
function round(value: number, decimals: number): number {
  const scale = 10 ** Math.max(0, decimals);
  return Math.round(value * scale) / scale;
}

/** Decimal places of the stored number: Toman has 1 decimal × 10 → whole Rials. */
function storedDecimals(currency: Currency): number {
  return Math.max(0, currency.decimals - Math.round(Math.log10(currency.factor)));
}

/** Stored number → number shown in `currency`. */
export function fromStored(stored: number, currency: Currency): number {
  return round(stored / currency.factor, currency.decimals);
}

/** Number typed in `currency` → number to store. */
export function toStored(shown: number, currency: Currency): number {
  return round(round(shown, currency.decimals) * currency.factor, storedDecimals(currency));
}

/**
 * Reads a typed amount: accepts Persian and Arabic digits, thousands separators
 * and a decimal point as the language writes them ("1,250.5" in English,
 * "1.250,5" in German, "۱٬۲۵۰٫۵" in Persian), and also "," "٬" spaces as separators
 * and "." "٫" as decimal point where the language doesn't use "," as decimal point.
 * Empty → null, invalid → NaN.
 */
export function parseAmount(text: string, languageCode: string): number | null {
  const latin = toLatinAmount(text, languageCode);
  if (latin === "") return null;
  return /^-?(\d+\.?\d*|\.\d+)$/.test(latin) ? Number(latin) : NaN;
}

/**
 * Rewrites a typed amount with the language's digits, thousands separators and
 * decimal point, keeping a decimal point or fraction still being typed:
 * "1250000.5" → "۱٬۲۵۰٬۰۰۰٫۵" in Persian. Returns null when the text is not an
 * amount being typed or has more than `decimals` decimal places.
 */
export function formatAmountInput(text: string, languageCode: string, decimals: number): string | null {
  const match = /^(-?)(\d*)(\.?)(\d*)$/.exec(toLatinAmount(text, languageCode));
  if (!match) return null;
  const [, sign, whole, point, fraction] = match;
  if (fraction.length > decimals || (point && decimals === 0)) return null;
  const grouped = new Intl.NumberFormat(languageCode, { maximumFractionDigits: 0 });
  const plain = new Intl.NumberFormat(languageCode, { useGrouping: false });
  return (
    sign +
    (whole === "" ? "" : grouped.format(BigInt(whole))) +
    (point ? numberSymbols(languageCode).decimal : "") +
    [...fraction].map((digit) => plain.format(Number(digit))).join("")
  );
}

/**
 * A typed amount with Latin digits, "." as decimal point and no thousands separators,
 * e.g. "۱٬۲۵۰٫۵" → "1250.5". Characters that are not part of an amount are kept.
 */
export function toLatinAmount(text: string, languageCode: string): string {
  const { group, decimal } = numberSymbols(languageCode);
  const commaIsDecimal = decimal === ",";
  let latin = "";
  for (const char of text.replace(/[۰-۹٠-٩]/g, (d) => String(d.charCodeAt(0) & 0xf))) {
    if (/[\d-]/.test(char)) latin += char;
    else if (char === decimal || char === "٫" || (char === "." && !commaIsDecimal)) latin += ".";
    else if (char !== group && !/[\s,.٬،‎‏]/.test(char)) latin += char; // Left in, so it fails as invalid.
  }
  return latin;
}

/** Thousands separator and decimal point of a language: "," and "." in English, "٬" and "٫" in Persian. */
function numberSymbols(languageCode: string): { group: string; decimal: string } {
  const parts = new Intl.NumberFormat(languageCode).formatToParts(12345.6);
  return {
    group: parts.find((part) => part.type === "group")?.value ?? ",",
    decimal: parts.find((part) => part.type === "decimal")?.value ?? ".",
  };
}

// ---------------------------------------------------------------------------
// The choice for this computer, made by a manager in Settings (the same for every user)

/** "auto" follows the language; any other value is a fixed currency id. */
export type CurrencyChoice = "auto" | string;

const STORAGE_KEY = "currency";
const CURRENCY_ID = /^[A-Z]{3}$/;

let choice: CurrencyChoice = readSavedChoice();
const listeners = new Set<() => void>();

function readSavedChoice(): CurrencyChoice {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved && CURRENCY_ID.test(saved)) return saved;
  } catch {
    // Storage unavailable: use the default.
  }
  return "auto";
}

export function setCurrencyChoice(next: CurrencyChoice) {
  choice = next;
  try {
    localStorage.setItem(STORAGE_KEY, next);
  } catch {
    // Storage unavailable: the choice just won't be remembered.
  }
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The user's choice, the currency actually in use, the language's own, the ids to offer, and a setter. */
export function useCurrency() {
  const { language } = useLanguage();
  const current = useSyncExternalStore(subscribe, () => choice);
  const { default: languageId, minorUnit } = language.currency;
  // The language's `minorUnit` belongs to its own currency, also when the user picks that one by hand.
  const fromLanguage = currencyById(languageId, minorUnit);
  const currency = current === "auto" || current === languageId ? fromLanguage : currencyById(current);
  const options = CURRENCY_OPTIONS.includes(languageId) ? CURRENCY_OPTIONS : [languageId, ...CURRENCY_OPTIONS];
  return {
    choice: current,
    currency,
    /** The currency "auto" stands for in the current language. */
    languageCurrency: fromLanguage,
    options,
    setChoice: setCurrencyChoice,
  };
}

/** Display name of a currency id in the current language: "تومان", "US Dollar", ... */
export function useCurrencyName() {
  const { t } = useTranslation();
  const { language } = useLanguage();
  return useCallback(
    (id: string) => {
      if (SPECIAL_CURRENCIES[id]?.named) return t(`currency.${id as "IRR" | "IRT"}`);
      try {
        return new Intl.DisplayNames(language.code, { type: "currency" }).of(id) ?? id;
      } catch {
        return id;
      }
    },
    [t, language.code],
  );
}

// ---------------------------------------------------------------------------
// Showing amounts

/** Formats a shown number (not a stored one) without the currency, e.g. "۱۲۵٬۰۰۰". */
function formatNumber(languageCode: string, shown: number, currency: Currency): string {
  return new Intl.NumberFormat(languageCode, {
    minimumFractionDigits: 0,
    maximumFractionDigits: currency.decimals,
  }).format(shown);
}

/**
 * Formats stored amounts in the current language and currency, e.g.
 * `formatMoney(1250000)` → "۱۲۵٬۰۰۰ تومان" with Toman.
 */
export function useFormatMoney() {
  const { currency } = useCurrency();
  return useFormatIn(currency);
}

/**
 * The currency for amounts that are real Iranian rials whatever the currency setting,
 * e.g. subscription prices (src/lib/billing.ts): Toman or Rial as chosen, and Rial
 * when another currency is chosen, since there is no exchange rate.
 */
export function useRialCurrency(): Currency {
  const { currency } = useCurrency();
  return currency.id === "IRT" || currency.id === "IRR" ? currency : currencyById("IRR");
}

/** Formats real Iranian rials (`useRialCurrency`). */
export function useFormatRials() {
  return useFormatIn(useRialCurrency());
}

/** Formats stored amounts in `currency`, whatever the setting is. */
export function useFormatIn(currency: Currency) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  return useCallback(
    (stored: number) => {
      const shown = fromStored(stored, currency);
      if (currency.named) {
        return t("currency.amount", {
          amount: formatNumber(language.code, shown, currency),
          unit: t(`currency.${currency.id as "IRR" | "IRT"}`),
        });
      }
      return new Intl.NumberFormat(language.code, {
        style: "currency",
        currency: currency.iso,
        minimumFractionDigits: 0,
        maximumFractionDigits: currency.decimals,
      }).format(shown);
    },
    [t, language.code, currency],
  );
}

/** Short unit label for inputs: "تومان", "ریال", "$", "€". `other`: of this currency instead. */
export function useCurrencyUnit(other?: Currency): string {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { currency: chosen } = useCurrency();
  const currency = other ?? chosen;
  if (currency.named) return t(`currency.${currency.id as "IRR" | "IRT"}`);
  const part = new Intl.NumberFormat(language.code, { style: "currency", currency: currency.iso })
    .formatToParts(0)
    .find((item) => item.type === "currency");
  return part?.value ?? currency.iso;
}

/**
 * Formats stored amounts in words in the current language and currency, e.g.
 * 1250000 → "یک میلیون و دویست و پنجاه هزار تومان" with Toman. Null when too large to spell.
 * `other`: spelled in this currency instead.
 */
export function useMoneyInWords(other?: Currency) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { currency: chosen } = useCurrency();
  const currency = other ?? chosen;
  const spell = useSpellNumber();
  return useCallback(
    (stored: number): string | null => {
      const shown = fromStored(stored, currency);
      const amount = spell(shown, currency.decimals);
      if (amount === null) return null;
      const unit = currency.named
        ? t(`currency.${currency.id as "IRR" | "IRT"}`)
        : currencyNameFor(shown, currency, language.code);
      return t("currency.amount", { amount, unit });
    },
    [t, language.code, currency, spell],
  );
}

/** Intl's name of the currency as it reads after `shown` of it: "US dollars", "Euro". */
function currencyNameFor(shown: number, currency: Currency, languageCode: string): string {
  try {
    const part = new Intl.NumberFormat(languageCode, { style: "currency", currency: currency.iso, currencyDisplay: "name" })
      .formatToParts(shown)
      .find((item) => item.type === "currency");
    return part?.value ?? currency.iso;
  } catch {
    return currency.iso;
  }
}

/** A stored amount as editable text in `currency`, with grouping, e.g. "۱۲۵٬۰۰۰" for Toman in Persian. */
export function storedToInputText(stored: number | null, currency: Currency, languageCode: string): string {
  if (stored === null || !Number.isFinite(stored)) return "";
  return new Intl.NumberFormat(languageCode, {
    maximumFractionDigits: currency.decimals,
  }).format(fromStored(stored, currency));
}

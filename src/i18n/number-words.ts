import { useCallback } from "react";
import { useTranslation } from "react-i18next";

/**
 * Numbers in words, e.g. 1,250,000 → "one million two hundred fifty thousand".
 *
 * The words and the way they are joined come from the `numberWords` section of
 * the language file, so every language spells numbers its own way:
 * - `units` (1–19), `tens` (2–9 → 20–90) and `hundreds` (1–9 → 100–900) are whole words;
 * - `tensAndUnit` joins tens and a unit (21 → "twenty-one"); `tensAndOne` does the same
 *   for 1, for languages that change "one" there (German "einundzwanzig");
 * - `hundredsAndRest` joins hundreds and the rest below 100 (125 → "one hundred twenty-five");
 * - `scales` 1–4 are thousand, million, billion (10⁹) and trillion (10¹²): `one` is the
 *   word for exactly one of them, `other` puts `{{count}}` (in words) with it, and `join`
 *   goes between it and the smaller part that follows;
 * - `decimal` joins the whole part and the fraction, which is read digit by digit;
 * - `negative` wraps a number below zero.
 */

interface NumberWords {
  zero: string;
  units: Record<string, string>;
  tens: Record<string, string>;
  hundreds: Record<string, string>;
  tensAndUnit: string;
  tensAndOne: string;
  hundredsAndRest: string;
  scales: Record<string, { one: string; other: string; join: string }>;
  decimal: string;
  negative: string;
}

/** Largest whole part that can be spelled: 999 trillion. */
const MAX_WHOLE = 10 ** 15 - 1;

function fill(template: string, values: Record<string, string>): string {
  return template.replace(/\{\{\s*(\w+)\s*\}\}/g, (_, name: string) => values[name] ?? "");
}

function spellBelowHundred(n: number, words: NumberWords): string {
  if (n < 20) return words.units[n];
  const tens = words.tens[Math.floor(n / 10)];
  const unit = n % 10;
  if (unit === 0) return tens;
  if (unit === 1) return fill(words.tensAndOne, { tens });
  return fill(words.tensAndUnit, { tens, unit: words.units[unit] });
}

function spellBelowThousand(n: number, words: NumberWords): string {
  const hundreds = Math.floor(n / 100);
  const rest = n % 100;
  const restWords = rest === 0 ? "" : spellBelowHundred(rest, words);
  if (hundreds === 0) return restWords;
  const hundredsWords = words.hundreds[hundreds];
  return restWords ? fill(words.hundredsAndRest, { hundreds: hundredsWords, rest: restWords }) : hundredsWords;
}

function spellWhole(n: number, words: NumberWords): string {
  if (n === 0) return words.zero;
  const groups: number[] = [];
  for (let rest = n; rest > 0; rest = Math.floor(rest / 1000)) groups.push(rest % 1000);

  let result = "";
  let join = "";
  for (let scale = groups.length - 1; scale >= 0; scale--) {
    const group = groups[scale];
    if (group === 0) continue;
    let part: string;
    if (scale === 0) {
      part = spellBelowThousand(group, words);
    } else {
      const { one, other } = words.scales[scale];
      part = group === 1 ? one : fill(other, { count: spellBelowThousand(group, words) });
    }
    result = result ? result + join + part : part;
    join = scale === 0 ? "" : words.scales[scale].join;
  }
  return result;
}

/**
 * Spells `value` with at most `decimals` decimal places in the current language,
 * or returns null when it is not a finite number or too large to spell.
 */
export function useSpellNumber() {
  const { t } = useTranslation();
  return useCallback(
    (value: number, decimals: number): string | null => {
      if (!Number.isFinite(value)) return null;
      const [wholeText, fractionText = ""] = Math.abs(value).toFixed(Math.max(0, decimals)).split(".");
      const whole = Number(wholeText);
      if (whole > MAX_WHOLE) return null;

      const words = t("numberWords", { returnObjects: true }) as NumberWords;
      let result = spellWhole(whole, words);
      const fraction = fractionText.replace(/0+$/, "");
      if (fraction) {
        const digits = [...fraction].map((digit) => (digit === "0" ? words.zero : words.units[digit])).join(" ");
        result = fill(words.decimal, { whole: result, fraction: digits });
      }
      return value < 0 && (whole > 0 || fraction) ? fill(words.negative, { amount: result }) : result;
    },
    [t],
  );
}

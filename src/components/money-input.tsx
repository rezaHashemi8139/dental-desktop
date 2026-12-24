import { useCallback, useLayoutEffect, useRef, useState, type ChangeEvent, type ComponentProps } from "react";
import { Input } from "@/components/ui/input";
import {
  formatAmountInput,
  parseAmount,
  storedToInputText,
  toLatinAmount,
  toStored,
  useCurrency,
  useCurrencyUnit,
  useMoneyInWords,
  type Currency,
} from "@/i18n/currency";
import { useLanguage } from "@/i18n/use-language";
import { cn } from "@/lib/utils";

interface MoneyInputProps extends Omit<ComponentProps<typeof Input>, "value" | "onChange" | "type"> {
  /** Stored amount (base unit, e.g. Rial), or null when empty. */
  value: number | null;
  /** Called with the stored amount: typing 125,000 with Toman gives 1,250,000. */
  onChange: (stored: number | null) => void;
  /** Whether the currency unit shows inside the input; hide it where the label names it. */
  showUnit?: boolean;
  /** Typed and shown in this currency instead of the chosen one. */
  currency?: Currency;
}

/**
 * Amount input in the currency chosen in Settings. Takes and returns stored
 * numbers; the user sees and types the chosen currency (see src/i18n/currency.ts).
 * Accepts Persian, Arabic and Latin digits, groups the digits in threes while
 * typing, and shows the amount in words below.
 */
export function MoneyInput({ value, onChange, showUnit = true, currency: other, className, ref, ...inputProps }: MoneyInputProps) {
  const { language } = useLanguage();
  const { currency: chosen } = useCurrency();
  const currency = other ?? chosen;
  const unit = useCurrencyUnit(other);
  const moneyInWords = useMoneyInWords(other);
  const [text, setText] = useState(() => storedToInputText(value, currency, language.code));
  const [shownFor, setShownFor] = useState({ value, currency, languageCode: language.code });
  const inputRef = useRef<HTMLInputElement | null>(null);
  /** Where the caret goes after the next render, once the text was regrouped. */
  const caretRef = useRef<number | null>(null);

  // The amount changed from outside, or the currency or language was switched: show it again.
  if (shownFor.value !== value || shownFor.currency !== currency || shownFor.languageCode !== language.code) {
    setShownFor({ value, currency, languageCode: language.code });
    const typed = parseAmount(text, shownFor.languageCode);
    const typedStored = typed === null || Number.isNaN(typed) ? null : toStored(typed, currency);
    if (shownFor.currency !== currency || shownFor.languageCode !== language.code || typedStored !== value) {
      setText(storedToInputText(value, currency, language.code));
    }
  }

  useLayoutEffect(() => {
    const caret = caretRef.current;
    caretRef.current = null;
    if (caret !== null && inputRef.current === document.activeElement) {
      inputRef.current?.setSelectionRange(caret, caret);
    }
  }, [text]);

  const setRefs = useCallback(
    (node: HTMLInputElement | null) => {
      inputRef.current = node;
      if (typeof ref === "function") ref(node);
      else if (ref) ref.current = node;
    },
    [ref],
  );

  function handleChange(event: ChangeEvent<HTMLInputElement>) {
    let next = event.target.value;
    let caret = event.target.selectionStart ?? next.length;
    const latin = (part: string) => toLatinAmount(part, language.code);
    // Deleting just a thousands separator would change nothing: delete the digit next to it instead.
    const inputType = (event.nativeEvent as InputEvent).inputType ?? "";
    if (inputType.startsWith("delete") && next.length === text.length - 1 && latin(next) === latin(text)) {
      const at = inputType === "deleteContentForward" ? caret : caret - 1;
      if (at >= 0 && at < next.length) {
        next = next.slice(0, at) + next.slice(at + 1);
        caret = at;
      }
    }

    const formatted = formatAmountInput(next, language.code, currency.decimals);
    if (formatted === null) return;
    const shown = parseAmount(formatted, language.code);
    if (shown !== null && Number.isNaN(shown)) return;
    caretRef.current = caretAfter(formatted, latin(next.slice(0, caret)).length, language.code);
    setText(formatted);
    const stored = shown === null ? null : toStored(shown, currency);
    setShownFor({ value: stored, currency, languageCode: language.code });
    onChange(stored);
  }

  const words = value === null ? null : moneyInWords(value);

  return (
    <div className="flex flex-col gap-1">
      <div className="relative">
        <Input
          {...inputProps}
          ref={setRefs}
          inputMode="decimal"
          autoComplete="off"
          className={cn(showUnit && "pe-16", className)}
          value={text}
          onChange={handleChange}
        />
        {showUnit && (
          <span className="pointer-events-none absolute inset-y-0 inset-e-3 flex items-center text-xs text-muted-foreground">
            {unit}
          </span>
        )}
      </div>
      {words && <p className="text-xs text-muted-foreground">{words}</p>}
    </div>
  );
}

/** Position in `text` right after its first `count` digits, decimal point or minus sign (separators skipped). */
function caretAfter(text: string, count: number, languageCode: string): number {
  if (count === 0) return 0;
  for (let index = 1; index <= text.length; index++) {
    if (toLatinAmount(text.slice(0, index), languageCode).length === count) return index;
  }
  return text.length;
}

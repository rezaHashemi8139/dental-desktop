import { useRef, useState } from "react";
import { CheckIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import type { LocalUser } from "@/lib/patients";
import { latinDigits, parseTimeOfDay } from "@/lib/visit-closeout";
import { useDoctorOptions, type FieldOption } from "@/components/treatment-fields";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

/** The doctor option that leaves an appointment without one (a select item cannot be ""). */
export const NO_DOCTOR = "none";

/** "No doctor", then the doctors, plus `named` (see useDoctorOptions). */
export function useAppointmentDoctorOptions(users: LocalUser[], named?: string | null): FieldOption[] {
  const { t } = useTranslation();
  return [{ value: NO_DOCTOR, label: t("appointments.noDoctor") }, ...useDoctorOptions(users, named)];
}

/** "HH:MM" in the language's digits, e.g. "۱۷:۳۰" in Persian. */
function useTimeText() {
  const { language } = useLanguage();
  return (hhmm: string) => hhmm.replace(/\d/g, (digit) => Number(digit).toLocaleString(language.code));
}

/**
 * A labelled time on the 24-hour clock, typed (F1): the native time field follows the system's locale in
 * WebView2 and shows AM/PM. `value` is "HH:MM", "" when empty, or the text as typed (Latin digits) while
 * it is not a time yet, so a check can refuse it. Shown in the language's digits once typed.
 */
export function TimeField({
  id,
  label,
  error,
  value,
  onChange,
}: {
  id: string;
  label: string;
  error: string | null;
  value: string;
  onChange: (value: string) => void;
}) {
  const timeText = useTimeText();
  const [text, setText] = useState(() => timeText(value));
  // What this field last reported, to notice a value set from outside (e.g. a draft).
  const reported = useRef(value);
  if (value !== reported.current) {
    reported.current = value;
    setText(timeText(value));
  }

  function type(next: string) {
    setText(next);
    const time = parseTimeOfDay(next);
    reported.current = time ?? latinDigits(next).trim();
    onChange(reported.current);
  }

  return (
    <div className="flex flex-col gap-1.5">
      <Label htmlFor={id} className="mb-1">
        {label}
      </Label>
      <Input
        id={id}
        type="text"
        inputMode="numeric"
        autoComplete="off"
        dir="ltr"
        className="rtl:text-end"
        placeholder={timeText("17:30")}
        maxLength={8}
        aria-invalid={!!error}
        aria-describedby={error ? `${id}-error` : undefined}
        value={text}
        onChange={(event) => type(event.target.value)}
        onBlur={() => {
          const time = parseTimeOfDay(text);
          if (time) setText(timeText(time));
        }}
      />
      {error && (
        <p id={`${id}-error`} className="text-xs text-destructive">
          {error}
        </p>
      )}
    </div>
  );
}

/** The done marker of an appointment: an icon and the text, never colour alone (FR-33). */
export function DoneBadge() {
  const { t } = useTranslation();
  return (
    <Badge variant="secondary" className="shrink-0 bg-emerald-100 text-emerald-800 dark:bg-emerald-950/60 dark:text-emerald-300">
      <CheckIcon />
      {t("appointments.status.done")}
    </Badge>
  );
}

import { useCallback, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { rememberForUser, userPreference } from "@/lib/user-preferences";
import { useLanguage } from "./use-language";

/**
 * Calendars for showing dates. Display only: dates are always stored, compared and
 * sent to Rust and the server as plain timestamps; they are turned into Solar Hijri,
 * Gregorian or Lunar Hijri only here, while rendering.
 */

/** Intl calendar ids: Solar Hijri, Gregorian, Lunar Hijri. */
export type Calendar = "persian" | "gregory" | "islamic";
export const CALENDARS: readonly Calendar[] = ["persian", "gregory", "islamic"];

/** Default calendar of a language; any language not listed uses Gregorian. */
const LANGUAGE_CALENDARS: Record<string, Calendar> = {
  fa: "persian",
};

export function languageCalendar(languageCode: string): Calendar {
  return LANGUAGE_CALENDARS[languageCode] ?? "gregory";
}

/**
 * "auto" (the default) follows the language (see LANGUAGE_CALENDARS); the user
 * can pick a fixed calendar in Settings instead. Saved on this computer, for each
 * user (src/lib/user-preferences.ts).
 */
export type CalendarChoice = "auto" | Calendar;

export const CALENDAR_CHOICES: readonly CalendarChoice[] = ["auto", ...CALENDARS];

const STORAGE_KEY = "calendar";

let choice: CalendarChoice = readSavedChoice();
const listeners = new Set<() => void>();

function isCalendarChoice(value: string | null): value is CalendarChoice {
  return !!value && (CALENDAR_CHOICES as readonly string[]).includes(value);
}

function readSavedChoice(): CalendarChoice {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (isCalendarChoice(saved)) return saved;
  } catch {
    // Storage unavailable: use the default.
  }
  return "auto";
}

userPreference({
  key: STORAGE_KEY,
  current: () => choice,
  apply: (saved) => {
    if (!isCalendarChoice(saved)) return false;
    setCalendarChoice(saved);
    return true;
  },
});

export function setCalendarChoice(next: CalendarChoice) {
  choice = next;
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
  return () => listeners.delete(listener);
}

/** The user's choice, the calendar actually in use, and a way to change the choice. */
export function useCalendar() {
  const { language } = useLanguage();
  const current = useSyncExternalStore(subscribe, () => choice);
  const fromLanguage = languageCalendar(language.code);
  return {
    choice: current,
    calendar: current === "auto" ? fromLanguage : current,
    /** The calendar "auto" stands for in the current language. */
    languageCalendar: fromLanguage,
    setChoice: setCalendarChoice,
  };
}

/** A day in some calendar. Months count from 1. */
export interface DateParts {
  year: number;
  month: number;
  day: number;
}

const partsFormats = new Map<Calendar, Intl.DateTimeFormat>();

/** The day `date` falls on (in UTC) in `calendar`. */
export function calendarParts(date: Date, calendar: Calendar): DateParts {
  let format = partsFormats.get(calendar);
  if (!format) {
    format = new Intl.DateTimeFormat("en-US-u-nu-latn", {
      calendar,
      timeZone: "UTC",
      year: "numeric",
      month: "numeric",
      day: "numeric",
    });
    partsFormats.set(calendar, format);
  }
  const parts = format.formatToParts(date);
  const value = (type: string) => Number(parts.find((part) => part.type === type)?.value);
  return { year: value("year"), month: value("month"), day: value("day") };
}

const DAY_MS = 86_400_000;

/** About when (UTC milliseconds) the year `year` of `calendar` starts. */
function approximateYearStart(year: number, calendar: Calendar): number {
  const gregorianYear =
    calendar === "persian" ? year + 621 : calendar === "islamic" ? Math.round(year * 0.970229 + 621.57) : year;
  return Date.UTC(gregorianYear, 0, 1);
}

const order = ({ year, month, day }: DateParts) => year * 10_000 + month * 100 + day;

/**
 * The Gregorian date ("YYYY-MM-DD") of a day given in `calendar`, or null if that
 * day does not exist (e.g. a 30th of a 29-day month).
 */
export function toGregorian(parts: DateParts, calendar: Calendar): string | null {
  const { year, month, day } = parts;
  if (![year, month, day].every(Number.isInteger) || year < 1 || month < 1 || month > 13 || day < 1 || day > 31) {
    return null;
  }
  // Days only move forward in every calendar: search for the first day not before `parts`.
  const target = order(parts);
  let low = Math.floor(approximateYearStart(year, calendar) / DAY_MS) - 400;
  let high = low + 1200;
  while (low < high) {
    const middle = Math.floor((low + high) / 2);
    if (order(calendarParts(new Date(middle * DAY_MS), calendar)) < target) low = middle + 1;
    else high = middle;
  }
  const date = new Date(low * DAY_MS);
  return order(calendarParts(date, calendar)) === target ? date.toISOString().slice(0, 10) : null;
}

/** The day a Gregorian "YYYY-MM-DD" is in `calendar`; null if `iso` is not such a date. */
export function fromGregorian(iso: string, calendar: Calendar): DateParts | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!match) return null;
  const date = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])));
  return Number.isNaN(date.getTime()) ? null : calendarParts(date, calendar);
}

/** A timestamp's local day as a Gregorian "YYYY-MM-DD". */
export function localIsoDate(date: Date | number): string {
  const d = new Date(date);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** A timestamp's local time of day as "HH:MM", 24 hours (midnight is "00:00"). */
export function localTimeOfDay(time: Date | number): string {
  const date = new Date(time);
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

/** Local time `hhmm` ("HH:MM") on the Gregorian day `iso` ("YYYY-MM-DD"), as unix milliseconds. */
export function atLocalTime(iso: string, hhmm: string): number {
  const [year, month, day] = iso.split("-").map(Number);
  const [hours, minutes] = hhmm.split(":").map(Number);
  return new Date(year, month - 1, day, hours, minutes).getTime();
}

/** Options that format the time of day; the rest (apart from shared ones such as `timeZone`) format the date. */
const TIME_OPTIONS = [
  "timeStyle",
  "hour",
  "minute",
  "second",
  "dayPeriod",
  "hour12",
  "hourCycle",
  "timeZoneName",
] as const satisfies readonly (keyof Intl.DateTimeFormatOptions)[];
const DATE_OPTIONS = [
  "dateStyle",
  "weekday",
  "era",
  "year",
  "month",
  "day",
] as const satisfies readonly (keyof Intl.DateTimeFormatOptions)[];

/**
 * Formats a timestamp in `languageCode` and `calendar`.
 *
 * A date with its month in words and its year is put together from the `dateFormat`
 * section of the language file instead of Intl's own order, so each language decides
 * where the weekday, day, month and year go (Intl puts the year first in Persian,
 * e.g. "1405 Azar 7, Saturday"). `dateFormat.solarHijriMonth` names a Solar Hijri
 * month (Persian "Azar mah"), and `dateFormat.dateTime` adds the time of day. Dates
 * with a numeric month ("1405/9/7"), and any other combination of fields, keep Intl's format.
 */
export function formatCalendarDate(
  date: Date | number,
  options: Intl.DateTimeFormatOptions,
  languageCode: string,
  calendar: Calendar,
  t: TFunction,
): string {
  const all: Intl.DateTimeFormatOptions = { ...options, calendar };
  const dateOptions: Intl.DateTimeFormatOptions = { ...all };
  const timeOptions: Intl.DateTimeFormatOptions = { ...all };
  for (const key of TIME_OPTIONS) delete dateOptions[key];
  for (const key of DATE_OPTIONS) delete timeOptions[key];

  const hasDate = DATE_OPTIONS.some((key) => options[key] !== undefined);
  const dateText = hasDate ? patternDate(date, dateOptions, languageCode, calendar, t) : null;
  if (dateText === null) return new Intl.DateTimeFormat(languageCode, all).format(date);
  if (!TIME_OPTIONS.some((key) => options[key] !== undefined)) return dateText;
  const time = new Intl.DateTimeFormat(languageCode, timeOptions).format(date);
  return t("dateFormat.dateTime", { date: dateText, time });
}

/** The date in the language's own order (see formatCalendarDate), or null to keep Intl's format. */
function patternDate(
  date: Date | number,
  options: Intl.DateTimeFormatOptions,
  languageCode: string,
  calendar: Calendar,
  t: TFunction,
): string | null {
  const parts = new Intl.DateTimeFormat(languageCode, options).formatToParts(date);
  const value = (type: Intl.DateTimeFormatPartTypes) => parts.find((part) => part.type === type)?.value;
  const name = value("month");
  const year = value("year");
  const day = value("day");
  const weekday = value("weekday");
  if (!name || !year || /^\p{Nd}+$/u.test(name) || (weekday && !day)) return null;

  const month = calendar === "persian" ? t("dateFormat.solarHijriMonth", { month: name }) : name;
  if (weekday) return t("dateFormat.weekdayDayMonthYear", { weekday, day, month, year });
  if (day) return t("dateFormat.dayMonthYear", { day, month, year });
  return t("dateFormat.monthYear", { month, year });
}

/**
 * Formats a timestamp in the current language and calendar, e.g.
 * `formatDate(date, { dateStyle: "medium", timeStyle: "short" })`. See formatCalendarDate.
 */
export function useFormatDate() {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { calendar } = useCalendar();
  return useCallback(
    (date: Date | number, options: Intl.DateTimeFormatOptions = { dateStyle: "medium" }) =>
      formatCalendarDate(date, options, language.code, calendar, t),
    [language.code, calendar, t],
  );
}

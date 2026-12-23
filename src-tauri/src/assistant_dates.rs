//! Dates and times for the assistant «دندان هوشمند» (spec FR-31..FR-36).
//!
//! The model never sends a timestamp: it sends date parts (a day count, a weekday with
//! "coming" / "next" / "next week", or a calendar date) and a 24-hour "HH:MM". Rust
//! resolves them here from the trusted clock in the computer's time zone, the same zone
//! the screens use. Anything unclear is asked back, never guessed.
//!
//! Calendars: date parts may be Solar Hijri (the default for Persian) or Gregorian.
//! Lunar Hijri is a display calendar of the app only: a colleague who uses it gets
//! relative and weekday dates, and a named calendar for a full date.

use rusqlite::Connection;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

use crate::person::latin_digits;

/// How far ahead the assistant may book (FR-26.4).
pub const BOOKING_HORIZON_DAYS: i64 = 90;
const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 86_400_000;
const MAX_RELATIVE_DAYS: u32 = 366;
const MAX_RELATIVE_WEEKS: u32 = 52;
const MAX_RELATIVE_MONTHS: u32 = 12;

/// A Gregorian date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

/// A local date and time to the minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    pub date: Date,
    pub hour: u32,
    pub minute: u32,
}

/// The calendars of the app (src/i18n/calendar.ts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Calendar {
    Persian,
    Gregory,
    Islamic,
}

/// Days since 1970-01-01 (proleptic Gregorian).
pub fn days_from_date(date: Date) -> i64 {
    let year = i64::from(date.year) - i64::from(date.month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(date.month);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(date.day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub fn date_from_days(days: i64) -> Date {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (year_of_era + era * 400 + i64::from(month <= 2)) as i32;
    Date { year, month, day }
}

/// Saturday 0 .. Friday 6: the week of the Hijri calendars starts on Saturday.
pub fn weekday_from_saturday(days: i64) -> i64 {
    // 1970-01-01 was a Thursday (5 from Saturday).
    (days + 5).rem_euclid(7)
}

fn is_gregorian_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn gregorian_month_days(year: i32, month: u32) -> u32 {
    match month {
        2 if is_gregorian_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

// Solar Hijri: the jalaali algorithm (Borkowski), valid for years 1-3177.
const JALAALI_BREAKS: [i64; 20] =
    [-61, 9, 38, 199, 426, 686, 756, 818, 1111, 1181, 1210, 1635, 2060, 2097, 2192, 2262, 2324, 2394, 2456, 3178];

/// (leap: 0 for a leap year, Gregorian year of its start, the March day of 1 Farvardin).
fn jalaali_year(year: i64) -> Option<(i64, i64, i64)> {
    if year < JALAALI_BREAKS[0] || year >= JALAALI_BREAKS[JALAALI_BREAKS.len() - 1] {
        return None;
    }
    let gregorian = year + 621;
    let mut leap_jalaali = -14;
    let mut previous = JALAALI_BREAKS[0];
    let mut jump = 0;
    for &next in &JALAALI_BREAKS[1..] {
        jump = next - previous;
        if year < next {
            break;
        }
        leap_jalaali += jump / 33 * 8 + (jump % 33) / 4;
        previous = next;
    }
    let mut n = year - previous;
    leap_jalaali += n / 33 * 8 + (n % 33 + 3) / 4;
    if jump % 33 == 4 && jump - n == 4 {
        leap_jalaali += 1;
    }
    let leap_gregorian = gregorian / 4 - (gregorian / 100 + 1) * 3 / 4 - 150;
    let march = 20 + leap_jalaali - leap_gregorian;
    if jump - n < 6 {
        n = n - jump + (jump + 4) / 33 * 33;
    }
    let mut leap = ((n + 1) % 33 - 1) % 4;
    if leap == -1 {
        leap = 4;
    }
    Some((leap, gregorian, march))
}

fn persian_month_days(year: i32, month: u32) -> Option<u32> {
    match month {
        1..=6 => Some(31),
        7..=11 => Some(30),
        12 => jalaali_year(i64::from(year)).map(|(leap, _, _)| if leap == 0 { 30 } else { 29 }),
        _ => None,
    }
}

/// A Solar Hijri date as a Gregorian one; None if it does not exist.
pub fn from_persian(year: i32, month: u32, day: u32) -> Option<Date> {
    if day < 1 || day > persian_month_days(year, month)? {
        return None;
    }
    let (_, gregorian, march) = jalaali_year(i64::from(year))?;
    let start = days_from_date(Date { year: gregorian as i32, month: 3, day: march as u32 });
    let month = i64::from(month);
    Some(date_from_days(start + (month - 1) * 31 - month / 7 * (month - 7) + i64::from(day) - 1))
}

/// A Gregorian date as Solar Hijri (year, month, day).
pub fn to_persian(date: Date) -> (i32, u32, u32) {
    let days = days_from_date(date);
    let mut year = i64::from(date.year) - 621;
    let (leap, _, march) = jalaali_year(year).unwrap_or((1, 0, 21));
    let mut k = days - days_from_date(Date { year: date.year, month: 3, day: march as u32 });
    if k >= 0 {
        if k <= 185 {
            return (year as i32, (1 + k / 31) as u32, (k % 31 + 1) as u32);
        }
        k -= 186;
    } else {
        year -= 1;
        k += 179;
        if leap == 1 {
            k += 1;
        }
    }
    (year as i32, (7 + k / 30) as u32, (k % 30 + 1) as u32)
}

/// Turns a local date and time into unix milliseconds and back, in the computer's zone.
pub trait LocalZone {
    /// None when the local time does not exist there (a clock change).
    fn to_millis(&self, local: LocalDateTime) -> Option<i64>;
    fn to_local(&self, millis: i64) -> LocalDateTime;
}

/// The computer's time zone, through SQLite's `localtime`, as the rest of the app.
pub struct SqliteZone<'a>(pub &'a Connection);

fn parse_local(text: &str) -> Option<LocalDateTime> {
    // "YYYY-MM-DD HH:MM:SS"
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<u32>().ok();
    Some(LocalDateTime {
        date: Date { year: number(0..4)? as i32, month: number(5..7)?, day: number(8..10)? },
        hour: number(11..13)?,
        minute: number(14..16)?,
    })
}

fn format_local(local: LocalDateTime) -> String {
    format!("{} {:02}:{:02}:00", iso_date(local.date), local.hour, local.minute)
}

impl LocalZone for SqliteZone<'_> {
    fn to_millis(&self, local: LocalDateTime) -> Option<i64> {
        let seconds: Option<String> =
            self.0.query_row("SELECT strftime('%s', ?1, 'utc')", [format_local(local)], |row| row.get(0)).ok()?;
        let millis = seconds?.parse::<i64>().ok()? * 1000;
        // A time skipped by a clock change comes back as another time.
        (self.to_local(millis) == local).then_some(millis)
    }

    fn to_local(&self, millis: i64) -> LocalDateTime {
        let text: Option<String> = self
            .0
            .query_row("SELECT datetime(?1, 'unixepoch', 'localtime')", [millis.div_euclid(1000)], |row| row.get(0))
            .ok();
        text.as_deref().and_then(parse_local).unwrap_or_else(|| FixedZone(0).to_local(millis))
    }
}

/// A zone at a fixed offset from UTC, in minutes: for tests, and as a fallback.
pub struct FixedZone(pub i64);

impl LocalZone for FixedZone {
    fn to_millis(&self, local: LocalDateTime) -> Option<i64> {
        let minutes = days_from_date(local.date) * 1440 + i64::from(local.hour * 60 + local.minute) - self.0;
        Some(minutes * MINUTE_MS)
    }

    fn to_local(&self, millis: i64) -> LocalDateTime {
        let minutes = millis.div_euclid(MINUTE_MS) + self.0;
        let of_day = minutes.rem_euclid(1440);
        LocalDateTime {
            date: date_from_days(minutes.div_euclid(1440)),
            hour: (of_day / 60) as u32,
            minute: (of_day % 60) as u32,
        }
    }
}

/// The offset of local time from UTC at `millis`, in minutes (for the turn's client context).
pub fn utc_offset_minutes(zone: &dyn LocalZone, millis: i64) -> i64 {
    let local = zone.to_local(millis);
    let local_minutes = days_from_date(local.date) * 1440 + i64::from(local.hour * 60 + local.minute);
    local_minutes - millis.div_euclid(MINUTE_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Weekday {
    Saturday,
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
}

impl Weekday {
    fn from_saturday(self) -> i64 {
        self as i64
    }
}

/// Which such weekday is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Which {
    /// A weekday alone («دوشنبه»): the next one after today; asked when today is that day.
    Coming,
    /// The weekday "next" («دوشنبه‌ی بعد»): asked when the coming one is still this week.
    Next,
    /// «هفته‌ی بعد» with a weekday: that day of the next Saturday-first week.
    NextWeek,
}

/// The date parts the model sends: exactly one of these shapes, nothing else.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "RawDateParts")]
pub enum DateParts {
    Days { relative_days: u32 },
    Weeks { relative_weeks: u32 },
    Months { relative_months: u32 },
    Weekday { weekday: Weekday, which: Which },
    Calendar {
        /// The colleague's calendar when left out.
        calendar: Option<Calendar>,
        year: Option<i32>,
        month: u32,
        day: u32,
        /// A weekday the colleague also said, checked against the date (FR-35).
        weekday: Option<Weekday>,
    },
}

/// Every field any shape may have; `DateParts` accepts exactly one shape of them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawDateParts {
    #[serde(default, deserialize_with = "any_digits")]
    relative_days: Option<u32>,
    #[serde(default, deserialize_with = "any_digits")]
    relative_weeks: Option<u32>,
    #[serde(default, deserialize_with = "any_digits")]
    relative_months: Option<u32>,
    weekday: Option<Weekday>,
    which: Option<Which>,
    calendar: Option<Calendar>,
    #[serde(default, deserialize_with = "any_digits")]
    year: Option<i32>,
    #[serde(default, deserialize_with = "any_digits")]
    month: Option<u32>,
    #[serde(default, deserialize_with = "any_digits")]
    day: Option<u32>,
}

/// A number as a JSON number, or as a string of Latin, Persian or Arabic-Indic digits (FR-35).
#[derive(Deserialize)]
#[serde(untagged)]
enum WrittenNumber {
    Number(u64),
    Digits(String),
}

fn any_digits<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: TryFrom<u64>,
{
    let value = match WrittenNumber::deserialize(deserializer)? {
        WrittenNumber::Number(value) => value,
        WrittenNumber::Digits(text) => {
            let digits = latin_digits(&text);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(D::Error::custom("not a number"));
            }
            digits.parse().map_err(D::Error::custom)?
        }
    };
    T::try_from(value).map(Some).map_err(|_| D::Error::custom("number out of range"))
}

impl TryFrom<RawDateParts> for DateParts {
    type Error = &'static str;

    fn try_from(raw: RawDateParts) -> Result<Self, Self::Error> {
        let RawDateParts { relative_days, relative_weeks, relative_months, weekday, which, calendar, year, month, day } = raw;
        let calendar_free = calendar.is_none() && year.is_none() && month.is_none() && day.is_none();
        match (relative_days, relative_weeks, relative_months) {
            (Some(relative_days), None, None) if weekday.is_none() && which.is_none() && calendar_free => {
                Ok(DateParts::Days { relative_days })
            }
            (None, Some(relative_weeks), None) if weekday.is_none() && which.is_none() && calendar_free => {
                Ok(DateParts::Weeks { relative_weeks })
            }
            (None, None, Some(relative_months)) if weekday.is_none() && which.is_none() && calendar_free => {
                Ok(DateParts::Months { relative_months })
            }
            (None, None, None) => match (weekday, which, month, day) {
                (Some(weekday), Some(which), None, None) if calendar_free => Ok(DateParts::Weekday { weekday, which }),
                (weekday, None, Some(month), Some(day)) => Ok(DateParts::Calendar { calendar, year, month, day, weekday }),
                _ => Err("not one date shape"),
            },
            _ => Err("not one date shape"),
        }
    }
}

/// Why date parts gave no single date: the turn asks the colleague, or refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateProblem {
    /// Two dates fit: the colleague picks (FR-33).
    Ambiguous(Vec<Date>),
    /// Not a date in that calendar, or a shape out of range.
    Invalid,
    /// The weekday said does not fall on the date said.
    WeekdayMismatch,
    /// A Lunar Hijri date was meant: only Solar Hijri and Gregorian dates can be given.
    CalendarUnsupported,
    InPast,
    BeyondHorizon,
}

impl DateProblem {
    /// The stable code for the AI turn's result (never free text).
    pub fn code(&self) -> &'static str {
        match self {
            DateProblem::Ambiguous(_) => "date_ambiguous",
            DateProblem::Invalid => "date_invalid",
            DateProblem::WeekdayMismatch => "date_weekday_mismatch",
            DateProblem::CalendarUnsupported => "date_calendar_unsupported",
            DateProblem::InPast => "date_in_past",
            DateProblem::BeyondHorizon => "date_beyond_horizon",
        }
    }
}

fn add_months(today: Date, months: u32, calendar: Calendar) -> Result<Date, DateProblem> {
    match calendar {
        Calendar::Persian => {
            let (year, month, day) = to_persian(today);
            let index = i64::from(year) * 12 + i64::from(month - 1) + i64::from(months);
            let (year, month) = (index.div_euclid(12) as i32, index.rem_euclid(12) as u32 + 1);
            let last = persian_month_days(year, month).ok_or(DateProblem::Invalid)?;
            from_persian(year, month, day.min(last)).ok_or(DateProblem::Invalid)
        }
        Calendar::Gregory => {
            let index = i64::from(today.year) * 12 + i64::from(today.month - 1) + i64::from(months);
            let (year, month) = (index.div_euclid(12) as i32, index.rem_euclid(12) as u32 + 1);
            Ok(Date { year, month, day: today.day.min(gregorian_month_days(year, month)) })
        }
        Calendar::Islamic => Err(DateProblem::CalendarUnsupported),
    }
}

fn calendar_date(calendar: Calendar, year: i32, month: u32, day: u32) -> Result<Date, DateProblem> {
    match calendar {
        Calendar::Persian => from_persian(year, month, day).ok_or(DateProblem::Invalid),
        Calendar::Gregory if (1..=12).contains(&month) && day >= 1 && day <= gregorian_month_days(year, month) => {
            Ok(Date { year, month, day })
        }
        Calendar::Gregory => Err(DateProblem::Invalid),
        Calendar::Islamic => Err(DateProblem::CalendarUnsupported),
    }
}

fn year_of(date: Date, calendar: Calendar) -> i32 {
    match calendar {
        Calendar::Persian => to_persian(date).0,
        _ => date.year,
    }
}

/// The date `parts` mean on `today`, for a colleague using `calendar`. Not checked against
/// the past or the horizon: `resolve` does that with the time.
pub fn resolve_date(parts: &DateParts, today: Date, calendar: Calendar) -> Result<Date, DateProblem> {
    let today_days = days_from_date(today);
    let shifted = |days: i64| date_from_days(today_days + days);
    match *parts {
        DateParts::Days { relative_days } if relative_days <= MAX_RELATIVE_DAYS => Ok(shifted(i64::from(relative_days))),
        DateParts::Weeks { relative_weeks } if (1..=MAX_RELATIVE_WEEKS).contains(&relative_weeks) => {
            Ok(shifted(i64::from(relative_weeks) * 7))
        }
        DateParts::Months { relative_months } if (1..=MAX_RELATIVE_MONTHS).contains(&relative_months) => {
            add_months(today, relative_months, calendar)
        }
        DateParts::Days { .. } | DateParts::Weeks { .. } | DateParts::Months { .. } => Err(DateProblem::Invalid),
        DateParts::Weekday { weekday, which } => {
            let today_index = weekday_from_saturday(today_days);
            let ahead = (weekday.from_saturday() - today_index).rem_euclid(7);
            let next_week_start = 7 - today_index;
            match which {
                Which::Coming if ahead == 0 => Err(DateProblem::Ambiguous(vec![shifted(0), shifted(7)])),
                Which::Coming => Ok(shifted(ahead)),
                Which::NextWeek => Ok(shifted(next_week_start + weekday.from_saturday())),
                Which::Next => {
                    let coming = if ahead == 0 { 7 } else { ahead };
                    if coming < next_week_start {
                        Err(DateProblem::Ambiguous(vec![shifted(coming), shifted(coming + 7)]))
                    } else {
                        Ok(shifted(coming))
                    }
                }
            }
        }
        DateParts::Calendar { calendar: named, year, month, day, weekday } => {
            let calendar = named.unwrap_or(calendar);
            let date = match year {
                Some(year) => calendar_date(calendar, year, month, day)?,
                None => {
                    // The next such date, today included.
                    let this_year = year_of(today, calendar);
                    match calendar_date(calendar, this_year, month, day) {
                        Ok(date) if date >= today => date,
                        _ => calendar_date(calendar, this_year + 1, month, day)?,
                    }
                }
            };
            if weekday.is_some_and(|weekday| weekday.from_saturday() != weekday_from_saturday(days_from_date(date))) {
                return Err(DateProblem::WeekdayMismatch);
            }
            Ok(date)
        }
    }
}

/// A time of day as the model sends it: 24-hour "HH:MM", in any digit script (FR-35).
pub fn parse_time(text: &str) -> Option<(u32, u32)> {
    let text = latin_digits(text);
    let (hour, minute) = text.split_once(':')?;
    if hour.len() != 2 || minute.len() != 2 || !hour.bytes().chain(minute.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (hour, minute) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then_some((hour, minute))
}

/// Why a time gave no single minute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeProblem {
    Invalid,
    /// An hour from 1 to 12 said without a part of the day: both readings, "HH:MM" (FR-34).
    Ambiguous([String; 2]),
}

/// The minute `time` means. `day_part_missing`: the colleague said an hour without
/// morning, noon, evening or night, and the model sent it as said, so an hour from 1 to 12
/// has two readings («۱۶» is sent as "16:00" and needs none).
pub fn resolve_time(time: &str, day_part_missing: bool) -> Result<(u32, u32), TimeProblem> {
    let (hour, minute) = parse_time(time).ok_or(TimeProblem::Invalid)?;
    if day_part_missing && (1..=12).contains(&hour) {
        let morning = hour % 12;
        let evening = morning + 12;
        return Err(TimeProblem::Ambiguous([format!("{morning:02}:{minute:02}"), format!("{evening:02}:{minute:02}")]));
    }
    Ok((hour, minute))
}

/// The resolved minute of an appointment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    /// Unix milliseconds, on a whole minute.
    pub millis: i64,
    pub local: LocalDateTime,
}

/// Date parts and a minute as one booking time: not in the past, within the horizon,
/// and existing in the computer's zone (FR-31, FR-35, SEC-AS-11).
pub fn resolve(
    parts: &DateParts,
    hour: u32,
    minute: u32,
    calendar: Calendar,
    now: i64,
    zone: &dyn LocalZone,
) -> Result<Resolved, DateProblem> {
    let today = zone.to_local(now).date;
    let date = resolve_date(parts, today, calendar)?;
    if date < today {
        return Err(DateProblem::InPast);
    }
    if days_from_date(date) - days_from_date(today) > BOOKING_HORIZON_DAYS {
        return Err(DateProblem::BeyondHorizon);
    }
    let local = LocalDateTime { date, hour, minute };
    let millis = zone.to_millis(local).ok_or(DateProblem::Invalid)?;
    if millis < now - now.rem_euclid(MINUTE_MS) {
        return Err(DateProblem::InPast);
    }
    Ok(Resolved { millis, local })
}

/// One local day as unix milliseconds [start, end).
pub fn day_range(date: Date, zone: &dyn LocalZone) -> Option<(i64, i64)> {
    let midnight = |date| zone.to_millis(LocalDateTime { date, hour: 0, minute: 0 });
    let next = date_from_days(days_from_date(date) + 1);
    // A zone that skips midnight is not one Iran uses; fall back to whole days.
    Some((midnight(date)?, midnight(next).unwrap_or(midnight(date)? + DAY_MS)))
}

/// "YYYY-MM-DD".
pub fn iso_date(date: Date) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEHRAN: FixedZone = FixedZone(210);

    fn persian(year: i32, month: u32, day: u32) -> Date {
        from_persian(year, month, day).unwrap()
    }

    /// Saturday 1405/09/28, the spec's clock (FR-33), at 09:00 Tehran.
    fn saturday() -> Date {
        persian(1405, 9, 28)
    }

    fn parts(json: &str) -> DateParts {
        serde_json::from_str(json).unwrap()
    }

    fn on_saturday(json: &str) -> Result<Date, DateProblem> {
        resolve_date(&parts(json), saturday(), Calendar::Persian)
    }

    #[test]
    fn solar_hijri_matches_known_dates() {
        for ((year, month, day), gregorian) in [
            ((1405, 9, 28), Date { year: 2026, month: 12, day: 19 }),
            ((1403, 1, 1), Date { year: 2024, month: 3, day: 20 }),
            ((1404, 1, 1), Date { year: 2025, month: 3, day: 21 }),
            ((1403, 12, 30), Date { year: 2025, month: 3, day: 20 }),
            ((1399, 10, 11), Date { year: 2020, month: 12, day: 31 }),
            ((1367, 12, 29), Date { year: 1989, month: 3, day: 20 }),
            ((1405, 10, 1), Date { year: 2026, month: 12, day: 22 }),
        ] {
            assert_eq!(from_persian(year, month, day), Some(gregorian), "{year}/{month}/{day}");
            assert_eq!(to_persian(gregorian), (year, month, day), "{gregorian:?}");
        }
        assert_eq!(from_persian(1404, 12, 30), None, "1404 is not a leap year");
        assert_eq!(from_persian(1405, 7, 31), None);
        assert_eq!(from_persian(1405, 13, 1), None);
        // Every day of a long span converts both ways.
        let start = days_from_date(Date { year: 2020, month: 1, day: 1 });
        for days in start..start + 3_000 {
            let date = date_from_days(days);
            assert_eq!(days_from_date(date), days);
            let (year, month, day) = to_persian(date);
            assert_eq!(from_persian(year, month, day), Some(date));
        }
        assert_eq!(weekday_from_saturday(days_from_date(saturday())), 0);
    }

    /// The table of FR-33, on Saturday 1405/09/28.
    #[test]
    fn date_phrases_on_the_spec_saturday() {
        assert_eq!(on_saturday(r#"{"relativeDays":0}"#), Ok(saturday()));
        assert_eq!(on_saturday(r#"{"relativeDays":1}"#), Ok(persian(1405, 9, 29)), "فردا");
        assert_eq!(on_saturday(r#"{"relativeDays":2}"#), Ok(persian(1405, 9, 30)), "پس‌فردا");
        assert_eq!(on_saturday(r#"{"weekday":"monday","which":"coming"}"#), Ok(persian(1405, 9, 30)), "دوشنبه");
        assert_eq!(
            on_saturday(r#"{"weekday":"saturday","which":"coming"}"#),
            Err(DateProblem::Ambiguous(vec![saturday(), persian(1405, 10, 5)])),
            "today's weekday is asked"
        );
        assert_eq!(on_saturday(r#"{"weekday":"monday","which":"nextWeek"}"#), Ok(persian(1405, 10, 7)), "هفته‌ی بعد دوشنبه");
        assert_eq!(
            on_saturday(r#"{"weekday":"monday","which":"next"}"#),
            Err(DateProblem::Ambiguous(vec![persian(1405, 9, 30), persian(1405, 10, 7)])),
            "دوشنبه‌ی بعد (AC-53)"
        );
        assert_eq!(on_saturday(r#"{"relativeWeeks":2}"#), Ok(persian(1405, 10, 12)), "دو هفته‌ی دیگر");
        assert_eq!(on_saturday(r#"{"relativeDays":3}"#), Ok(persian(1405, 10, 1)), "سه روز دیگر");
        assert_eq!(on_saturday(r#"{"relativeMonths":1}"#), Ok(persian(1405, 10, 28)), "یک ماه دیگر");
        assert_eq!(on_saturday(r#"{"month":10,"day":25}"#), Ok(persian(1405, 10, 25)), "۲۵ دی");
        assert_eq!(on_saturday(r#"{"month":9,"day":27}"#), Ok(persian(1406, 9, 27)), "passed this year: next year");
        assert_eq!(on_saturday(r#"{"year":1405,"month":10,"day":25}"#), Ok(persian(1405, 10, 25)));
        assert_eq!(
            on_saturday(r#"{"calendar":"gregory","year":2027,"month":1,"day":5}"#),
            Ok(Date { year: 2027, month: 1, day: 5 })
        );
        assert_eq!(on_saturday(r#"{"month":10,"day":25,"weekday":"sunday"}"#), Err(DateProblem::WeekdayMismatch));
        assert_eq!(on_saturday(r#"{"month":10,"day":25,"weekday":"friday"}"#), Ok(persian(1405, 10, 25)));
        assert_eq!(on_saturday(r#"{"month":7,"day":31}"#), Err(DateProblem::Invalid));
    }

    #[test]
    fn next_weekday_far_enough_is_not_asked() {
        // On Wednesday 1405/10/02 the coming Saturday is already next week.
        let wednesday = persian(1405, 10, 2);
        assert_eq!(weekday_from_saturday(days_from_date(wednesday)), 4);
        let next = parts(r#"{"weekday":"saturday","which":"next"}"#);
        assert_eq!(resolve_date(&next, wednesday, Calendar::Persian), Ok(persian(1405, 10, 5)));
    }

    #[test]
    fn months_follow_the_colleagues_calendar() {
        // 31 Shahrivar + 1 month is the last day of Mehr (30 days).
        let parts = parts(r#"{"relativeMonths":1}"#);
        assert_eq!(resolve_date(&parts, persian(1405, 6, 31), Calendar::Persian), Ok(persian(1405, 7, 30)));
        // Gregorian (AC-55): 31 January + 1 month is 28 February.
        let january = Date { year: 2027, month: 1, day: 31 };
        assert_eq!(resolve_date(&parts, january, Calendar::Gregory), Ok(Date { year: 2027, month: 2, day: 28 }));
        assert_eq!(resolve_date(&parts, january, Calendar::Islamic), Err(DateProblem::CalendarUnsupported));
    }

    /// FR-35, O-1: numbers written in Persian or Arabic-Indic digits mean the same date.
    #[test]
    fn dates_take_every_digit_script() {
        let written = on_saturday(r#"{"calendar":"persian","year":"۱۴۰۵","month":"١٠","day":"5"}"#);
        assert_eq!(written, on_saturday(r#"{"calendar":"persian","year":1405,"month":10,"day":5}"#));
        assert!(written.is_ok());
        assert_eq!(on_saturday(r#"{"relativeDays":"۲"}"#), on_saturday(r#"{"relativeDays":2}"#));
        for bad in [r#"{"relativeDays":"-1"}"#, r#"{"relativeDays":"two"}"#, r#"{"relativeDays":""}"#, r#"{"calendar":"persian","year":1405,"month":10,"day":"۵ "}"#] {
            assert!(serde_json::from_str::<DateParts>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unknown_or_mixed_shapes_are_refused() {
        for json in [
            r#"{"relativeDays":1,"weekday":"monday"}"#,
            r#"{"timestamp":1767000000000}"#,
            r#"{"date":"tomorrow"}"#,
            r#"{"relativeDays":-1}"#,
            r#""2026-12-20""#,
            r#"{"weekday":"monday"}"#,
        ] {
            assert!(serde_json::from_str::<DateParts>(json).is_err(), "{json}");
        }
        assert_eq!(on_saturday(r#"{"relativeDays":400}"#), Err(DateProblem::Invalid));
        assert_eq!(on_saturday(r#"{"relativeMonths":0}"#), Err(DateProblem::Invalid));
    }

    #[test]
    fn times_are_24_hour_and_asked_without_a_day_part() {
        assert_eq!(resolve_time("10:00", false), Ok((10, 0)));
        assert_eq!(resolve_time("16:45", false), Ok((16, 45)));
        assert_eq!(resolve_time("05:00", true), Err(TimeProblem::Ambiguous(["05:00".into(), "17:00".into()])), "AC-54");
        assert_eq!(resolve_time("12:00", true), Err(TimeProblem::Ambiguous(["00:00".into(), "12:00".into()])));
        assert_eq!(resolve_time("16:30", true), Ok((16, 30)), "taken as written");
        assert_eq!(resolve_time("۱۰:۳۰", false), Ok((10, 30)), "Persian digits (FR-35)");
        assert_eq!(resolve_time("١٦:٤٥", false), Ok((16, 45)), "Arabic-Indic digits");
        assert_eq!(resolve_time("۰۵:۰۰", true), Err(TimeProblem::Ambiguous(["05:00".into(), "17:00".into()])));
        for bad in ["24:00", "10:60", "10", "1:00", "۱:۰۰", "۲۴:۰۰", "10:00:00", "ten"] {
            assert_eq!(resolve_time(bad, false), Err(TimeProblem::Invalid), "{bad}");
        }
    }

    fn at(date: Date, hour: u32, minute: u32) -> i64 {
        TEHRAN.to_millis(LocalDateTime { date, hour, minute }).unwrap()
    }

    #[test]
    fn booking_times_are_checked() {
        let now = at(saturday(), 9, 0) + 30_000;
        let tomorrow = parts(r#"{"relativeDays":1}"#);
        let today = parts(r#"{"relativeDays":0}"#);
        let resolved = resolve(&tomorrow, 10, 0, Calendar::Persian, now, &TEHRAN).unwrap();
        assert_eq!(resolved.millis, at(persian(1405, 9, 29), 10, 0));
        assert_eq!(resolved.millis % MINUTE_MS, 0);
        assert_eq!(resolve(&today, 9, 0, Calendar::Persian, now, &TEHRAN).map(|r| r.millis), Ok(at(saturday(), 9, 0)), "this minute");
        assert_eq!(resolve(&today, 8, 59, Calendar::Persian, now, &TEHRAN), Err(DateProblem::InPast));
        let in_90 = parts(r#"{"relativeDays":90}"#);
        assert!(resolve(&in_90, 10, 0, Calendar::Persian, now, &TEHRAN).is_ok());
        let in_91 = parts(r#"{"relativeDays":91}"#);
        assert_eq!(resolve(&in_91, 10, 0, Calendar::Persian, now, &TEHRAN), Err(DateProblem::BeyondHorizon));
        let past_date = parts(r#"{"year":1405,"month":9,"day":27}"#);
        assert_eq!(resolve(&past_date, 10, 0, Calendar::Persian, now, &TEHRAN), Err(DateProblem::InPast));
    }

    /// AC-57: at 23:59 local time, "tomorrow" is the next local day, whatever UTC says.
    #[test]
    fn tomorrow_follows_the_local_day() {
        let late = at(saturday(), 23, 59);
        assert_eq!(TEHRAN.to_local(late).date, saturday());
        let resolved = resolve(&parts(r#"{"relativeDays":1}"#), 10, 0, Calendar::Persian, late, &TEHRAN).unwrap();
        assert_eq!(resolved.local.date, persian(1405, 9, 29));
        assert_eq!(utc_offset_minutes(&TEHRAN, late), 210);
    }

    #[test]
    fn the_computers_zone_round_trips() {
        let db = Connection::open_in_memory().unwrap();
        let zone = SqliteZone(&db);
        let local = LocalDateTime { date: persian(1405, 9, 29), hour: 10, minute: 0 };
        let millis = zone.to_millis(local).unwrap();
        assert_eq!(zone.to_local(millis), local);
        let (start, end) = day_range(local.date, &zone).unwrap();
        assert!(start <= millis && millis < end);
        assert_eq!(end - start, DAY_MS);
    }
}

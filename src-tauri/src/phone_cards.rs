//! What the phone gets of a payment card (mobile FR-117, FR-118): the same card with every amount as finished text, so
//! that the phone computes none. The words and units are those of the language file, joined as the page joins them
//! (src/i18n/number-words.ts, src/i18n/currency.ts).

use std::collections::HashMap;
use std::sync::LazyLock;

use phone_protocol::to_phone as phone;
use serde::Deserialize;

use crate::assistant::Event;
use crate::assistant_payment::{Currency, FormReason, PaymentCard};
use crate::assistant_run::{Card, PatientView};
use crate::phone_channel::PhoneEvent;

/// The phone app has this language only.
static TEXTS: LazyLock<Texts> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../src/locales/fa.json")).expect("the language file has the number words"));

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Texts {
    number_words: NumberWords,
    currency: Units,
}

#[derive(Deserialize)]
struct Units {
    amount: String,
    #[serde(rename = "IRT")]
    toman: String,
    #[serde(rename = "IRR")]
    rial: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NumberWords {
    zero: String,
    units: HashMap<String, String>,
    tens: HashMap<String, String>,
    hundreds: HashMap<String, String>,
    tens_and_unit: String,
    tens_and_one: String,
    hundreds_and_rest: String,
    scales: HashMap<String, Scale>,
}

#[derive(Deserialize)]
struct Scale {
    one: String,
    other: String,
    join: String,
}

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(template.to_owned(), |text, (name, value)| text.replace(&format!("{{{{{name}}}}}"), value))
}

impl NumberWords {
    fn below_thousand(&self, n: u64) -> String {
        let (hundreds, rest) = (n / 100, n % 100);
        let word = |words: &HashMap<String, String>, n: u64| words.get(&n.to_string()).cloned().unwrap_or_default();
        let rest = match (rest, rest % 10) {
            (0, _) => String::new(),
            (1..20, _) => word(&self.units, rest),
            (_, 0) => word(&self.tens, rest / 10),
            (_, 1) => fill(&self.tens_and_one, &[("tens", &word(&self.tens, rest / 10))]),
            (_, unit) => fill(&self.tens_and_unit, &[("tens", &word(&self.tens, rest / 10)), ("unit", &word(&self.units, unit))]),
        };
        match (hundreds, rest.is_empty()) {
            (0, _) => rest,
            (_, true) => word(&self.hundreds, hundreds),
            (_, false) => fill(&self.hundreds_and_rest, &[("hundreds", &word(&self.hundreds, hundreds)), ("rest", &rest)]),
        }
    }

    /// Empty when too large to spell.
    fn spell(&self, n: u64) -> String {
        if n == 0 {
            return self.zero.clone();
        }
        let mut parts = Vec::new();
        let (mut left, mut scale) = (n, 0);
        while left > 0 {
            parts.push((scale, left % 1000));
            (left, scale) = (left / 1000, scale + 1);
        }
        let mut words = String::new();
        let mut join = "";
        for (scale, part) in parts.into_iter().rev().filter(|(_, part)| *part > 0) {
            words.push_str(join);
            if scale == 0 {
                words.push_str(&self.below_thousand(part));
                continue;
            }
            let Some(names) = self.scales.get(&scale.to_string()) else { return String::new() };
            words.push_str(&if part == 1 { names.one.clone() } else { fill(&names.other, &[("count", &self.below_thousand(part))]) });
            join = &names.join;
        }
        words
    }
}

/// `rials`, which are never below 0 here, as a whole number of `currency`.
fn shown(rials: f64, currency: Currency) -> u64 {
    let per_unit = if currency == Currency::Toman { 10.0 } else { 1.0 };
    (rials / per_unit).round() as u64
}

fn with_unit(amount: &str, currency: Currency) -> String {
    let units = &TEXTS.currency;
    fill(&units.amount, &[("amount", amount), ("unit", if currency == Currency::Toman { &units.toman } else { &units.rial })])
}

/// «۲٬۰۰۰٬۰۰۰ تومان»
fn figure(rials: f64, currency: Currency) -> String {
    let digits = shown(rials, currency).to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            text.push('\u{66c}');
        }
        text.push(digit.to_digit(10).and_then(|digit| char::from_u32(0x6f0 + digit)).unwrap_or(digit));
    }
    with_unit(&text, currency)
}

fn amount(rials: f64, currency: Currency) -> phone::Amount {
    let other = if currency == Currency::Toman { Currency::Rial } else { Currency::Toman };
    phone::Amount {
        main: figure(rials, currency),
        words: with_unit(&TEXTS.number_words.spell(shown(rials, currency)), currency),
        other: Some(figure(rials, other)),
    }
}

fn balance(rials: f64, currency: Currency) -> phone::Balance {
    phone::Balance { amount: figure(rials.abs(), currency), credit: rials < 0.0 }
}

fn patient(patient: PatientView) -> phone::Patient {
    phone::Patient {
        id: patient.id,
        first_name: patient.first_name,
        last_name: patient.last_name,
        father_name: patient.father_name,
        file_number: patient.file_number,
        masked_phone: patient.masked_phone,
        next_appointment: patient.next_appointment,
    }
}

/// `currency`: what the page shows amounts in; a payment needs one of the two.
fn payment(card: PaymentCard, currency: Currency) -> phone::Payment {
    let text = |rials| amount(rials, currency);
    match card {
        PaymentCard::Amount { patient: of, options, none_token } => phone::Payment::Amount {
            patient: patient(of),
            options: options.into_iter().map(|it| phone::AmountOption { token: it.token, amount: amount(it.amount, it.unit) }).collect(),
            none_token,
        },
        PaymentCard::Confirm { token, patient: of, amount, method, debt, excess, repeated, changed } => phone::Payment::Confirm {
            token,
            patient: patient(of),
            amount: text(amount),
            method: method.map(Into::into),
            debt: balance(debt, currency),
            remainder: balance(debt - amount, currency),
            excess: (excess > 0.0).then(|| figure(excess, currency)),
            repeated: repeated.map(|it| phone::Repeated { at: it.at, recorded_by: it.recorded_by }),
            changed,
        },
        PaymentCard::Form { patient: of, reason, amount, .. } => phone::Payment::Form {
            patient: patient(of),
            reason: match reason {
                FormReason::Refund => phone::FormReason::Refund,
                FormReason::Discount => phone::FormReason::Discount,
                FormReason::OtherDay => phone::FormReason::OtherDay,
                FormReason::Photo => phone::FormReason::Photo,
                FormReason::Amount => phone::FormReason::Amount,
                FormReason::Edit => phone::FormReason::Edit,
            },
            amount: amount.map(text),
        },
        PaymentCard::Recorded { patient: of, amount, method, paid_at, undo_token, undo_until, .. } => {
            phone::Payment::Recorded { patient: patient(of), amount: text(amount), method, paid_at, undo_token, undo_until }
        }
        PaymentCard::Undone { patient: of, amount, .. } => phone::Payment::Undone { patient: patient(of), amount: text(amount) },
        PaymentCard::Cancelled { patient: of, amount } => phone::Payment::Cancelled { patient: patient(of), amount: text(amount) },
    }
}

/// `event` as the phone gets it.
pub fn for_phone(event: Event, currency: Option<Currency>) -> PhoneEvent {
    match event {
        Event::Card { call_id, card: Card::Payment(card) } => {
            let card = phone::Card::Payment(payment(card, currency.unwrap_or(Currency::Toman)));
            PhoneEvent::Payment(phone::Event::Card { call_id, card })
        }
        event => PhoneEvent::Same(event),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page's own way of writing them.
    #[test]
    fn amounts_are_written_as_on_the_page() {
        let texts = |rials, currency| {
            let amount = amount(rials, currency);
            (amount.main, amount.words, amount.other.unwrap())
        };
        let toman = texts(23_500_000.0, Currency::Toman);
        assert_eq!(toman.0, "۲٬۳۵۰٬۰۰۰ تومان");
        assert_eq!(toman.1, "دو میلیون و سیصد و پنجاه هزار تومان");
        assert_eq!(toman.2, "۲۳٬۵۰۰٬۰۰۰ ریال");
        let rial = texts(1_210.0, Currency::Rial);
        assert_eq!(rial, ("۱٬۲۱۰ ریال".into(), "یک هزار و دویست و ده ریال".into(), "۱۲۱ تومان".into()));
        assert_eq!(texts(0.0, Currency::Toman).1, "صفر تومان");
        let credit = balance(-5_000.0, Currency::Toman);
        assert_eq!((credit.amount.as_str(), credit.credit), ("۵۰۰ تومان", true));
    }
}

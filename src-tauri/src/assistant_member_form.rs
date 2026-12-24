//! What «دندان هوشمند» may write into the "add colleague" form (FR-115). It opens the form and saves
//! nothing: the colleague completes it, starting with the national code, which is never filled in.

use crate::assistant_run::{self as run, Card};
use crate::person::latin_digits;

/// A medical council code of exactly this many digits could be a national code.
const NATIONAL_CODE_DIGITS: usize = 10;

/// `text` split into its numbers; digits joined only by spaces, dashes, dots or brackets are one number of
/// several groups, as people write phone numbers.
fn numbers(text: &str) -> Vec<Vec<String>> {
    let mut numbers = vec![vec![String::new()]];
    for c in latin_digits(text).chars() {
        let number = numbers.last_mut().expect("starts with one");
        if c.is_ascii_digit() {
            number.last_mut().expect("starts with one").push(c);
        } else if matches!(c, ' ' | '-' | '.' | '(' | ')') {
            number.push(String::new());
        } else {
            numbers.push(vec![String::new()]);
        }
    }
    for number in &mut numbers {
        number.retain(|group| !group.is_empty());
    }
    numbers
}

/// Whether the digits of `value` stand unchanged in `message`: whole groups, so a part of a longer
/// number never matches (AC-221).
fn is_in(message: &str, value: &str) -> bool {
    let digits: String = latin_digits(value).chars().filter(char::is_ascii_digit).collect();
    !digits.is_empty()
        && numbers(message).iter().any(|groups| {
            (0..groups.len()).any(|from| (from + 1..=groups.len()).any(|to| groups[from..to].concat() == digits))
        })
}

/// An Iranian mobile number with its 0 or country code. Without them its 10 digits could be a national code.
fn is_mobile(value: &str) -> bool {
    let digits: String = latin_digits(value).chars().filter(char::is_ascii_digit).collect();
    ["0098", "98", "0"].iter().any(|prefix| digits.strip_prefix(prefix).is_some_and(|rest| rest.len() == 10 && rest.starts_with('9')))
}

/// The card that opens the form, with only what the colleague's own `message` holds.
pub fn card(message: &str, doctor: bool, full_name: Option<&str>, mobile: Option<&str>, medical_code: Option<&str>) -> Card {
    let digits = |code: &str| latin_digits(code).chars().filter(char::is_ascii_digit).count();
    Card::MemberForm {
        doctor,
        full_name: full_name.map(run::without_titles).unwrap_or_default(),
        mobile: mobile.filter(|mobile| is_mobile(mobile) && is_in(message, mobile)).map(latin_digits).unwrap_or_default(),
        medical_code: medical_code
            .filter(|code| digits(code) != NATIONAL_CODE_DIGITS && is_in(message, code))
            .map(|code| latin_digits(code.trim()))
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(message: &str, name: &str, mobile: &str, code: &str) -> (String, String, String) {
        match card(message, true, Some(name), Some(mobile), Some(code)) {
            Card::MemberForm { full_name, mobile, medical_code, .. } => (full_name, mobile, medical_code),
            card => panic!("{card:?}"),
        }
    }

    /// AC-220, AC-221: only what the colleague wrote, digit by digit.
    #[test]
    fn numbers_come_from_the_colleagues_message_only() {
        let message = "دکتر علی رضایی رو اضافه کن، نظام پزشکی ۱۲۳۴۵، موبایل ۰۹۱۲ ۰۰۰ ۱۲۳۴";
        assert_eq!(filled(message, "دکتر علی رضایی", "09120001234", "12345"), ("علی رضایی".into(), "09120001234".into(), "12345".into()));
        assert_eq!(filled(message, "علی رضایی", "09120001235", "123456"), ("علی رضایی".into(), String::new(), String::new()), "invented");
        assert_eq!(filled(message, "علی رضایی", "9120001234", "2345"), ("علی رضایی".into(), String::new(), String::new()), "only a part");
        assert_eq!(filled("علی رضایی", "رضایی", "", ""), ("رضایی".into(), String::new(), String::new()));
    }

    /// A national code is never filled in, whatever the model calls it.
    #[test]
    fn a_national_code_is_never_filled_in() {
        for code in ["0012345679", "9123456789"] {
            let message = format!("دکتر رضایی رو اضافه کن، کد ملی {code}");
            let (_, mobile, medical_code) = filled(&message, "رضایی", code, code);
            assert_eq!((mobile.as_str(), medical_code.as_str()), ("", ""), "{code}");
            assert_eq!(filled(&message, "رضایی", &format!("0{code}"), "").1, "", "nor with a 0 the colleague did not write");
        }
    }
}

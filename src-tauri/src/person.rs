//! How people (user accounts and patients) are identified, the same way as on the
//! server (PersonIdentity in dental-server/proto/dental/v1/person.proto): by one
//! identification code, e.g. a national ID or any other official code. Nationality
//! is not recorded.

use crate::message::Message;
use crate::proto::PersonIdentity;
use crate::suppliers::name_key;

/// Persian and Arabic-Indic digits typed on a Persian keyboard become ASCII digits.
pub fn latin_digits(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8),
            '٠'..='٩' => char::from(b'0' + (c as u32 - '٠' as u32) as u8),
            _ => c,
        })
        .collect()
}

/// Checks and normalizes an identification code: ASCII digits, uppercase letters,
/// no spaces or dashes, 5 to 20 of them (the server's pattern ^[A-Z0-9]{5,20}$).
pub fn normalize(code: &str) -> Result<String, Message> {
    let code: String = latin_digits(code).chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    let code = code.to_ascii_uppercase();
    if !(5..=20).contains(&code.len()) || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(Message::new("person.errors.invalidIdentityCode"));
    }
    Ok(code)
}

/// A checked identity, as the server takes it.
pub fn to_proto(code: &str) -> Result<PersonIdentity, Message> {
    Ok(PersonIdentity { number: normalize(code)? })
}

/// A name as searches compare it (FR-17): `suppliers::name_key`, which must stay the server's
/// supplier key, after folding what it leaves alone: teh marbuta and hamza forms, ZWJ and
/// diacritics. Compare `compact` forms too, so that "عبد الله" finds "عبدالله".
pub fn search_key(text: &str) -> String {
    let folded: String = text
        .chars()
        .filter_map(|c| match c {
            '\u{0629}' | '\u{06D5}' => Some('\u{0647}'),
            '\u{0623}' | '\u{0625}' | '\u{0622}' | '\u{0671}' => Some('\u{0627}'),
            '\u{0624}' => Some('\u{0648}'),
            '\u{0626}' => Some('\u{06CC}'),
            '\u{0621}' | '\u{200D}' | '\u{064B}'..='\u{065F}' | '\u{0670}' => None,
            c => Some(c),
        })
        .collect();
    name_key(&folded)
}

/// A `search_key` without its spaces.
pub fn compact(key: &str) -> String {
    key.chars().filter(|c| *c != ' ').collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_keys_fold_spelling_variants() {
        for (a, b) in [
            ("علي", "علی"),
            ("كريمي", "کریمی"),
            ("فاطمة", "فاطمه"),
            ("أحمد", "احمد"),
            ("آرش", "ارش"),
            ("مؤمن", "مومن"),
            ("رئوف", "ریوف"),
            ("احمدی\u{200C}نژاد", "احمدینژاد"),
            ("احمدی\u{200D}نژاد", "احمدینژاد"),
            ("محمّد", "محمد"),
            ("رضــا", "رضا"),
            ("پرونده ۱۲۳ و ١٢٣", "پرونده 123 و 123"),
            ("  رضا   احمدی ", "رضا احمدی"),
        ] {
            assert_eq!(search_key(a), search_key(b), "{a} / {b}");
        }
        assert_eq!(compact(&search_key("عبد الله")), compact(&search_key("عبدالله")));
        assert_ne!(search_key("عبد الله"), search_key("عبدالله"), "spaces stay in the key itself");
        // The supplier key is unchanged: it must equal the server's.
        assert_eq!(name_key("فاطمة"), "فاطمة");
    }

    #[test]
    fn codes_are_normalized() {
        assert_eq!(to_proto(" ۰۰۱۲۳۴۵۶۷۹ ").unwrap().number, "0012345679");
        assert_eq!(to_proto("ab-12345").unwrap().number, "AB12345");
        assert_eq!(normalize("0012345678").unwrap(), "0012345678", "no check digit");

        let key = |code: &str| normalize(code).unwrap_err().key;
        assert_eq!(key("AB12"), "person.errors.invalidIdentityCode", "too short");
        assert_eq!(key("A".repeat(21).as_str()), "person.errors.invalidIdentityCode", "too long");
        assert_eq!(key("AB12_345"), "person.errors.invalidIdentityCode");
        assert_eq!(key("کد۱۲۳۴۵"), "person.errors.invalidIdentityCode", "only English letters");
    }
}

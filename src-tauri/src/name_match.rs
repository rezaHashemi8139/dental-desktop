//! Names that are almost the one a colleague wrote (assistant_run.rs), for when no name has it as written.
//! A guess: whoever uses one asks the colleague before changing anything.

/// Whether `query` (a `person::compact` form) is one or more whole words of `name` (a
/// `person::search_key`) that follow each other, such as the last name alone.
pub fn has_words(name: &str, query: &str) -> bool {
    let words: Vec<&str> = name.split(' ').collect();
    (0..words.len()).any(|from| (from + 1..=words.len()).any(|to| words[from..to].concat() == query))
}

/// Whether `query` may have meant `name` (both a `person::search_key`): each of its words is almost a
/// word of the name, in any order, or words of it were split or joined.
pub fn similar(query: &str, name: &str) -> bool {
    let (query, name) = (fold_sounds(query), fold_sounds(name));
    let mut left: Vec<&str> = name.split(' ').collect();
    if respaced(&query, &left) {
        return true;
    }
    query.split(' ').all(|word| match left.iter().position(|candidate| similar_word(word, candidate)) {
        Some(found) => {
            left.swap_remove(found);
            true
        }
        None => false,
    })
}

/// Whether `query` without its spaces is almost some of the `name` words that follow each other, without theirs:
/// "بها دینی" and "بهاالدینی". Not for as many words as `query` has: each of those has to match by itself.
fn respaced(query: &str, name: &[&str]) -> bool {
    let count = query.split(' ').count();
    let query = query.replace(' ', "");
    (1..=name.len()).filter(|size| *size != count).any(|size| name.windows(size).any(|words| similar_word(&query, &words.concat())))
}

/// Persian letters that sound the same, as one letter: "ذاکری" and "زاکری".
fn fold_sounds(key: &str) -> String {
    key.chars()
        .map(|c| match c {
            'ذ' | 'ض' | 'ظ' => 'ز',
            'ص' | 'ث' => 'س',
            'ط' => 'ت',
            'غ' => 'ق',
            'ح' => 'ه',
            'ع' => 'ا',
            c => c,
        })
        .collect()
}

/// The same first letter, and at most as many typing mistakes as the shorter word's length allows:
/// short names a letter apart, such as "حسن" and "حسین", are different names.
fn similar_word(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let allowed = match a.len().min(b.len()) {
        0..=3 => 0,
        4..=6 => 1,
        _ => 2,
    };
    a.first() == b.first() && mistakes(&a, &b) <= allowed
}

/// Letters added, left out, changed or swapped with the next one (optimal string alignment).
fn mistakes(a: &[char], b: &[char]) -> usize {
    let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        table[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let changed = table[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut least = changed.min(table[i - 1][j] + 1).min(table[i][j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = least;
        }
    }
    table[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::person::search_key;

    fn alike(query: &str, name: &str) -> bool {
        similar(&search_key(query), &search_key(name))
    }

    #[test]
    fn whole_words_are_the_name_as_written() {
        let has = |query: &str, name: &str| has_words(&search_key(name), &crate::person::compact(&search_key(query)));
        for (query, name) in [("رضایی", "مریم رضایی"), ("مریم رضایی", "مریم رضایی"), ("عبد الله", "علی عبدالله"), ("علی زاده", "محمد علیزاده")] {
            assert!(has(query, name), "{query} / {name}");
        }
        for (query, name) in [("رضا", "مریم رضایی"), ("یم رضایی", "مریم رضایی"), ("علی رضایی", "علی اکبر رضایی")] {
            assert!(!has(query, name), "{query} / {name}");
        }
    }

    #[test]
    fn finds_names_written_a_little_differently() {
        for (query, name) in [
            ("بهادینی", "محمد بهاالدینی"),
            ("بهادینی", "بهاءالدینی"),
            ("زاکری", "ذاکری"),
            ("رضای", "مریم رضایی"),
            ("رضایی مریم", "مریم رضائی"),
            ("طهماسبی", "تهماسبی"),
            ("کرمیی", "کریمی"),
            ("علی رضا ذاکری", "علیرضا زاکری"),
            ("بها دینی", "محمد بهاالدینی"),
            ("مهدی زاد", "علی مهدیزاده"),
            ("امیرحسین احمد", "امیر حسین احمدی"),
        ] {
            assert!(alike(query, name), "{query} / {name}");
        }
    }

    #[test]
    fn keeps_different_names_apart() {
        for (query, name) in [
            ("احمدی", "محمدی"),
            ("کریمی", "رحیمی"),
            ("حسن", "حسین"),
            ("علی", "ولی"),
            ("سارا رضایی", "سحر رضایی"),
            ("مریم رضایی", "رضایی"),
            ("بهادینی", "بهرامی"),
        ] {
            assert!(!alike(query, name), "{query} / {name}");
        }
    }
}

//! Where each number in a framing came from.
//!
//! A pass can lift a real number out of the caller's text and misread what it
//! measures ("a refill has a cooldown of 10" became "10 paint per turn"). The
//! pass therefore copies out the phrase behind each number it relies on, and
//! code here does the rest: it finds every number the framing states, and keeps
//! a phrase only when it really occurs in the caller's text and holds that
//! number. A number left without one gets the clause around it when the
//! caller's texts state it exactly once ([`clause`]), and is marked otherwise.
//! Whether a phrase was *read* correctly is not decided here; the caller judges
//! that.
//!
//! A number written in words is often a count of the framing's own parts ("two
//! phases"), which some unrelated 2 of the caller's would seem to source. So
//! when the framing and implication write a value only in words and a word
//! follows it, a phrase or clause is kept only if it holds that word too,
//! ignoring case and a final `s`; `percent` also matches `%`. Digits, and
//! words that no word follows, need no such match.
//!
//! Known limits: a bare "one" is not counted as a number (it is mostly a
//! pronoun), nor are digits inside a name that starts with a letter ("utf8",
//! "H2O"), nor words such as "half" and "twice".

mod clause;

use serde::Serialize;

/// A longer "phrase" is a copy of the text, not a pointer into it.
const MAX_PHRASE_CHARS: usize = 300;

/// One number a perspective states, with the caller's words behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct NumberSource {
    /// The number as the framing or implication writes it.
    pub number: String,
    /// Phrases from `problem` or `context`, word for word, that hold this
    /// number. Compare them with how the framing uses the number: the server
    /// checks that the phrase exists, not that it was read correctly. When the
    /// pass gave none that could be kept and those texts state the number
    /// exactly once, with the same `%` or currency sign, this is the clause
    /// around it. When the framing and implication write the number only in
    /// words and a word follows it, a phrase is listed only if it holds that
    /// word too (singular or plural; "percent" also matches `%`).
    pub source_phrases: Vec<String>,
    /// True when no phrase was found: the number may be worked out, assumed
    /// or invented.
    pub unsourced: bool,
}

/// A number found in a text: its byte range and a comparable value.
#[derive(Debug, PartialEq, Eq)]
struct Found {
    start: usize,
    end: usize,
    value: String,
}

/// List each distinct number in `stated` with the `phrases` that hold it.
///
/// `sources` are the caller's texts. A phrase that occurs in none of them, or
/// that is only the number itself, supports nothing, and neither does one about
/// something else than a number written in words. A number with no phrase left
/// takes the clause of its one statement, if it has just one that passes too.
pub(super) fn trace(stated: &[&str], phrases: &[String], sources: &[&str]) -> Vec<NumberSource> {
    let phrases = checked_phrases(phrases, sources);
    let mut seen: Vec<String> = Vec::new();
    let mut traced = Vec::new();
    for text in stated {
        for found in numbers(text) {
            if seen.contains(&found.value) {
                continue;
            }
            let following = following_words(&found.value, stated);
            let same_thing = |phrase: &str| following.is_empty() || holds_any(phrase, &following);
            let mut source_phrases: Vec<String> = phrases
                .iter()
                .filter(|(phrase, values)| values.contains(&found.value) && same_thing(phrase))
                .map(|(phrase, _)| phrase.clone())
                .collect();
            if source_phrases.is_empty() {
                let clause = clause::only_statement(&found.value, stated, sources);
                source_phrases.extend(clause.filter(|clause| same_thing(clause)));
            }
            traced.push(NumberSource {
                number: text[found.start..found.end].to_string(),
                unsourced: source_phrases.is_empty(),
                source_phrases,
            });
            seen.push(found.value);
        }
    }
    traced
}

/// The words that follow `value` where `stated` writes it, each in its
/// [`singular`] form. Empty when `value` is written in digits anywhere there,
/// or no word follows it.
fn following_words(value: &str, stated: &[&str]) -> Vec<String> {
    let mut words = Vec::new();
    for text in stated {
        let tokens = tokens(text);
        for found in numbers(text).into_iter().filter(|n| n.value == value) {
            if text[found.start..].starts_with(|c: char| c.is_ascii_digit()) {
                return Vec::new();
            }
            let next = tokens.iter().find(|&&(from, _)| from >= found.end);
            if let Some(&(from, to)) = next {
                let word = &text[from..to];
                // Punctuation that ends a clause also parts the number from
                // what comes next; hyphens, quotes and emphasis do not.
                let beside = text[found.end..from]
                    .chars()
                    .all(|c| c.is_whitespace() || "-\u{2010}\u{2011}\"'`“‘(*_".contains(c));
                if beside && word.contains(char::is_alphabetic) {
                    words.push(singular(word));
                }
            }
        }
    }
    words
}

/// Whether `phrase` holds one of `words`, or a `%` for "percent".
fn holds_any(phrase: &str, words: &[String]) -> bool {
    tokens(phrase)
        .into_iter()
        .any(|(from, to)| words.contains(&singular(&phrase[from..to])))
        || (phrase.contains('%') && words.iter().any(|w| w == "percent"))
}

/// Lowercase and without a final `s`, so singular and plural compare equal.
fn singular(word: &str) -> String {
    let mut word = word.to_lowercase();
    if word.ends_with('s') {
        word.pop();
    }
    word
}

/// The phrases that occur in a source, each with the numbers it holds there.
fn checked_phrases(phrases: &[String], sources: &[&str]) -> Vec<(String, Vec<String>)> {
    let sources: Vec<(String, Vec<Found>)> = sources
        .iter()
        .map(|text| {
            let text = fold(text);
            let found = numbers(&text);
            (text, found)
        })
        .collect();
    let mut checked: Vec<(String, Vec<String>)> = Vec::new();
    for phrase in phrases {
        let Some(phrase) = found_form(phrase, &sources) else {
            continue;
        };
        let folded = fold(phrase);
        if phrase.chars().count() > MAX_PHRASE_CHARS
            || checked.iter().any(|(seen, _)| fold(seen) == folded)
        {
            continue;
        }
        let mut values: Vec<String> = Vec::new();
        for (text, found) in &sources {
            for (at, _) in text.match_indices(&folded) {
                let end = at + folded.len();
                // Read from the source, so a phrase cut inside "10" or
                // "2.5" does not turn into a different number.
                for number in found.iter().filter(|n| at <= n.start && n.end <= end) {
                    let says_more = text[at..number.start]
                        .chars()
                        .chain(text[number.end..end].chars())
                        .any(char::is_alphabetic);
                    if says_more && !values.contains(&number.value) {
                        values.push(number.value.clone());
                    }
                }
            }
        }
        if !values.is_empty() {
            checked.push((phrase.to_string(), values));
        }
    }
    checked
}

/// The form of `phrase` that a source holds: as written, or else without the
/// quote marks, brackets and sentence punctuation around it. `%`, `$` and `-`
/// carry meaning and are never stripped.
fn found_form<'a>(phrase: &'a str, sources: &[(String, Vec<Found>)]) -> Option<&'a str> {
    let wrapping = |c: char| {
        c.is_whitespace()
            || matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’')
            || matches!(c, '(' | ')' | '[' | ']' | '{' | '}')
            || matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '…')
    };
    let written = phrase.trim();
    [written, written.trim_matches(wrapping)]
        .into_iter()
        .find(|form| {
            let folded = fold(form);
            !folded.is_empty() && sources.iter().any(|(text, _)| text.contains(&folded))
        })
}

/// Lowercase with every run of whitespace as one space.
fn fold(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Every number in `text`, in order.
fn numbers(text: &str) -> Vec<Found> {
    let tokens = tokens(text);
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let parsed = digits(text, &tokens, i).or_else(|| words(text, &tokens, i));
        if let Some((used, value)) = parsed {
            found.push(Found {
                start: tokens[i].0,
                end: tokens[i + used - 1].1,
                value,
            });
            i += used;
        } else {
            i += 1;
        }
    }
    found
}

/// Split into words and written numbers, as byte ranges. A `.` or a
/// thousands `,` inside a number stays in it, and "30x20" is two numbers.
fn tokens(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let digit = |i: usize| chars.get(i).is_some_and(|(_, c)| c.is_ascii_digit());
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &(at, c)) in chars.iter().enumerate() {
        let after_digit = i > 0 && digit(i - 1);
        let joins = match c {
            '.' => after_digit && digit(i + 1),
            ',' => after_digit && (1..=3).all(|n| digit(i + n)) && !digit(i + 4),
            // "30x20", and the "x" of "x10".
            'x' | 'X' => !(digit(i + 1) && (after_digit || start.is_none())),
            _ => c.is_alphanumeric(),
        };
        if joins {
            start.get_or_insert(at);
        } else if let Some(from) = start.take() {
            tokens.push((from, at));
        }
    }
    if let Some(from) = start {
        tokens.push((from, text.len()));
    }
    tokens
}

/// A number written in digits at token `i`: tokens used and its value.
fn digits(text: &str, tokens: &[(usize, usize)], i: usize) -> Option<(usize, String)> {
    let token = &text[tokens[i].0..tokens[i].1];
    if !token.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let split = token
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(token.len());
    let (number, suffix) = token.split_at(split);
    if suffix.contains(|c: char| c.is_ascii_digit()) {
        return None; // "4f3a2b" is a name
    }
    let mut value = plain(number);
    if suffix.eq_ignore_ascii_case("k") {
        value = times(&value, 1_000);
    }
    let multiplier = suffix
        .is_empty()
        .then(|| tokens.get(i + 1))
        .flatten()
        .filter(|next| joined(text, tokens[i].1, next.0))
        .and_then(|next| scale(&text[next.0..next.1].to_lowercase()));
    Some(match multiplier {
        Some(multiplier) => (2, times(&value, multiplier)),
        None => (1, value),
    })
}

/// `1,000` and `1000` are one value, and so are `2.50` and `2.5`.
fn plain(number: &str) -> String {
    let number = number.replace(',', "");
    let number = match number.matches('.').count() {
        0 => number,
        1 => number
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string(),
        _ => return number, // a version such as 1.2.0
    };
    let trimmed = number.trim_start_matches('0');
    if trimmed.is_empty() || trimmed.starts_with('.') {
        format!("0{trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn times(value: &str, multiplier: u64) -> String {
    if let Some(product) = value
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(multiplier))
    {
        return product.to_string();
    }
    #[allow(clippy::cast_precision_loss)] // multipliers are at most 1e9
    value.parse::<f64>().map_or_else(
        |_| value.to_string(),
        |v| (v * multiplier as f64).to_string(),
    )
}

/// A number written in words from token `i`: tokens used and its value.
fn words(text: &str, tokens: &[(usize, usize)], i: usize) -> Option<(usize, String)> {
    let word = |j: usize| text[tokens[j].0..tokens[j].1].to_lowercase();
    let (mut total, mut group) = (0_u64, 0_u64);
    // What may follow: units only after a bare ten, and anything smaller
    // than the last scale after it.
    let (mut room, mut last_scale) = (u64::MAX, u64::MAX);
    let mut used = 0;
    let mut j = i;
    while j < tokens.len() {
        if j > i && !joined(text, tokens[j - 1].1, tokens[j].0) {
            break;
        }
        let current = word(j);
        if let Some(n) = small(&current) {
            if n >= room || (n == 0 && j > i) {
                break;
            }
            group += n;
            room = if n >= 20 { 10 } else { 0 };
        } else if current == "hundred" && group < 100 && last_scale > 100 {
            group = group.max(1) * 100;
            room = 100;
        } else if let Some(s) = scale(&current).filter(|&s| s > 100 && s < last_scale) {
            total += group.max(1) * s;
            group = 0;
            room = u64::MAX;
            last_scale = s;
        } else if current == "and"
            && j > i
            && scale(&word(j - 1)).is_some()
            && j + 1 < tokens.len()
            && small(&word(j + 1)).is_some_and(|n| n > 0)
        {
            j += 1;
            continue; // counted only if the number after it is taken
        } else {
            break;
        }
        j += 1;
        used = j - i;
    }
    if used == 0 || (used == 1 && word(i) == "one") {
        return None;
    }
    Some((used, (total + group).to_string()))
}

/// Whether only spaces or one hyphen separate two tokens.
fn joined(text: &str, end: usize, start: usize) -> bool {
    let gap = &text[end..start];
    gap == "-" || (!gap.is_empty() && gap.chars().all(char::is_whitespace))
}

fn scale(word: &str) -> Option<u64> {
    Some(match word {
        "hundred" => 100,
        "thousand" => 1_000,
        "million" => 1_000_000,
        "billion" => 1_000_000_000,
        _ => return None,
    })
}

fn small(word: &str) -> Option<u64> {
    const UNITS: [&str; 20] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 8] = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    let place = |list: &[&str]| list.iter().position(|w| *w == word).map(|p| p as u64);
    place(&UNITS).or_else(|| place(&TENS).map(|p| (p + 2) * 10))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

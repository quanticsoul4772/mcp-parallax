//! Where each number in a framing came from.
//!
//! A pass can lift a real number out of the caller's text and misread what it
//! measures ("a refill has a cooldown of 10" became "10 paint per turn"). The
//! pass therefore copies out the phrase behind each number it relies on, and
//! code here does the rest: it finds every number the framing states, keeps a
//! phrase only when it really occurs in the caller's text and holds that
//! number, and marks every number left without one. Whether the phrase was
//! *read* correctly is not decided here; the caller judges that.
//!
//! Known limits: a bare "one" is not counted as a number (it is mostly a
//! pronoun), nor are digits inside a name that starts with a letter ("utf8",
//! "H2O"), nor words such as "half" and "twice".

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
    /// checks that the phrase exists, not that it was read correctly.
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
/// that is only the number itself, supports nothing.
pub(super) fn trace(stated: &[&str], phrases: &[String], sources: &[&str]) -> Vec<NumberSource> {
    let phrases = checked_phrases(phrases, sources);
    let mut seen: Vec<String> = Vec::new();
    let mut traced = Vec::new();
    for text in stated {
        for found in numbers(text) {
            if seen.contains(&found.value) {
                continue;
            }
            let source_phrases: Vec<String> = phrases
                .iter()
                .filter(|(_, values)| values.contains(&found.value))
                .map(|(phrase, _)| phrase.clone())
                .collect();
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
mod tests {
    use super::*;

    fn values(text: &str) -> Vec<String> {
        numbers(text).into_iter().map(|n| n.value).collect()
    }

    fn traced(stated: &str, phrases: &[&str], source: &str) -> Vec<NumberSource> {
        let phrases: Vec<String> = phrases.iter().map(|p| (*p).to_string()).collect();
        trace(&[stated], &phrases, &[source])
    }

    #[test]
    fn numbers_in_digits_are_found() {
        for (text, expected) in [
            ("costs $1,000, or 2.50 each.", vec!["1000", "2.5"]),
            ("10, 20 and 30%", vec!["10", "20", "30"]),
            (
                "a 30x20 map, x10 damage, 5x faster",
                vec!["30", "20", "10", "5"],
            ),
            ("patch 1.2.0 in 2025", vec!["1.2.0", "2025"]),
            (
                "5k rows, 3 million users, 2.5 million",
                vec!["5000", "3000000", "2500000"],
            ),
            ("20-30 rounds in 90s", vec!["20", "30", "90"]),
            ("007 and 0.50 and 0", vec!["7", "0.5", "0"]),
        ] {
            assert_eq!(values(text), expected, "{text}");
        }
    }

    #[test]
    fn numbers_in_words_are_found() {
        for (text, expected) in [
            ("Ten paint per turn", vec!["10"]),
            ("twenty-five rounds, four soldiers", vec!["25", "4"]),
            ("two hundred and five", vec!["205"]),
            ("a hundred and more", vec!["100"]),
            ("three thousand two hundred", vec!["3200"]),
            ("one hundred", vec!["100"]),
            ("two three", vec!["2", "3"]),
            ("ten twenty", vec!["10", "20"]),
        ] {
            assert_eq!(values(text), expected, "{text}");
        }
    }

    #[test]
    fn names_and_the_pronoun_one_are_not_numbers() {
        for text in [
            "one of them, no one",
            "utf8 and H2O",
            "commit 4f3a2b",
            "tens of men",
        ] {
            assert!(values(text).is_empty(), "{text}: {:?}", values(text));
        }
    }

    /// The case that led to this: 10 is a cooldown in the rules and an amount
    /// in the framing. The phrase puts the two side by side.
    #[test]
    fn a_misread_number_is_returned_beside_the_words_it_came_from() {
        let out = traced(
            "Robots refill ten paint per turn",
            &["a refill has  a cooldown of 10"],
            "Rules: a refill has a cooldown\nof 10. Moving costs 5.",
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].number, "ten");
        assert_eq!(out[0].source_phrases, ["a refill has  a cooldown of 10"]);
        assert!(!out[0].unsourced);
    }

    #[test]
    fn a_number_without_a_checked_phrase_is_marked() {
        let source = "a refill has a cooldown of 10 and range 2.5";
        for (why, phrases) in [
            ("no phrase", vec![]),
            ("not in the text", vec!["a refill gives 10 paint"]),
            ("only the number", vec!["10"]),
            ("holds no such number", vec!["a refill has a cooldown"]),
            ("cut inside the number", vec!["a cooldown of 1"]),
        ] {
            let out = traced("Refill 10 at a time", &phrases, source);
            assert_eq!(out.len(), 1, "{why}");
            assert!(
                out[0].unsourced && out[0].source_phrases.is_empty(),
                "{why}"
            );
        }
        // "5" is not a number of this text, although "5" ends "range 2.5".
        assert!(traced("5 steps", &["5"], source)[0].unsourced);
        assert!(traced("0 steps and 0", &["0 and range"], source)[0].unsourced);
    }

    #[test]
    fn punctuation_is_stripped_only_when_the_text_lacks_the_phrase() {
        let source = "The log says \"exit code 0\" (twice). Fees are $5 - 10% off.";
        for (phrase, found) in [
            ("says \"exit code 0\"", "says \"exit code 0\""),
            ("\"exit code 0\"", "\"exit code 0\""),
            ("`exit code 0`?!", "exit code 0"),
            ("[exit code 0]:", "exit code 0"),
            ("...exit code 0…", "exit code 0"),
            ("{“Fees are $5”},", "Fees are $5"),
        ] {
            let out = traced("0 and 5", &[phrase], source);
            let phrases: Vec<&String> = out.iter().flat_map(|n| &n.source_phrases).collect();
            assert_eq!(phrases, [found], "{phrase}");
        }
        // Signs that carry meaning stay, so these are not in the text.
        for phrase in ["%exit code 0", "exit code 0-", "$exit code 0"] {
            assert!(traced("0", &[phrase], source)[0].unsourced, "{phrase}");
        }
        // Stripping the point must not cut "0.5" down to "5".
        assert!(traced("5", &[".5 seconds."], "wait 0.5 seconds")[0].unsourced);
    }

    #[test]
    fn two_wrappings_of_one_phrase_are_listed_once() {
        let out = traced(
            "10 turns",
            &["cooldown of 10.", "(cooldown of 10)", "cooldown of 10"],
            "a cooldown of 10 turns",
        );
        assert_eq!(out[0].source_phrases, ["cooldown of 10"]);
    }

    #[test]
    fn a_phrase_as_long_as_the_text_is_not_a_source() {
        let source = format!("cooldown of 10 {}", "word ".repeat(100));
        assert!(traced("10 turns", &[&source], &source)[0].unsourced);
    }

    #[test]
    fn a_repeated_number_is_listed_once_with_every_phrase_that_holds_it() {
        let out = trace(
            &["10 turns cost 10", "so ten is 7 more"],
            &["cooldown of 10".into(), "costs 10 paint".into()],
            &["a cooldown of 10", "it costs 10 paint"],
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].source_phrases, ["cooldown of 10", "costs 10 paint"]);
        assert_eq!((out[1].number.as_str(), out[1].unsourced), ("7", true));
    }
}

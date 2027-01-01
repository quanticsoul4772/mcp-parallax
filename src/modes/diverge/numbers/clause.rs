//! The source phrase the server finds itself, for a number the model gave no
//! usable one for.
//!
//! It is the clause around the number, and only when the caller's texts state
//! that number exactly once, with the `%` or currency sign the framing gives it:
//! a second statement could be about something else. The words "percent" and
//! "dollars" are not signs, except that a number written only in words and
//! followed by "percent" may be sourced by a `%`.

use super::{following_words, numbers, tokens, Found, MAX_PHRASE_CHARS};

/// The clause of `sources` that states `value`, when they state it exactly
/// once, every statement of it in `stated` has the same sign as that one, and
/// the clause says more than the number and is short enough to be a phrase.
pub(super) fn only_statement(value: &str, stated: &[&str], sources: &[&str]) -> Option<String> {
    let mut places: Vec<(&str, Found)> = Vec::new();
    for &text in sources {
        let found = numbers(text).into_iter().filter(|n| n.value == value);
        places.extend(found.map(|n| (text, n)));
    }
    let [(text, found)] = places.as_slice() else {
        return None;
    };
    let there = sign(text, found);
    let in_percent = following_words(value, stated)
        .iter()
        .any(|w| w == "percent");
    let another_sign = stated.iter().any(|said| {
        numbers(said).iter().any(|n| {
            let here = sign(said, n);
            let spelled_out = in_percent && here.is_none() && there == Some('%');
            n.value == value && here != there && !spelled_out
        })
    });
    if another_sign {
        return None;
    }
    let (start, end) = bounds(text, found);
    let says_more = text[start..found.start]
        .chars()
        .chain(text[found.end..end].chars())
        .any(char::is_alphabetic);
    let clause = text[start..end].trim();
    (says_more && clause.chars().count() <= MAX_PHRASE_CHARS).then(|| clause.to_string())
}

/// The byte range of the clause around `found`. Clauses end at `. ; : , ! ?`
/// and line breaks, but not at a `.` or `,` inside a number.
fn bounds(text: &str, found: &Found) -> (usize, usize) {
    let tokens = tokens(text);
    let ends = |&(at, c): &(usize, char)| {
        matches!(c, '.' | ';' | ':' | ',' | '!' | '?' | '\n' | '\r')
            // A token holds one of these marks only inside a number.
            && !tokens.iter().any(|&(from, to)| from <= at && at < to)
            // The point of ".5" starts its token, so is not inside it.
            && !(c == '.' && text[at + 1..].starts_with(|next: char| next.is_ascii_digit()))
    };
    let before = text[..found.start].char_indices().rev().find(ends);
    let after = text[found.end..]
        .char_indices()
        .map(|(at, c)| (found.end + at, c))
        .find(ends);
    (
        before.map_or(0, |(at, c)| at + c.len_utf8()),
        after.map_or(text.len(), |(at, _)| at),
    )
}

/// The `%` or currency sign written on a number, if any.
fn sign(text: &str, found: &Found) -> Option<char> {
    let after = text[found.end..].trim_start_matches(gap);
    if after.starts_with('%') {
        return Some('%');
    }
    // "$5" or "$ 5", but not the "€" that closes "5 € and".
    let head = &text[..found.start];
    let before = head.trim_end_matches(gap);
    let leading = before.chars().next_back().filter(|&c| {
        currency(c)
            && (before.len() == head.len()
                || !before[..before.len() - c.len_utf8()]
                    .trim_end_matches(gap)
                    .ends_with(|d: char| d.is_ascii_digit()))
    });
    if leading.is_some() {
        return leading;
    }
    // "5€" or "5 €", but not the "$" that opens a following "$10".
    let trailing = after.chars().next().filter(|&c| currency(c))?;
    let rest = after[trailing.len_utf8()..].trim_start_matches(gap);
    (!rest.starts_with(|d: char| d.is_ascii_digit())).then_some(trailing)
}

/// Space that may stand between a number and its sign, within one line.
fn gap(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{a0}')
}

fn currency(c: char) -> bool {
    matches!(
        c,
        '$' | '¢' | '£' | '¤' | '¥' | '฿' | '\u{20a0}'..='\u{20cf}'
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// The clause for the first number of `stated`.
    fn clause_for(stated: &str, sources: &[&str]) -> Option<String> {
        let value = numbers(stated)[0].value.clone();
        only_statement(&value, &[stated], sources)
    }

    #[test]
    fn a_mark_or_line_break_ends_the_clause() {
        for (source, expected) in [
            ("Rules\nwait 10 turns\r\nthen fire", "wait 10 turns"),
            ("Why? wait 10 turns! Yes", "wait 10 turns"),
            ("first; wait 10 turns: always", "wait 10 turns"),
            ("patch 1.2.0 waits 10 turns", "patch 1.2.0 waits 10 turns"),
            ("wait .5 then 10 turns", "wait .5 then 10 turns"),
        ] {
            let clause = clause_for("10", &[source]);
            assert_eq!(clause.as_deref(), Some(expected), "{source}");
        }
    }

    #[test]
    fn the_sign_must_be_the_one_the_framing_gives() {
        for (stated, source) in [
            ("$5", "a refill costs $ 5"),
            ("5 €", "a refill costs 5€"),
            ("5", "pay 5 $10 now"),
            ("70 %", "paint 70% of it"),
        ] {
            assert!(
                clause_for(stated, &[source]).is_some(),
                "{stated}: {source}"
            );
        }
        for (stated, source) in [
            ("5", "a refill costs 5€"),
            ("€5", "a refill costs $5"),
            ("10", "pay 5 $10 now"),
            ("70% of 70 turns", "paint 70% of it"),
        ] {
            assert!(
                clause_for(stated, &[source]).is_none(),
                "{stated}: {source}"
            );
        }
    }

    #[test]
    fn two_statements_across_the_texts_are_no_source() {
        assert!(clause_for("10", &["wait 10 turns", "move ten steps"]).is_none());
    }
}

//! What a `decide` result says about the facts behind it: the input's
//! statements the scores rest on, the slant in the input, the facts it does not
//! give, and the server-written caution.
//!
//! `decide` cannot check a fact. The passes only name what their scores depend
//! on, and nothing here changes a score, the winner or the confidence.

use super::DecideResult;
use serde_json::{json, Value};
use std::collections::HashSet;

/// The lists each pass fills about the input's facts: field name and the
/// description the model is sent.
pub(super) const FACT_LISTS: [(&str, &str); 4] = [
    (
        "relies_on_asserted",
        "Statements from the input that the scores depend on and it does not show to be true.",
    ),
    (
        "relies_on_shown",
        "Statements from the input that the scores depend on and it gives a source, number or observation for.",
    ),
    (
        "slant",
        "Ways the input pushes toward or against an option without showing why.",
    ),
    (
        "missing_facts",
        "Facts not given that could put a different option on top.",
    ),
];

/// Most statements a result lists as relied on, asserted and shown each.
const RELIES_ON_MAX: usize = 6;

/// Most entries a result lists as slant, and as missing facts.
const NOTES_MAX: usize = 3;

/// A lead under this many points is not a stable ranking.
const STABLE_LEAD_MIN: f64 = 10.0;

/// Pairs of quote marks that may surround a copied statement.
const QUOTE_PAIRS: [(char, char); 4] = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')];

/// The strings in one list of a reply. A list that is absent or not an array,
/// and an entry that is not a string, are read as empty: the lists are advice.
pub(super) fn read_list(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |entries| {
        entries
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

/// Make each fact list of a reply a list of strings before the format is
/// checked, so that none can cause the retry or an error.
pub(super) fn tidy_lists(answer: &mut Value) {
    if answer.is_object() {
        for (name, _) in FACT_LISTS {
            let entries = read_list(&answer[name]);
            answer[name] = json!(entries);
        }
    }
}

/// Both passes' entries, taken in turn with the listed order's first. Entries
/// are trimmed and blanks dropped before the turns are taken; one whose `key`
/// is in `seen` or matches an earlier entry is dropped, and the first `max`
/// are kept.
pub(super) fn merge_in_turn(
    listed: Vec<String>,
    reversed: Vec<String>,
    key: fn(&str) -> String,
    mut seen: HashSet<String>,
    max: usize,
) -> Vec<String> {
    let trimmed = |list: Vec<String>| {
        list.into_iter()
            .map(|entry| entry.trim().to_string())
            .filter(|entry| !key(entry).is_empty())
            .collect::<Vec<_>>()
    };
    let (a, b) = (trimmed(listed), trimmed(reversed));
    let turns = a.len().max(b.len());
    let (mut a, mut b) = (a.into_iter(), b.into_iter());
    (0..turns)
        .flat_map(|_| [a.next(), b.next()])
        .flatten()
        .filter(|entry| seen.insert(key(entry)))
        .take(max)
        .collect()
}

/// Statements that read the same under this are one statement: case,
/// surrounding quote marks and a trailing full stop do not count.
fn statement_key(entry: &str) -> String {
    let mut text = entry.trim();
    while let Some(bare) = text.strip_suffix('.').or_else(|| unquoted(text)) {
        text = bare.trim();
    }
    text.to_lowercase()
}

/// `text` without the pair of quote marks around it, if it has one.
fn unquoted(text: &str) -> Option<&str> {
    QUOTE_PAIRS
        .iter()
        .find_map(|&(open, close)| text.strip_prefix(open)?.strip_suffix(close))
}

/// The statements relied on, asserted then shown, each given as the listed
/// pass's list and the reversed pass's. One that either pass called asserted is
/// not listed as shown.
pub(super) fn merge_relies_on(
    asserted: [Vec<String>; 2],
    shown: [Vec<String>; 2],
) -> (Vec<String>, Vec<String>) {
    let unshown: HashSet<String> = asserted
        .iter()
        .flatten()
        .map(|entry| statement_key(entry))
        .collect();
    // Taken out before the turns, so that the spelling kept for a shown
    // statement is not decided by entries that are never listed.
    let [shown_listed, shown_reversed] = shown.map(|list| {
        list.into_iter()
            .filter(|entry| !unshown.contains(&statement_key(entry)))
            .collect::<Vec<_>>()
    });
    let [listed, reversed] = asserted;
    (
        merge_in_turn(
            listed,
            reversed,
            statement_key,
            HashSet::new(),
            RELIES_ON_MAX,
        ),
        merge_in_turn(
            shown_listed,
            shown_reversed,
            statement_key,
            HashSet::new(),
            RELIES_ON_MAX,
        ),
    )
}

/// Both passes' slant, or missing facts.
pub(super) fn merge_notes(listed: Vec<String>, reversed: Vec<String>) -> Vec<String> {
    merge_in_turn(listed, reversed, statement_key, HashSet::new(), NOTES_MAX)
}

/// Why the recommendation should not be taken as it stands, or `None`. `lead`
/// is the averaged gap between the top two, and `spread` the larger of their
/// two spreads.
pub(super) fn caution(result: &DecideResult, lead: f64, spread: i64) -> Option<String> {
    #[allow(clippy::cast_precision_loss)] // a spread is 0..=100, exact in f64
    let within_spread = lead <= spread as f64;
    let mut sentences = Vec::new();
    if result.order_changed_winner {
        sentences.push(
            "The ranking is not stable: listing the options in the other order put a different \
             option on top."
                .to_string(),
        );
    } else if lead < STABLE_LEAD_MIN || within_spread {
        sentences.push(format!(
            "The ranking is not stable: the lead is {lead} points and the top two scores moved by \
             up to {spread} points between the two orders."
        ));
    }
    if !result.relies_on_asserted.is_empty() {
        sentences.push(
            "The scores rest on statements the input asserts without showing them \
             (relies_on_asserted): check them first."
                .to_string(),
        );
    }
    if !result.slant.is_empty() {
        sentences.push(
            "The input pushes toward or against an option (slant): reword it neutrally and call \
             again."
                .to_string(),
        );
    }
    if !result.missing_facts.is_empty() {
        sentences
            .push("Facts that were not given could change the winner (missing_facts).".to_string());
    }
    if sentences.is_empty() {
        return None;
    }
    sentences.push("Tell the person this with the recommendation.".to_string());
    Some(sentences.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_or_entry_of_the_wrong_type_is_read_as_empty() {
        assert_eq!(read_list(&json!(["a", 2, null, ["b"], "c"])), ["a", "c"]);
        for value in [json!(null), json!("a"), json!({ "a": "b" }), json!(3)] {
            assert!(read_list(&value).is_empty(), "{value}");
        }
    }

    #[test]
    fn quote_marks_a_trailing_full_stop_and_case_do_not_make_a_new_statement() {
        for same in [
            "It ran.",
            " \"it ran\" ",
            "\"It ran.\"",
            "\"It ran\".",
            "'It ran'",
            "“It ran.”",
            "‘it ran’",
        ] {
            assert_eq!(statement_key(same), "it ran", "{same}");
        }
        // Only a pair around the whole statement, and only a trailing stop.
        assert_eq!(statement_key("the word \"never\""), "the word \"never\"");
        assert_eq!(statement_key(".env is read"), ".env is read");
    }

    #[test]
    fn a_statement_that_is_only_marks_is_blank() {
        assert!(merge_notes(vec!["\"\"".into(), ".".into()], vec!["  ".into()]).is_empty());
    }

    /// An asserted statement past the cap still counts as asserted.
    #[test]
    fn a_statement_asserted_beyond_the_cap_is_still_not_shown() {
        let many: Vec<String> = (1..=7).map(|i| format!("s{i}")).collect();
        let (asserted, shown) = merge_relies_on(
            [many, Vec::new()],
            [vec!["S7.".into(), "other".into()], Vec::new()],
        );
        assert_eq!(asserted.len(), RELIES_ON_MAX);
        assert_eq!(shown, ["other"]);
    }
}

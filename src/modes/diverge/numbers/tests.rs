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
        "Robots refill 10 paint per turn",
        &["a refill has  a cooldown of 10"],
        "Rules: a refill has a cooldown\nof 10. Moving costs 5.",
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].number, "10");
    assert_eq!(out[0].source_phrases, ["a refill has  a cooldown of 10"]);
    assert!(!out[0].unsourced);
}

#[test]
fn a_number_without_a_checked_phrase_is_marked() {
    // 10 is stated twice, so no clause stands in for a refused phrase.
    let source = "a refill has a cooldown of 10 and range 2.5; a move costs 10";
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
    // 0 is stated twice and 5 as money, so only a phrase can source either.
    let source = "The log says \"exit code 0\" (twice), 0 files. Fees are $5 - 10% off.";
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

/// Whether the one number of `stated` finds a source, first with `phrase` from
/// the pass and then through the fallback clause alone.
fn sourced(stated: &str, phrase: &str) -> [bool; 2] {
    [&[phrase][..], &[]].map(|phrases| !traced(stated, phrases, phrase)[0].unsourced)
}

#[test]
fn a_number_in_words_needs_the_word_that_follows_it() {
    let cheese = "A king eats 2 cheese a round";
    for stated in [
        "two phases",
        "a two-phase plan",
        "two \"phases\"",
        "two **phases**",
        "two cheesecakes",
    ] {
        assert_eq!(sourced(stated, cheese), [false, false], "{stated}");
    }
    for stated in [
        "two cheese",
        "Two CHEESES",
        "two rounds",
        "twenty-two or two cheese",
    ] {
        let out = traced(stated, &[], cheese);
        assert!(!out.last().unwrap().unsourced, "{stated}");
    }
    assert_eq!(
        sourced("two turn wait", "cooldown of 2 turns"),
        [true, true]
    );
}

#[test]
fn percent_in_words_is_met_by_the_sign_or_the_word() {
    for source in [
        "paint 70% of it",
        "paint 70 % of it",
        "paint 70 percent of it",
    ] {
        assert_eq!(sourced("seventy percent", source), [true, true], "{source}");
    }
    assert_eq!(sourced("seventy percent", "wait 70 turns"), [false, false]);
    // In digits the word is still not a sign.
    assert!(traced("70 percent", &[], "paint 70% of it")[0].unsourced);
}

#[test]
fn a_number_no_word_follows_is_sourced_as_before() {
    let cheese = "A king eats 2 cheese a round";
    for stated in [
        "Stop at two",
        "Of the two, pick",
        "two. Phases",
        "two \u{2014} phases",
    ] {
        assert_eq!(sourced(stated, cheese), [true, true], "{stated}");
    }
}

#[test]
fn every_statement_of_a_value_in_words_counts() {
    let cheese = "A king eats 2 cheese a round";
    for (stated, expected) in [
        (["two phases", "of two cheese each"], true),
        (["two phases", "take two"], false),
        (["two phases", "and two steps"], false),
        // Once in digits, it is treated as digits.
        (["two phases", "so 2 again"], true),
    ] {
        let out = trace(&stated, &[], &[cheese]);
        assert_eq!(!out[0].unsourced, expected, "{stated:?}");
    }
}

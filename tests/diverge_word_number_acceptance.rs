//! Acceptance tests: a number a framing writes in words gets a source only when
//! the source speaks of the same thing, so that a count of the framing's own
//! parts is not given a stranger's number.
//!
//! They speak only the tool's wire format.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const CHEESE: &str = "A king eats 2 cheese a round.";

/// One lens answers `framing` with `phrases`; returns its listed numbers.
async fn numbers(framing: &str, phrases: &[&str], context: &str) -> Value {
    let mock = MockServer::start().await;
    let pass = json!({
        "common_framing": "",
        "framing": framing,
        "implication": "It changes the plan.",
        "number_phrases": phrases,
        "nothing_new": null
    });
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(&pass)))
        .expect(1)
        .mount(&mock)
        .await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let mut params = CallToolRequestParams::new("diverge");
    params.arguments = json!({ "problem": "How do we win?", "context": context, "passes": 1 })
        .as_object()
        .cloned();
    let result = client.call_tool(params).await.unwrap();
    client.cancel().await.unwrap();
    result.structured_content.expect("structured_content")["perspectives"][0]["numbers"].clone()
}

fn sourced(number: &str, phrase: &str) -> Value {
    json!([{ "number": number, "source_phrases": [phrase], "unsourced": false }])
}

fn marked(number: &str) -> Value {
    json!([{ "number": number, "source_phrases": [], "unsourced": true }])
}

/// The case seen live: two phases of the framing's own, sourced to 2 cheese.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_count_of_the_framings_own_parts_is_not_given_another_number() {
    for phrases in [&[][..], &["A king eats 2 cheese a round"][..]] {
        let out = numbers("Play it as two phases.", phrases, CHEESE).await;
        assert_eq!(out, marked("two"), "{phrases:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_in_words_about_the_same_thing_is_sourced() {
    let context = "A match is best of 3 rounds.";
    for phrases in [&[][..], &["best of 3 rounds"][..]] {
        let out = numbers("Plan the three rounds apart.", phrases, context).await;
        assert_eq!(out[0]["unsourced"], false, "{phrases:?} {out}");
        assert_eq!(out[0]["number"], "three");
    }
    // Singular and plural name the same thing.
    let out = numbers(
        "Use a two turn wait.",
        &["a cooldown of 2 turns"],
        "A swing has a cooldown of 2 turns.",
    )
    .await;
    assert_eq!(out, sourced("two", "a cooldown of 2 turns"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn percent_in_words_matches_a_percent_sign() {
    let out = numbers(
        "Paint seventy percent early.",
        &["more than 70%"],
        "Paint more than 70% of the map to win.",
    )
    .await;
    assert_eq!(out, sourced("seventy", "more than 70%"));
}

/// Digits keep the behaviour they had, also when the next word differs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_in_digits_is_sourced_as_before() {
    let out = numbers("Play it as 2 phases.", &[], CHEESE).await;
    assert_eq!(out, sourced("2", "A king eats 2 cheese a round"));
}

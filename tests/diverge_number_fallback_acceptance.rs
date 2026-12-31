//! Acceptance tests: a number the model gave no usable phrase for is still
//! sourced when the caller's text states it exactly once, and only then.
//!
//! They speak only the tool's wire format.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const GOAL: &str = "Goal: first team to paint more than 70% of paintable squares wins, \
                    or destroy all enemy robots and towers.";
const CLAUSE: &str = "first team to paint more than 70% of paintable squares wins";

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

/// The case seen live: "more than 70%" in the text, 70 marked unsourced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_stated_once_is_sourced_without_a_phrase() {
    for phrases in [&[][..], &["70%"][..], &["over 70% of the map"][..]] {
        let out = numbers("A 70% push may never happen.", phrases, GOAL).await;
        assert_eq!(out, sourced("70", CLAUSE), "{phrases:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_point_or_comma_inside_a_number_does_not_end_the_clause() {
    let out = numbers(
        "Spend 1,000 early.",
        &[],
        "Upkeep is 2.5 a turn. A tower costs 1,000 chips to build.",
    )
    .await;
    assert_eq!(out, sourced("1,000", "A tower costs 1,000 chips to build"));
}

/// A repeated number could be about either place, so it stays marked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_number_stated_twice_stays_marked() {
    let context = "A move costs 10. A swing has a cooldown of 10.";
    let out = numbers("Wait 10 turns.", &[], context).await;
    assert_eq!(out, marked("10"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_sign_or_no_such_number_stays_marked() {
    let out = numbers("Wait 70 turns.", &[], GOAL).await;
    assert_eq!(out, marked("70"), "70% is not 70 turns");
    let out = numbers("Take 5% more.", &[], "A refill costs $5 each time.").await;
    assert_eq!(out, marked("5"), "$5 is not 5%");
    let out = numbers("A 40% push may never happen.", &[], GOAL).await;
    assert_eq!(out, marked("40"));
}

/// Digits with no words around them say nothing about what they measure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bare_number_in_the_text_is_no_source() {
    let out = numbers("Take 12 first.", &[], "Values: 12.").await;
    assert_eq!(out, marked("12"));
}

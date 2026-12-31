//! Acceptance tests: `decide` names options that were not listed but could beat
//! every listed one, in `missing_options`, without changing a score.
//!
//! The model is mocked: these show how the server treats a reply, not whether a
//! real model names the right option.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const REVERSED: &str = "listed in the reverse of the order";

/// One pass's answer for two options; `scores` follow the order that pass saw.
fn assessment(scores: [i64; 2], missing: &[&str]) -> Value {
    json!({
        "methodology": "weigh",
        "deciding_factors": ["coverage"],
        "option_01_score": scores[0],
        "option_01_rationale": "first as seen",
        "option_02_score": scores[1],
        "option_02_rationale": "second as seen",
        "missing_options": missing,
    })
}

/// `decide` over "replays" and "robot notes". The listed pass scores them
/// 80 and 40; the reversed pass sees them swapped and agrees.
async fn decide(listed: &[&str], reversed: &[&str]) -> (Value, Vec<String>) {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains(REVERSED))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(end_turn(&assessment([40, 80], reversed))),
        )
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(end_turn(&assessment([80, 40], listed))),
        )
        .mount(&mock)
        .await;
    let (client, _storage, _server) = serve(&mock, 5_000).await;
    let args = json!({ "decision": "What first?", "options": ["replays", "robot notes"] });
    let result = client.call_tool(tool_call("decide", &args)).await.unwrap();
    client.cancel().await.unwrap();
    let requests = mock
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect();
    (
        result.structured_content.expect("structured_content"),
        requests,
    )
}

#[tokio::test]
async fn both_passes_are_asked_and_their_answers_are_merged_in_turn() {
    let (result, requests) = decide(
        &["A team record: it covers both sides."],
        &["Match videos: they show movement."],
    )
    .await;
    assert_eq!(
        result["missing_options"],
        json!([
            "A team record: it covers both sides.",
            "Match videos: they show movement."
        ]),
        "{result}"
    );
    assert_eq!(requests.len(), 2, "no extra model call");
    for body in &requests {
        assert!(body.contains("missing_options"), "the pass is asked for it");
        assert!(
            body.contains("score higher than every listed option"),
            "only options that could win are asked for"
        );
    }
}

#[tokio::test]
async fn scores_and_winner_are_the_same_with_or_without_missing_options() {
    let (with, _) = decide(&["Something else."], &["Another."]).await;
    let (without, _) = decide(&[], &[]).await;
    assert_eq!(without["missing_options"], json!([]), "{without}");
    for field in [
        "recommended",
        "runner_up",
        "confidence",
        "largest_spread",
        "order_changed_winner",
        "assessments",
    ] {
        assert_eq!(with[field], without[field], "{field}");
    }
    assert_eq!(with["recommended"], "replays");
}

#[tokio::test]
async fn blanks_repeats_and_listed_options_are_dropped_and_three_are_kept() {
    let (result, _) = decide(
        &["  ", " Replays ", "First.", "Third.", "Fifth."],
        &["first.", "Second.", "ROBOT NOTES", "Fourth."],
    )
    .await;
    // In turn: blank, "first." | "Replays" (listed), "Second." | "First."
    // (repeat), "ROBOT NOTES" (listed) | "Third.", "Fourth."
    assert_eq!(
        result["missing_options"],
        json!(["first.", "Second.", "Third."]),
        "{result}"
    );
}

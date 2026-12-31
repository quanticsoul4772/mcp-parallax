//! Acceptance tests: a supported `grounded_verify` verdict says what was not
//! established, in `not_checked`.
//!
//! The passes are identical calls and run at the same time, so which reply
//! reaches which pass is not fixed. Every assertion here holds for any order.
//! The model is mocked: these show how the server treats a reply, not whether a
//! real model names the right limits.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

fn reply(verdict: &str, needs_computation: bool, not_checked: &[&str]) -> Value {
    let findings = if verdict == "refuted" {
        json!(["a.rs contradicts the claim."])
    } else {
        json!([])
    };
    json!({
        "verdict": verdict,
        "findings": findings,
        "missing_evidence": [],
        "needs_computation": needs_computation,
        "not_checked": not_checked,
    })
}

/// Run one three-pass `grounded_verify`, each mocked reply used once. Returns
/// the result and the request bodies the model received.
async fn verify_with(replies: [Value; 3]) -> (Value, Vec<String>) {
    let mock = MockServer::start().await;
    for value in &replies {
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(value)))
            .up_to_n_times(1)
            .mount(&mock)
            .await;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.rs"), "fn a() {}\n").unwrap();
    let (client, _storage, _server) =
        serve_with_grounded(&mock, root.path().to_str().unwrap()).await;
    let mut params = CallToolRequestParams::new("grounded_verify");
    params.arguments = json!({
        "claim": "The bot behaves as its design table says.",
        "locators": [{ "path": "a.rs" }],
    })
    .as_object()
    .cloned();
    let result = client.call_tool(params).await.unwrap();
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

fn listed(result: &Value) -> Vec<String> {
    result["not_checked"]
        .as_array()
        .unwrap_or_else(|| panic!("not_checked should be an array: {result}"))
        .iter()
        .map(|v| v.as_str().expect("a string").to_string())
        .collect()
}

#[tokio::test]
async fn a_supported_verdict_lists_what_the_passes_did_not_establish() {
    let (result, requests) = verify_with([
        reply("supported", false, &["Overlap of two rules."]),
        reply("supported", false, &["Behaviour at run time."]),
        reply("supported", false, &[]),
    ])
    .await;
    assert_eq!(result["verdict"], "supported", "{result}");
    let got: BTreeSet<String> = listed(&result).into_iter().collect();
    let want: BTreeSet<String> = ["Overlap of two rules.", "Behaviour at run time."]
        .map(String::from)
        .into();
    assert_eq!(got, want, "{result}");
    assert_eq!(requests.len(), 3, "no extra model call");
    for body in &requests {
        assert!(body.contains("not_checked"), "the pass is asked for it");
        assert!(
            body.contains("at the same time"),
            "the pass is told to consider behaviours that apply together"
        );
    }
}

#[tokio::test]
async fn repeats_and_blanks_are_dropped() {
    let (result, _) = verify_with([
        reply("supported", false, &["Same thing.", "  "]),
        reply("supported", false, &[" same thing. "]),
        reply("supported", false, &["Same thing."]),
    ])
    .await;
    let got = listed(&result);
    assert_eq!(got.len(), 1, "{result}");
    assert_eq!(got[0].to_lowercase(), "same thing.", "{result}");
}

#[tokio::test]
async fn at_most_five_entries_and_every_pass_is_heard() {
    let (result, _) = verify_with([
        reply("supported", false, &["a1", "a2", "a3", "a4", "a5", "a6"]),
        reply("supported", false, &["b1", "b2", "b3"]),
        reply("supported", false, &["c1", "c2", "c3"]),
    ])
    .await;
    let got = listed(&result);
    assert_eq!(got.len(), 5, "{result}");
    for first in ["a1", "b1", "c1"] {
        assert!(got.iter().any(|s| s == first), "{first} missing: {result}");
    }
}

#[tokio::test]
async fn a_dissenting_pass_adds_nothing_to_a_supported_verdict() {
    let (result, _) = verify_with([
        reply("supported", false, &["Kept one."]),
        reply("supported", false, &["Kept two."]),
        reply("refuted", false, &["From the dissenter."]),
    ])
    .await;
    assert_eq!(result["verdict"], "supported", "{result}");
    assert!(
        !listed(&result).iter().any(|s| s == "From the dissenter."),
        "{result}"
    );
}

#[tokio::test]
async fn a_refuted_verdict_lists_nothing() {
    let (result, _) = verify_with([
        reply("refuted", false, &["x"]),
        reply("refuted", false, &["y"]),
        reply("supported", false, &["z"]),
    ])
    .await;
    assert_eq!(result["verdict"], "refuted", "{result}");
    assert!(listed(&result).is_empty(), "{result}");
}

#[tokio::test]
async fn an_inconclusive_verdict_lists_nothing() {
    let (result, _) = verify_with([
        reply("supported", true, &["x"]),
        reply("supported", true, &["y"]),
        reply("supported", true, &["z"]),
    ])
    .await;
    assert_eq!(result["verdict"], "inconclusive", "{result}");
    assert!(listed(&result).is_empty(), "{result}");
}

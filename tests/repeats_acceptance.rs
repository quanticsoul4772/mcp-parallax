//! Acceptance tests: `verify`, `grounded_verify` and `decide` list a point once
//! when their passes wrote it in different words.
//!
//! One comparison call names the repeats; the server drops them and keeps every
//! other entry word for word. The contract with that call: it lists the entries
//! as `E1. text`, `E2. text`, ... and its reply is `repeats`, such as `E2=E1`.
//!
//! The model is mocked, so these show how the server treats a reply, not
//! whether a real model names the right repeats. Which reply reaches which pass
//! is not fixed, so every assertion holds for any order.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

/// Only a comparison request lists its entries this way.
const COMPARISON: &str = "E1. ";

const SAID: [&str; 3] = [
    "The wording of point alpha.",
    "Alpha again, put another way.",
    "A third telling of alpha.",
];

fn pass(verdict: &str, findings: &[&str]) -> Value {
    json!({
        "verdict": verdict,
        "findings": findings,
        "missing_evidence": [],
        "needs_computation": false,
        "not_checked": [],
    })
}

async fn once(mock: &MockServer, value: &Value) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(value)))
        .up_to_n_times(1)
        .mount(mock)
        .await;
}

async fn matching(mock: &MockServer, marker: &str, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains(marker))
        .respond_with(response)
        .with_priority(1)
        .mount(mock)
        .await;
}

fn answer(value: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(end_turn(value))
}

/// `verify`'s form call, then one reply per pass.
async fn mount_verify(mock: &MockServer, passes: &[Value]) {
    let form = json!({ "claim_form": "testable", "reason": "r" });
    matching(mock, "\"claim_form\"", answer(&form)).await;
    for value in passes {
        once(mock, value).await;
    }
}

async fn requests(mock: &MockServer) -> Vec<String> {
    mock.received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect()
}

async fn comparisons(mock: &MockServer) -> Vec<String> {
    let mut all = requests(mock).await;
    all.retain(|body| body.contains(COMPARISON));
    all
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::service::RoleClient, ()>,
    tool: &'static str,
    arguments: Value,
) -> Value {
    let mut params = CallToolRequestParams::new(tool);
    params.arguments = arguments.as_object().cloned();
    client
        .call_tool(params)
        .await
        .unwrap()
        .structured_content
        .expect("structured_content")
}

async fn verify(mock: &MockServer, arguments: Value) -> Value {
    let (client, _storage, _server) = serve(mock, 5_000).await;
    let result = call(&client, "verify", arguments).await;
    client.cancel().await.unwrap();
    result
}

fn claim() -> Value {
    json!({ "claim": "The claim under test." })
}

/// The strings of a list field; an absent field is an empty list.
fn list(result: &Value, field: &str) -> Vec<String> {
    match result.get(field) {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => value
            .as_array()
            .unwrap_or_else(|| panic!("{field} should be an array: {result}"))
            .iter()
            .map(|v| v.as_str().expect("a string").to_string())
            .collect(),
    }
}

fn set(entries: &[String]) -> BTreeSet<&str> {
    entries.iter().map(String::as_str).collect()
}

fn skipped(result: &Value) -> Option<&str> {
    result.get("repeats_skipped").and_then(Value::as_str)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_lists_a_point_once_and_shows_what_it_left_out() {
    let mock = MockServer::start().await;
    mount_verify(&mock, &SAID.map(|s| pass("refuted", &[s]))).await;
    let repeats = json!({ "repeats": ["E2=E1", "E3=E1"] });
    matching(&mock, COMPARISON, answer(&repeats)).await;
    let result = verify(&mock, claim()).await;

    let kept = list(&result, "findings");
    let left = list(&result, "repeats_left_out");
    assert_eq!((kept.len(), left.len()), (1, 2), "{result}");
    let all: Vec<String> = kept.iter().chain(&left).cloned().collect();
    assert_eq!(set(&all), SAID.into_iter().collect(), "{result}");
    assert_eq!(skipped(&result), None, "{result}");
    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["confidence"], 1.0);

    let sent = comparisons(&mock).await;
    assert_eq!(sent.len(), 1, "one comparison call");
    for said in SAID {
        assert!(sent[0].contains(said), "missing {said}: {}", sent[0]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_comparison_keeps_every_finding_and_says_so() {
    let mock = MockServer::start().await;
    mount_verify(&mock, &SAID.map(|s| pass("refuted", &[s]))).await;
    matching(&mock, COMPARISON, ResponseTemplate::new(400)).await;
    let result = verify(&mock, claim()).await;

    assert_eq!(set(&list(&result, "findings")), SAID.into_iter().collect());
    assert!(list(&result, "repeats_left_out").is_empty(), "{result}");
    assert!(skipped(&result).is_some(), "{result}");
    assert_eq!(result["verdict"], "refuted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_naming_nothing_listed_drops_nothing_and_says_so() {
    let mock = MockServer::start().await;
    mount_verify(&mock, &SAID.map(|s| pass("refuted", &[s]))).await;
    let repeats = json!({ "repeats": ["E2=E1", "E9=E1"] });
    matching(&mock, COMPARISON, answer(&repeats)).await;
    let result = verify(&mock, claim()).await;

    assert_eq!(set(&list(&result, "findings")), SAID.into_iter().collect());
    assert!(skipped(&result).is_some(), "{result}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_pass_has_nothing_to_compare() {
    let mock = MockServer::start().await;
    mount_verify(&mock, &[pass("refuted", &SAID)]).await;
    let mut arguments = claim();
    arguments["passes"] = json!(1);
    let result = verify(&mock, arguments).await;

    assert_eq!(list(&result, "findings").len(), 3, "{result}");
    assert!(comparisons(&mock).await.is_empty(), "no comparison call");
    assert_eq!(skipped(&result), None, "{result}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn passes_that_wrote_the_same_words_need_no_comparison() {
    let mock = MockServer::start().await;
    let same = pass("refuted", &[SAID[0]]);
    mount_verify(&mock, &[same.clone(), same.clone(), same]).await;
    let result = verify(&mock, claim()).await;

    assert_eq!(list(&result, "findings"), [SAID[0]]);
    assert!(comparisons(&mock).await.is_empty(), "no comparison call");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grounded_verify_lists_a_point_once() {
    let mock = MockServer::start().await;
    for said in SAID {
        once(&mock, &pass("refuted", &[said])).await;
    }
    let repeats = json!({ "repeats": ["E2=E1", "E3=E1"] });
    matching(&mock, COMPARISON, answer(&repeats)).await;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.rs"), "fn a() {}\n").unwrap();
    let (client, _storage, _server) =
        serve_with_grounded(&mock, root.path().to_str().unwrap()).await;
    let arguments = json!({
        "claim": "The bot behaves as its design table says.",
        "locators": [{ "path": "a.rs" }],
    });
    let result = call(&client, "grounded_verify", arguments).await;
    client.cancel().await.unwrap();

    let kept = list(&result, "findings");
    let left = list(&result, "repeats_left_out");
    assert_eq!((kept.len(), left.len()), (1, 2), "{result}");
    assert_eq!(result["verdict"], "refuted");
    assert_eq!(comparisons(&mock).await.len(), 1);
}

fn assessment(factors: &[&str]) -> Value {
    json!({
        "methodology": "weigh",
        "deciding_factors": factors,
        "missing_options": [],
        "option_01_score": 80,
        "option_01_rationale": "r1",
        "option_02_score": 40,
        "option_02_rationale": "r2",
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decide_lists_a_deciding_factor_once() {
    let listed = ["How long it takes", "Risk of losing data"];
    let reversed = ["Time needed to do it", "Cost per use"];
    let mock = MockServer::start().await;
    matching(
        &mock,
        "reverse of the order",
        answer(&assessment(&reversed)),
    )
    .await;
    // E3 is the reversed pass's first factor: the listed order's come first.
    let repeats = json!({ "repeats": ["E3=E1"] });
    matching(&mock, COMPARISON, answer(&repeats)).await;
    once(&mock, &assessment(&listed)).await;
    let (client, _storage, _server) = serve(&mock, 5_000).await;
    let arguments = json!({ "decision": "Which way?", "options": ["One way", "The other"] });
    let result = call(&client, "decide", arguments).await;
    client.cancel().await.unwrap();

    assert_eq!(
        list(&result, "deciding_factors"),
        ["How long it takes", "Risk of losing data", "Cost per use"],
        "{result}"
    );
    assert_eq!(list(&result, "repeats_left_out"), ["Time needed to do it"]);
    assert_eq!(result["recommended"], "One way");
    assert_eq!(comparisons(&mock).await.len(), 1);
}

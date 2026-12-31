//! Acceptance tests: each `diverge` pass first states the framing anyone would
//! give and then gives a different one, and the result shows that common
//! framing once when the caller passed no ideas.
//!
//! They speak only the tool's wire format.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const LENSES: [&str; 3] = ["invert: ", "actor: ", "horizon: "];
const FRAMINGS: [&str; 3] = [
    "Protect the queue instead of emptying it.",
    "The night shift sees a handover problem.",
    "Over ten years the tool matters less than the habit.",
];

/// Three lens passes, each with its own `common` sentence, and a comparison
/// that finds no repeats. Returns the result and the request bodies.
async fn diverge(common: [&str; 3], already_have: &Value) -> (Value, Vec<String>) {
    let mock = MockServer::start().await;
    for ((lens, framing), common) in LENSES.iter().zip(FRAMINGS).zip(common) {
        let pass = json!({
            "common_framing": common,
            "framing": framing,
            "implication": "It changes the plan.",
            "number_phrases": [],
            "nothing_new": null
        });
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(body_string_contains(*lens))
            .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(&pass)))
            .mount(&mock)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains("You compare new framings"))
        .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(&json!({ "repeats": [] }))))
        .mount(&mock)
        .await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let mut params = CallToolRequestParams::new("diverge");
    params.arguments = json!({
        "problem": "The ticket queue keeps growing.",
        "already_have": already_have,
        "passes": 3
    })
    .as_object()
    .cloned();
    let result = client.call_tool(params).await.unwrap();
    client.cancel().await.unwrap();
    let bodies = mock
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| String::from_utf8(request.body.clone()).unwrap())
        .collect();
    (
        result.structured_content.expect("structured_content"),
        bodies,
    )
}

fn common_framing(out: &Value) -> &Value {
    out.as_object()
        .unwrap()
        .get("common_framing")
        .expect("common_framing is always present")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_result_shows_the_first_common_framing_in_lens_order() {
    let (out, bodies) = diverge(
        ["  ", "  Hire more people. ", "Buy a better tool."],
        &Value::Null,
    )
    .await;
    assert_eq!(common_framing(&out), "Hire more people.");
    let framings: Vec<&str> = out["perspectives"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["framing"].as_str().unwrap())
        .collect();
    assert_eq!(framings, FRAMINGS, "the perspectives are the lens framings");
    assert_eq!(bodies.len(), 4, "three passes and one comparison, no more");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_common_framing_stated_gives_null() {
    let (out, _) = diverge(["", " ", ""], &Value::Null).await;
    assert_eq!(common_framing(&out), &Value::Null);
}

/// It could be one of the listed ideas, which are kept out of the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_already_have_the_common_framing_is_not_returned() {
    let (out, _) = diverge(
        [
            "Hire more people.",
            "Hire more people.",
            "Hire more people.",
        ],
        &json!(["Hire more people."]),
    )
    .await;
    assert_eq!(common_framing(&out), &Value::Null);
    assert!(!out.to_string().contains("Hire more people"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_pass_is_asked_to_write_the_common_framing_before_its_own() {
    let (_, bodies) = diverge(["a", "b", "c"], &Value::Null).await;
    let passes: Vec<&String> = bodies
        .iter()
        .filter(|body| !body.contains("You compare new framings"))
        .collect();
    assert_eq!(passes.len(), 3);
    for body in passes {
        let request: Value = serde_json::from_str(body).unwrap();
        let schema = &request["output_config"]["format"]["schema"];
        assert!(schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("common_framing")));
        // A model writes the fields in the order the schema lists them.
        let common = body.find("\"common_framing\":{").expect("the property");
        let own = body.find("\"framing\":{").expect("the property");
        assert!(common < own, "common_framing comes first");
        let prompt = request["messages"].to_string();
        assert!(prompt.contains("common_framing"), "{prompt}");
    }
}

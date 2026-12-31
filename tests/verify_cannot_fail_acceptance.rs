//! Acceptance tests: the `cannot_fail` warning on a refuted claim says what
//! the refutation rests on, and the wording check is told about technical terms
//! and open-ended "could help" claims.
//!
//! They speak only the tool's wire format. The model is mocked, so they do not
//! show how a real model labels a claim.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

/// Only the form call's output schema has this property.
const FORM: &str = "\"claim_form\"";

/// One `verify` whose passes say `verdict` and whose form call says
/// `cannot_fail`. Returns the result and the form request body.
async fn verify(verdict: &str) -> (Value, String) {
    let mock = MockServer::start().await;
    let findings = if verdict == "refuted" {
        json!(["A counterexample exists."])
    } else {
        json!([])
    };
    let form = json!({ "claim_form": "cannot_fail", "reason": "Reason marker quux." });
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains(FORM))
        .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(&form)))
        .mount(&mock)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(
            &json!({ "verdict": verdict, "findings": findings }),
        )))
        .mount(&mock)
        .await;
    let (client, _storage, _server) = serve(&mock, 5_000).await;
    let mut params = CallToolRequestParams::new("verify");
    params.arguments = json!({ "claim": "The claim under test." })
        .as_object()
        .cloned();
    let result = client.call_tool(params).await.unwrap();
    client.cancel().await.unwrap();
    let form_request = mock
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .find(|body| body.contains(FORM))
        .expect("a form call");
    (
        result.structured_content.expect("structured_content"),
        form_request,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refuted_claim_is_not_told_that_its_verdict_says_little() {
    let (result, _) = verify("refuted").await;
    let caution = result["caution"].as_str().expect("a caution");
    assert!(caution.contains("rests on a measure"), "{caution}");
    assert!(!caution.contains("says little"), "{caution}");
    assert!(caution.contains("Reason marker quux"), "{caution}");
    assert_eq!(result["claim_form"], "cannot_fail");
    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["claim_to_test"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_supported_claim_keeps_the_warning_that_it_says_little() {
    let (result, _) = verify("supported").await;
    let caution = result["caution"].as_str().expect("a caution");
    assert!(caution.contains("says little"), "{caution}");
    assert!(!caution.contains("rests on a measure"), "{caution}");
    assert!(caution.contains("Reason marker quux"), "{caution}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wording_check_is_told_about_technical_terms_and_could_help_claims() {
    let (_, form_request) = verify("supported").await;
    for rule in ["established technical meaning", "could or might help"] {
        assert!(form_request.contains(rule), "missing rule: {rule}");
    }
}

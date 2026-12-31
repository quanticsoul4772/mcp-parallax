//! Acceptance tests: `verify` says how the claim was worded, and what survives a
//! refuted absolute.
//!
//! They speak only the tool's wire format. The wording check is recognised by
//! its output schema, the only one with a `surviving_claim` property. The model
//! is mocked, so these show how the server treats an answer, not whether a real
//! model sorts the claims in `claim_forms.json` correctly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const CHECK: &str = "\"surviving_claim\"";
const CLAIMS: &str = include_str!("fixtures/claim_forms.json");
const FINDING: &str = "A counterexample exists at zorblat-7.";

fn ok(value: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(end_turn(value))
}

/// Mount the wording check first, so that it wins over the catch-all passes.
async fn mount(mock: &MockServer, verdict: &str, check: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains(CHECK))
        .respond_with(check)
        .mount(mock)
        .await;
    let findings = if verdict == "refuted" {
        json!([FINDING])
    } else {
        json!([])
    };
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ok(&json!({ "verdict": verdict, "findings": findings })))
        .mount(mock)
        .await;
}

fn check(form: &str, survivor: Option<&str>) -> ResponseTemplate {
    ok(&json!({
        "claim_form": form,
        "reason": "Reason marker quux.",
        "surviving_claim": survivor
    }))
}

/// Call `verify`; return the result and the input tokens recorded. A mock reply
/// costs 100, so the tokens count the billed model calls.
async fn verify(mock: &MockServer, args: Value) -> (Value, u64) {
    let (client, storage, _server) = serve(mock, 2_000).await;
    let mut params = CallToolRequestParams::new("verify");
    params.arguments = args.as_object().cloned();
    let result = client.call_tool(params).await.unwrap();
    let records = storage.list_invocations().await.unwrap();
    assert_eq!(records.len(), 1, "one record per call");
    client.cancel().await.unwrap();
    (
        result.structured_content.expect("structured_content"),
        records[0].input_tokens,
    )
}

/// The request bodies, split into verdict passes and wording checks.
async fn requests(mock: &MockServer) -> (Vec<String>, Vec<String>) {
    mock.received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .partition(|body| !body.contains(CHECK))
}

async fn run(verdict: &str, form: &str, survivor: Option<&str>) -> Value {
    let mock = MockServer::start().await;
    mount(&mock, verdict, check(form, survivor)).await;
    verify(&mock, json!({ "claim": "The claim under test." }))
        .await
        .0
}

fn text<'a>(result: &'a Value, field: &str) -> &'a str {
    result[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} should be a string: {result}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_check_is_one_extra_call_that_sees_the_verdict_and_leaves_the_passes_alone() {
    let mock = MockServer::start().await;
    mount(&mock, "refuted", check("testable", None)).await;
    let (result, tokens) = verify(
        &mock,
        json!({ "claim": "Claim marker plugh.", "context": "Context marker xyzzy." }),
    )
    .await;

    let (passes, checks) = requests(&mock).await;
    assert_eq!((passes.len(), checks.len()), (3, 1));
    assert_eq!(tokens, 400);
    for pass in &passes {
        assert!(!pass.contains("claim_form"), "the passes must not change");
    }
    for needle in [
        "Claim marker plugh",
        "Context marker xyzzy",
        "zorblat-7",
        "refuted",
    ] {
        assert!(checks[0].contains(needle), "the check lacks {needle}");
    }
    assert!(!checks[0].contains("independent verifier"));

    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["findings"], json!([FINDING]));
    assert_eq!(result["passes"], 3);
    assert!((result["confidence"].as_f64().unwrap() - 1.0).abs() < f64::EPSILON);
    assert_eq!(result["claim_form"], "testable");
    assert_eq!(result["claim_check_skipped"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claim_that_cannot_fail_is_cautioned_and_keeps_no_survivor() {
    for verdict in ["supported", "refuted"] {
        let result = run(verdict, "cannot_fail", Some("Something narrower.")).await;
        assert_eq!(result["claim_form"], "cannot_fail");
        assert!(text(&result, "caution").contains("Reason marker quux"));
        assert_eq!(result["surviving_claim"], Value::Null);
        assert_eq!(result["verdict"], verdict);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refuted_absolute_keeps_its_survivor_and_says_it_is_not_verified() {
    let result = run("refuted", "absolute", Some("Narrower claim for weekdays.")).await;
    assert_eq!(result["surviving_claim"], "Narrower claim for weekdays.");
    let caution = text(&result, "caution");
    assert!(caution.contains("surviving_claim"), "{caution}");
    assert!(
        caution.contains("not") && caution.contains("verified"),
        "{caution}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refuted_absolute_without_a_real_survivor_is_still_cautioned() {
    // Nothing, blank, and the claim itself reworded only in case and spacing.
    for survivor in [None, Some("   "), Some("  the claim UNDER test.  ")] {
        let result = run("refuted", "absolute", survivor).await;
        assert_eq!(result["surviving_claim"], Value::Null, "{survivor:?}");
        assert!(!text(&result, "caution").contains("surviving_claim"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn well_formed_results_carry_no_caution_and_no_survivor() {
    for (verdict, form) in [
        ("supported", "absolute"),
        ("supported", "testable"),
        ("refuted", "testable"),
    ] {
        let result = run(verdict, form, Some("Something narrower.")).await;
        assert_eq!(result["claim_form"], form);
        assert_eq!(result["caution"], Value::Null, "{verdict} {form}");
        assert_eq!(result["surviving_claim"], Value::Null, "{verdict} {form}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_listed_claim_is_flagged_or_not_as_marked() {
    let claims: Vec<Value> = serde_json::from_str(CLAIMS).unwrap();
    assert_eq!(claims.iter().filter(|c| c["flagged"] == true).count(), 8);
    assert_eq!(claims.iter().filter(|c| c["flagged"] == false).count(), 10);
    for case in &claims {
        let mock = MockServer::start().await;
        let form = case["claim_form"].as_str().unwrap();
        let verdict = case["verdict"].as_str().unwrap();
        mount(
            &mock,
            verdict,
            check(form, case["surviving_claim"].as_str()),
        )
        .await;
        let mut args = json!({ "claim": case["claim"] });
        if let Some(context) = case.get("context") {
            args["context"] = context.clone();
        }
        let (result, _) = verify(&mock, args).await;
        assert_eq!(
            !result["caution"].is_null(),
            case["flagged"].as_bool().unwrap(),
            "{}",
            case["claim"]
        );
        assert_eq!(result["surviving_claim"], case["surviving_claim"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_check_reply_keeps_the_verdict_and_says_so() {
    let mock = MockServer::start().await;
    mount(&mock, "refuted", ok(&json!({ "claim_form": "sideways" }))).await;
    let (result, tokens) = verify(&mock, json!({ "claim": "A claim." })).await;

    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["findings"], json!([FINDING]));
    assert!(!text(&result, "claim_check_skipped").is_empty());
    for field in ["claim_form", "caution", "surviving_claim"] {
        assert_eq!(result[field], Value::Null, "{field}");
    }
    assert_eq!(tokens, 400, "the refused reply was still billed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_pass_still_gets_one_check() {
    let mock = MockServer::start().await;
    mount(&mock, "supported", check("testable", None)).await;
    let (result, tokens) = verify(&mock, json!({ "claim": "A claim.", "passes": 1 })).await;
    let (passes, checks) = requests(&mock).await;
    assert_eq!((passes.len(), checks.len()), (1, 1));
    assert_eq!((result["passes"].as_u64(), tokens), (Some(1), 200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_verdict_means_no_check() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ok(&json!({ "verdict": "sideways" })))
        .mount(&mock)
        .await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let mut params = CallToolRequestParams::new("verify");
    params.arguments = json!({ "claim": "A claim." }).as_object().cloned();
    assert!(client.call_tool(params).await.is_err());
    let (_, checks) = requests(&mock).await;
    assert!(checks.is_empty());
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_catalog_describes_the_new_fields() {
    let mock = MockServer::start().await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "verify").expect("verify");
    let description = tool.description.as_deref().unwrap();
    for needle in ["claim_form", "caution", "surviving_claim"] {
        assert!(description.contains(needle), "description lacks {needle}");
    }
    let output = serde_json::to_value(tool.output_schema.as_deref().unwrap()).unwrap();
    for field in [
        "claim_form",
        "caution",
        "surviving_claim",
        "claim_check_skipped",
    ] {
        assert!(output["properties"].get(field).is_some(), "{field}");
    }
    client.cancel().await.unwrap();
}

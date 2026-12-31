//! Acceptance tests: `verify` says how the claim was worded, and offers a
//! narrower claim to test when an absolute is refuted.
//!
//! They speak only the tool's wire format. The two new calls are recognised by
//! their output schemas, the only ones with a `claim_form` or a `claim_to_test`
//! property. The model is mocked, so these show how the server treats an answer,
//! not whether a real model sorts the claims in `claim_forms.json` correctly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const FORM: &str = "\"claim_form\"";
const NARROW: &str = "\"claim_to_test\"";
const CLAIMS: &str = include_str!("fixtures/claim_forms.json");
const FINDING: &str = "A counterexample exists at zorblat-7.";

fn ok(value: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(end_turn(value))
}

fn form(name: &str) -> ResponseTemplate {
    ok(&json!({ "claim_form": name, "reason": "Reason marker quux." }))
}

fn narrow(claim: Option<&str>) -> ResponseTemplate {
    narrow_as(claim, "testable")
}

/// A narrowing reply that says what form its own proposal is in.
fn narrow_as(claim: Option<&str>, name: &str) -> ResponseTemplate {
    ok(&json!({ "claim_to_test": claim, "claim_to_test_form": name }))
}

fn pass(verdict: &str) -> ResponseTemplate {
    let findings = if verdict == "refuted" {
        json!([FINDING])
    } else {
        json!([])
    };
    ok(&json!({ "verdict": verdict, "findings": findings }))
}

/// Mount the two new calls first, so that they win over the catch-all passes.
async fn mount(
    mock: &MockServer,
    passes: ResponseTemplate,
    form: ResponseTemplate,
    narrow: ResponseTemplate,
) {
    for (marker, reply) in [(FORM, form), (NARROW, narrow)] {
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(body_string_contains(marker))
            .respond_with(reply)
            .mount(mock)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(passes)
        .mount(mock)
        .await;
}

/// Call `verify`; return the result and the input tokens recorded. A mock reply
/// costs 100, so the tokens count the billed model calls.
async fn verify(mock: &MockServer, args: Value) -> (Value, u64) {
    let (client, storage, _server) = serve(mock, 5_000).await;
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

/// The request bodies, split into verdict passes, form calls and narrowing calls.
async fn requests(mock: &MockServer) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut passes, mut forms, mut narrows) = (Vec::new(), Vec::new(), Vec::new());
    for request in mock.received_requests().await.unwrap() {
        let body = String::from_utf8_lossy(&request.body).into_owned();
        if body.contains(FORM) {
            forms.push(body);
        } else if body.contains(NARROW) {
            narrows.push(body);
        } else {
            passes.push(body);
        }
    }
    (passes, forms, narrows)
}

/// One `verify` of a plain claim; also returns how many narrowing calls were made.
async fn run(verdict: &str, name: &str, narrower: Option<&str>) -> (Value, usize) {
    let mock = MockServer::start().await;
    mount(&mock, pass(verdict), form(name), narrow(narrower)).await;
    let (result, _) = verify(&mock, json!({ "claim": "The claim under test." })).await;
    let (_, _, narrows) = requests(&mock).await;
    (result, narrows.len())
}

fn text<'a>(result: &'a Value, field: &str) -> &'a str {
    result[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} should be a string: {result}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_form_call_sees_only_the_claim_and_leaves_the_passes_alone() {
    let mock = MockServer::start().await;
    mount(&mock, pass("refuted"), form("testable"), narrow(None)).await;
    let (result, tokens) = verify(
        &mock,
        json!({ "claim": "Claim marker plugh.", "context": "Context marker xyzzy." }),
    )
    .await;

    let (passes, forms, narrows) = requests(&mock).await;
    assert_eq!((passes.len(), forms.len(), narrows.len()), (3, 1, 0));
    assert_eq!(tokens, 400);
    for pass in &passes {
        assert!(!pass.contains("claim_form"), "the passes must not change");
    }
    for needle in ["Claim marker plugh", "Context marker xyzzy"] {
        assert!(forms[0].contains(needle), "the form call lacks {needle}");
    }
    assert!(!forms[0].contains("zorblat-7"), "it must not see findings");
    assert!(!forms[0].contains("independent verifier"));

    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["findings"], json!([FINDING]));
    assert_eq!(result["passes"], 3);
    assert!((result["confidence"].as_f64().unwrap() - 1.0).abs() < f64::EPSILON);
    assert_eq!(result["claim_form"], "testable");
    assert_eq!(result["claim_check_skipped"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_form_call_runs_beside_the_passes() {
    let mock = MockServer::start().await;
    let wait = Duration::from_millis(1_500);
    mount(
        &mock,
        pass("supported").set_delay(wait),
        form("testable").set_delay(wait),
        narrow(None),
    )
    .await;
    let started = Instant::now();
    let (result, _) = verify(&mock, json!({ "claim": "A claim." })).await;
    let elapsed = started.elapsed();
    assert_eq!(result["claim_form"], "testable");
    // One after the other would take at least 3 s.
    assert!(elapsed < Duration::from_millis(2_800), "took {elapsed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claim_that_cannot_fail_is_cautioned_and_is_not_narrowed() {
    for verdict in ["supported", "refuted"] {
        let (result, narrows) = run(verdict, "cannot_fail", Some("Something narrower.")).await;
        assert_eq!(result["claim_form"], "cannot_fail");
        assert!(text(&result, "caution").contains("Reason marker quux"));
        assert_eq!(result["claim_to_test"], Value::Null);
        assert_eq!(result["verdict"], verdict);
        assert_eq!(narrows, 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refuted_absolute_is_narrowed_from_the_findings() {
    let mock = MockServer::start().await;
    mount(
        &mock,
        pass("refuted"),
        form("absolute"),
        narrow(Some("Narrower claim for weekdays.")),
    )
    .await;
    let (result, tokens) = verify(
        &mock,
        json!({ "claim": "Claim marker plugh.", "context": "Context marker xyzzy." }),
    )
    .await;

    let (passes, forms, narrows) = requests(&mock).await;
    assert_eq!((passes.len(), forms.len(), narrows.len()), (3, 1, 1));
    assert_eq!(tokens, 500);
    for needle in ["Claim marker plugh", "Context marker xyzzy", "zorblat-7"] {
        assert!(
            narrows[0].contains(needle),
            "the narrowing call lacks {needle}"
        );
    }
    assert!(
        narrows[0].contains("\"claim_to_test_form\""),
        "the narrowing call must ask for its proposal's form"
    );
    assert!(
        !narrows[0].contains("do not hedge"),
        "that asked for absolutes"
    );
    assert_eq!(result["claim_to_test"], "Narrower claim for weekdays.");
    let caution = text(&result, "caution");
    assert!(caution.contains("claim_to_test"), "{caution}");
    assert!(
        caution.contains("not") && caution.contains("verified"),
        "{caution}"
    );
    assert_eq!(result["claim_check_skipped"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refuted_absolute_without_a_real_narrower_claim_is_still_cautioned() {
    // Nothing, blank, and the claim itself reworded only in case and spacing.
    for narrower in [None, Some("   "), Some("  the claim UNDER test.  ")] {
        let (result, narrows) = run("refuted", "absolute", narrower).await;
        assert_eq!(narrows, 1);
        assert_eq!(result["claim_to_test"], Value::Null, "{narrower:?}");
        assert!(!text(&result, "caution").contains("claim_to_test"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proposal_that_is_not_testable_is_not_offered() {
    for name in ["absolute", "cannot_fail"] {
        let mock = MockServer::start().await;
        let proposal = narrow_as(Some("It always holds on weekdays."), name);
        mount(&mock, pass("refuted"), form("absolute"), proposal).await;
        let (result, tokens) = verify(&mock, json!({ "claim": "A claim." })).await;

        assert_eq!(result["claim_to_test"], Value::Null, "{name}");
        assert_eq!(result["claim_form"], "absolute");
        let caution = text(&result, "caution");
        assert!(!caution.contains("claim_to_test"), "{caution}");
        // The call ran and answered, so nothing was skipped.
        assert_eq!(result["claim_check_skipped"], Value::Null, "{name}");
        assert_eq!(tokens, 500);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_narrowing_reply_without_its_form_is_not_offered() {
    let mock = MockServer::start().await;
    let bare = ok(&json!({ "claim_to_test": "A narrower claim." }));
    mount(&mock, pass("refuted"), form("absolute"), bare).await;
    let (result, _) = verify(&mock, json!({ "claim": "A claim." })).await;

    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["claim_to_test"], Value::Null);
    assert!(!text(&result, "claim_check_skipped").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn well_formed_results_carry_no_caution_and_are_not_narrowed() {
    for (verdict, name) in [
        ("supported", "absolute"),
        ("supported", "testable"),
        ("refuted", "testable"),
    ] {
        let (result, narrows) = run(verdict, name, Some("Something narrower.")).await;
        assert_eq!(result["claim_form"], name);
        assert_eq!(result["caution"], Value::Null, "{verdict} {name}");
        assert_eq!(result["claim_to_test"], Value::Null, "{verdict} {name}");
        assert_eq!(narrows, 0, "{verdict} {name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_listed_claim_is_flagged_or_not_as_marked() {
    let claims: Vec<Value> = serde_json::from_str(CLAIMS).unwrap();
    assert_eq!(claims.iter().filter(|c| c["flagged"] == true).count(), 8);
    assert_eq!(claims.iter().filter(|c| c["flagged"] == false).count(), 10);
    for case in &claims {
        let mock = MockServer::start().await;
        let name = case["claim_form"].as_str().unwrap();
        let verdict = case["verdict"].as_str().unwrap();
        mount(
            &mock,
            pass(verdict),
            form(name),
            narrow(case["claim_to_test"].as_str()),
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
        assert_eq!(result["claim_to_test"], case["claim_to_test"]);
        let (_, _, narrows) = requests(&mock).await;
        assert_eq!(
            narrows.len(),
            usize::from(verdict == "refuted" && name == "absolute"),
            "{}",
            case["claim"]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_form_reply_keeps_the_verdict_and_says_so() {
    let mock = MockServer::start().await;
    let bad = ok(&json!({ "claim_form": "sideways" }));
    mount(&mock, pass("refuted"), bad, narrow(None)).await;
    let (result, tokens) = verify(&mock, json!({ "claim": "A claim." })).await;

    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["findings"], json!([FINDING]));
    assert!(!text(&result, "claim_check_skipped").is_empty());
    for field in ["claim_form", "caution", "claim_to_test"] {
        assert_eq!(result[field], Value::Null, "{field}");
    }
    assert_eq!(tokens, 400, "the refused reply was still billed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_narrowing_reply_keeps_the_caution_and_says_so() {
    let mock = MockServer::start().await;
    let bad = ok(&json!({ "claim_to_test": 7 }));
    mount(&mock, pass("refuted"), form("absolute"), bad).await;
    let (result, tokens) = verify(&mock, json!({ "claim": "A claim." })).await;

    assert_eq!(result["verdict"], "refuted");
    assert_eq!(result["claim_form"], "absolute");
    assert!(!text(&result, "caution").contains("claim_to_test"));
    assert_eq!(result["claim_to_test"], Value::Null);
    assert!(!text(&result, "claim_check_skipped").is_empty());
    assert_eq!(tokens, 500);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_pass_still_gets_one_form_call() {
    let mock = MockServer::start().await;
    mount(&mock, pass("supported"), form("testable"), narrow(None)).await;
    let (result, tokens) = verify(&mock, json!({ "claim": "A claim.", "passes": 1 })).await;
    let (passes, forms, narrows) = requests(&mock).await;
    assert_eq!((passes.len(), forms.len(), narrows.len()), (1, 1, 0));
    assert_eq!((result["passes"].as_u64(), tokens), (Some(1), 200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_verdict_means_no_narrowing() {
    let mock = MockServer::start().await;
    let bad = ok(&json!({ "verdict": "sideways" }));
    mount(&mock, bad, form("absolute"), narrow(None)).await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let mut params = CallToolRequestParams::new("verify");
    params.arguments = json!({ "claim": "A claim." }).as_object().cloned();
    assert!(client.call_tool(params).await.is_err());
    let (_, _, narrows) = requests(&mock).await;
    assert!(narrows.is_empty());
    client.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_catalog_describes_the_new_fields() {
    let mock = MockServer::start().await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let tools = client.list_all_tools().await.unwrap();
    let tool = tools.iter().find(|t| t.name == "verify").expect("verify");
    let description = tool.description.as_deref().unwrap();
    for needle in ["claim_form", "caution", "claim_to_test"] {
        assert!(description.contains(needle), "description lacks {needle}");
    }
    let output = serde_json::to_value(tool.output_schema.as_deref().unwrap()).unwrap();
    for field in [
        "claim_form",
        "caution",
        "claim_to_test",
        "claim_check_skipped",
    ] {
        assert!(output["properties"].get(field).is_some(), "{field}");
    }
    client.cancel().await.unwrap();
}

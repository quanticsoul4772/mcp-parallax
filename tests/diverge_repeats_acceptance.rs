//! Acceptance tests: `diverge` drops ideas that several lenses repeat, and
//! accepts a source phrase that only differs in punctuation at its ends.
//!
//! They speak only the tool's wire format, so they do not depend on how the
//! change is built. The comparison call is recognised by its output schema,
//! the only one with a `repeats` property.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rmcp::model::CallToolRequestParams;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const COMPARISON: &str = "\"repeats\":";

/// A phrase of each lens's directive, in pass order.
const LENSES: [(&str, &str); 5] = [
    ("invert", "Flip the goal"),
    ("actor", "Change whose problem"),
    ("horizon", "Shift the time scale"),
    ("assumption", "load-bearing assumption the stated"),
    ("class", "Reframe the problem's category"),
];

const FRAMINGS: [&str; 5] = [
    "Deny the centre instead of holding it.",
    "Enemy robots pay a toll on every tile we own.",
    "Over a long match, our colour taxes whoever walks on it.",
    "Suppose towers never needed defending.",
    "This is an economics question: territory drains the visitor.",
];

async fn answer(mock: &MockServer, needle: &str, reply: ResponseTemplate, calls: u64) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains(needle))
        .respond_with(reply)
        .expect(calls)
        .mount(mock)
        .await;
}

fn ok(value: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(end_turn(value))
}

fn pass(framing: &str, phrases: &[&str]) -> Value {
    json!({
        "common_framing": "",
        "framing": framing,
        "implication": "It changes the plan.",
        "number_phrases": phrases,
        "nothing_new": null
    })
}

/// Every lens answers with its entry of `FRAMINGS`.
async fn five_lenses(mock: &MockServer) {
    for ((_, needle), framing) in LENSES.iter().zip(FRAMINGS) {
        answer(mock, needle, ok(&pass(framing, &[])), 1).await;
    }
}

/// Call `diverge` and return its result with the input tokens recorded.
/// A mock reply costs 100, so the tokens count the billed model calls.
async fn diverge(mock: &MockServer, args: Value) -> (Value, u64) {
    let (client, storage, _server) = serve(mock, 2_000).await;
    let mut params = CallToolRequestParams::new("diverge");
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

fn kept(result: &Value) -> Vec<&str> {
    result["perspectives"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["lens"].as_str().unwrap())
        .collect()
}

fn left_out<'a>(result: &'a Value, lens: &str) -> &'a Value {
    result["left_out"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["lens"] == lens)
        .expect(lens)
}

/// The case from the Battlecode rerun: several lenses, one idea.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idea_several_lenses_repeat_is_returned_once() {
    let mock = MockServer::start().await;
    five_lenses(&mock).await;
    answer(
        &mock,
        COMPARISON,
        ok(&json!({ "repeats": ["F3=F2", "F5=F2"] })),
        1,
    )
    .await;

    let (result, tokens) = diverge(&mock, json!({ "problem": "How do we win?" })).await;

    assert_eq!(kept(&result), ["invert", "actor", "assumption"]);
    assert_eq!(result["left_out"].as_array().unwrap().len(), 2);
    for (lens, framing) in [("horizon", FRAMINGS[2]), ("class", FRAMINGS[4])] {
        let dropped = left_out(&result, lens);
        assert_eq!(dropped["framing"], framing);
        assert_eq!(dropped["repeats"], FRAMINGS[1]);
        assert!(
            !dropped["reason"].as_str().unwrap().contains("already_have"),
            "the caller passed no list: {dropped}"
        );
    }
    assert_eq!(result["passes"], 5);
    assert_eq!(result["nothing_new_reason"], Value::Null);
    assert_eq!(result["repeat_check_skipped"], Value::Null);
    assert_eq!(tokens, 600, "five passes and one comparison");
}

/// One call covers both comparisons, and a repeat of a repeat goes too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_call_compares_with_the_list_and_between_lenses() {
    let mock = MockServer::start().await;
    five_lenses(&mock).await;
    let reply = json!({ "repeats": ["F1=I2", "F2=F1", "F4=F3"] });
    answer(&mock, COMPARISON, ok(&reply), 1).await;

    let args = json!({ "problem": "How do we win?", "already_have": ["rush", "block the middle"] });
    let (result, tokens) = diverge(&mock, args).await;

    assert_eq!(kept(&result), ["horizon", "class"]);
    assert_eq!(left_out(&result, "invert")["repeats"], "block the middle");
    assert_eq!(left_out(&result, "actor")["repeats"], FRAMINGS[0]);
    assert_eq!(left_out(&result, "assumption")["repeats"], FRAMINGS[2]);
    assert_eq!(tokens, 600);
}

/// Whichever way round a pair is written, the earlier lens stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_earlier_framing_of_a_pair_is_kept() {
    let mock = MockServer::start().await;
    five_lenses(&mock).await;
    answer(&mock, COMPARISON, ok(&json!({ "repeats": ["F2=F4"] })), 1).await;

    let (result, _) = diverge(&mock, json!({ "problem": "How do we win?" })).await;

    assert_eq!(kept(&result), ["invert", "actor", "horizon", "class"]);
    assert_eq!(left_out(&result, "assumption")["repeats"], FRAMINGS[1]);
}

/// A comparison that fails or makes no sense costs no framing and is reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unusable_comparison_keeps_every_framing_and_says_so() {
    for (reply, billed) in [
        (ResponseTemplate::new(400).set_body_string("no"), 500),
        (ok(&json!({ "repeats": ["F3=F9"] })), 600),
        (ok(&json!({ "repeats": ["F3=F3"] })), 600),
        // No list was passed, so there is no idea to repeat.
        (ok(&json!({ "repeats": ["F3=I1"] })), 600),
        // One bad entry rejects the reply, the good one included.
        (ok(&json!({ "repeats": ["F3=F2", "F0=F1"] })), 600),
    ] {
        let mock = MockServer::start().await;
        five_lenses(&mock).await;
        answer(&mock, COMPARISON, reply, 1).await;

        let (result, tokens) = diverge(&mock, json!({ "problem": "How do we win?" })).await;

        assert_eq!(kept(&result).len(), 5, "{result}");
        assert_eq!(result["left_out"], json!([]));
        assert!(result["repeat_check_skipped"].is_string(), "{result}");
        assert_eq!(tokens, billed);
    }
}

/// Nothing to compare, nothing to pay for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_framing_without_a_list_makes_no_comparison() {
    let mock = MockServer::start().await;
    answer(&mock, LENSES[0].1, ok(&pass(FRAMINGS[0], &[])), 1).await;
    answer(&mock, COMPARISON, ok(&json!({ "repeats": [] })), 0).await;

    let args = json!({ "problem": "How do we win?", "passes": 1 });
    let (result, tokens) = diverge(&mock, args).await;

    assert_eq!(kept(&result), ["invert"]);
    assert_eq!(result["repeat_check_skipped"], Value::Null);
    assert_eq!(tokens, 100);
}

/// Near-copies are still dropped without a call, and are now listed too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn near_copies_are_dropped_in_code_and_listed() {
    let mock = MockServer::start().await;
    for (_, needle) in LENSES {
        answer(&mock, needle, ok(&pass(FRAMINGS[1], &[])), 1).await;
    }
    answer(&mock, COMPARISON, ok(&json!({ "repeats": [] })), 0).await;

    let (result, tokens) = diverge(&mock, json!({ "problem": "How do we win?" })).await;

    assert_eq!(kept(&result), ["invert"]);
    for (lens, _) in &LENSES[1..] {
        assert_eq!(left_out(&result, lens)["repeats"], FRAMINGS[1]);
    }
    assert_eq!(result["left_out"].as_array().unwrap().len(), 4);
    assert_eq!(tokens, 500);
}

async fn number_of(framing: &str, phrase: &str, context: &str) -> Value {
    let mock = MockServer::start().await;
    answer(&mock, LENSES[0].1, ok(&pass(framing, &[phrase])), 1).await;
    let args = json!({ "problem": "Did the build run?", "context": context, "passes": 1 });
    let (result, _) = diverge(&mock, args).await;
    let numbers = result["perspectives"][0]["numbers"].as_array().unwrap();
    assert_eq!(numbers.len(), 1, "{result}");
    numbers[0].clone()
}

/// The phrase that comes back is always one the caller's text holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn punctuation_at_the_ends_of_a_phrase_does_not_cost_the_source() {
    // 0 is stated twice, so no clause stands in for a refused phrase.
    let context = "It ended with exit code 0, yet 0 tests ran. Tax is 10% of income.";
    for phrase in [
        "'exit code 0'",
        "exit code 0.",
        "(exit code 0)",
        "‘exit code 0’;",
    ] {
        let number = number_of("An exit code of 0 hides it.", phrase, context).await;
        assert_eq!(number["unsourced"], false, "{phrase}");
        assert_eq!(number["source_phrases"], json!(["exit code 0"]), "{phrase}");
    }
    // Punctuation that the text does have is kept: 10% is not 10.
    let number = number_of("Take 10 first.", "Tax is 10%", context).await;
    assert_eq!(number["source_phrases"], json!(["Tax is 10%"]));

    // Still refused: other words, only the number, a cut number, and
    // punctuation inside the phrase.
    for phrase in ["an exit code of 0", "'0'", "exit-code 0"] {
        let number = number_of("An exit code of 0 hides it.", phrase, context).await;
        assert_eq!(number["unsourced"], true, "{phrase}");
    }
    let number = number_of("Only 1 matters.", "'Tax is 1'", context).await;
    assert_eq!(number["unsourced"], true);
}

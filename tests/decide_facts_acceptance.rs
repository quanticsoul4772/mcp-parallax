//! Acceptance tests: `decide` says which facts in the caller's input its answer
//! rests on, what in the input is slanted, which facts are missing, and when the
//! ranking is not stable.
//!
//! The model is mocked: these show how the server treats a reply, not whether a
//! real model spots the right fact.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

mod common;
use common::*;

const REVERSED: &str = "listed in the reverse of the order";
const LISTS: [&str; 4] = [
    "relies_on_asserted",
    "relies_on_shown",
    "slant",
    "missing_facts",
];

/// One pass's answer for two options. `scores` follow the order that pass saw;
/// `lists` holds any of the four fact lists, the rest are empty.
fn assessment(scores: [i64; 2], lists: &Value) -> Value {
    let mut answer = json!({
        "methodology": "weigh",
        "deciding_factors": ["coverage"],
        "missing_options": [],
        "option_01_score": scores[0],
        "option_01_rationale": "first as seen",
        "option_02_score": scores[1],
        "option_02_rationale": "second as seen",
    });
    for list in LISTS {
        answer[list] = lists.get(list).cloned().unwrap_or_else(|| json!([]));
    }
    answer
}

/// `decide` over "replays" and "robot notes". Both score pairs are in the
/// caller's order; the reversed pass is sent them swapped, as it sees them.
async fn decide(listed: ([i64; 2], Value), reversed: ([i64; 2], Value)) -> (Value, Vec<String>) {
    let mock = MockServer::start().await;
    let ([a, b], lists) = reversed;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains(REVERSED))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(end_turn(&assessment([b, a], &lists))),
        )
        .mount(&mock)
        .await;
    let (scores, lists) = listed;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(end_turn(&assessment(scores, &lists))),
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

/// A clear, steady win for "replays": no reason of its own for a caution.
const CLEAR: [i64; 2] = [80, 40];

fn caution(result: &Value) -> String {
    result["caution"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn both_passes_are_asked_and_their_lists_are_merged_with_no_extra_call() {
    let (result, requests) = decide(
        (
            CLEAR,
            json!({
                "relies_on_asserted": ["the rules cannot be specified"],
                "relies_on_shown": ["last year 8,822 games ran"],
                "slant": ["'cannot' is said with no reason."],
                "missing_facts": ["When the rules are released."],
            }),
        ),
        (
            CLEAR,
            json!({
                "relies_on_asserted": ["the tools never ran on another game"],
                "slant": ["Only one option gets a cost."],
                "missing_facts": ["How long a spec takes."],
            }),
        ),
    )
    .await;
    assert_eq!(
        result["relies_on_asserted"],
        json!([
            "the rules cannot be specified",
            "the tools never ran on another game"
        ]),
        "{result}"
    );
    assert_eq!(
        result["relies_on_shown"],
        json!(["last year 8,822 games ran"])
    );
    assert_eq!(
        result["slant"],
        json!([
            "'cannot' is said with no reason.",
            "Only one option gets a cost."
        ])
    );
    assert_eq!(
        result["missing_facts"],
        json!(["When the rules are released.", "How long a spec takes."])
    );
    assert_eq!(requests.len(), 2, "no extra model call");
    for body in &requests {
        for list in LISTS {
            assert!(body.contains(list), "the pass is asked for {list}");
        }
    }
}

#[tokio::test]
async fn the_lists_change_no_score_or_winner() {
    let lists = json!({
        "relies_on_asserted": ["a"],
        "relies_on_shown": ["b"],
        "slant": ["c"],
        "missing_facts": ["d"],
    });
    let (with, _) = decide((CLEAR, lists.clone()), (CLEAR, lists)).await;
    let (without, _) = decide((CLEAR, json!({})), (CLEAR, json!({}))).await;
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
    for list in LISTS {
        assert_eq!(without[list], json!([]), "{without}");
    }
}

#[tokio::test]
async fn one_statement_is_listed_once_and_unshown_by_either_pass_counts_as_asserted() {
    let (result, _) = decide(
        (
            CLEAR,
            json!({
                "relies_on_asserted": ["  ", "\"The rules cannot be specified.\""],
                "relies_on_shown": ["Movement wins games", "Ran on 2025"],
            }),
        ),
        (
            CLEAR,
            json!({
                "relies_on_asserted": ["the rules cannot be specified", "movement wins games."],
                "relies_on_shown": ["ran on 2025."],
            }),
        ),
    )
    .await;
    assert_eq!(
        result["relies_on_asserted"],
        json!(["\"The rules cannot be specified.\"", "movement wins games."]),
        "{result}"
    );
    assert_eq!(
        result["relies_on_shown"],
        json!(["Ran on 2025"]),
        "{result}"
    );
}

#[tokio::test]
async fn the_lists_are_kept_short() {
    let lists = |prefix: &str| {
        let entries: Vec<String> = (1..=4).map(|i| format!("{prefix}{i}")).collect();
        json!({
            "relies_on_asserted": entries,
            "slant": entries,
            "missing_facts": entries,
        })
    };
    let (result, _) = decide((CLEAR, lists("a")), (CLEAR, lists("b"))).await;
    assert_eq!(
        result["relies_on_asserted"],
        json!(["a1", "b1", "a2", "b2", "a3", "b3"]),
        "{result}"
    );
    assert_eq!(result["slant"], json!(["a1", "b1", "a2"]), "{result}");
    assert_eq!(result["missing_facts"], json!(["a1", "b1", "a2"]));
}

#[tokio::test]
async fn a_clear_steady_result_with_nothing_flagged_has_no_caution() {
    let shown = json!({ "relies_on_shown": ["last year 8,822 games ran"] });
    let (result, _) = decide((CLEAR, shown.clone()), (CLEAR, shown)).await;
    assert!(result.get("caution").is_none(), "{result}");
}

#[tokio::test]
async fn each_thing_flagged_is_named_in_the_caution() {
    for (list, other) in [
        ("relies_on_asserted", ["slant", "missing_facts"]),
        ("slant", ["relies_on_asserted", "missing_facts"]),
        ("missing_facts", ["relies_on_asserted", "slant"]),
    ] {
        let lists = json!({ list: ["something"] });
        let (result, _) = decide((CLEAR, lists), (CLEAR, json!({}))).await;
        let text = caution(&result);
        assert!(text.contains(list), "{list}: {result}");
        for name in other {
            assert!(!text.contains(name), "{list}: {result}");
        }
        assert!(!text.contains("not stable"), "{list}: {result}");
    }
}

#[tokio::test]
async fn a_ranking_is_called_unstable_only_when_it_is() {
    // (listed scores, reversed scores, what the caution says, why)
    let lead = Some("the lead is");
    let cases = [
        ([60, 55], [60, 55], lead, "a lead of 5"),
        ([60, 51], [60, 50], lead, "a lead of 9.5"),
        ([60, 50], [60, 50], None, "a lead of 10, no score moved"),
        (
            [80, 50],
            [60, 50],
            lead,
            "a lead of 20, the top score moved 20",
        ),
        (
            [79, 50],
            [60, 50],
            None,
            "a lead of 19.5, the top score moved 19",
        ),
        (
            [80, 70],
            [80, 40],
            lead,
            "a lead of 25, the runner-up moved 30",
        ),
        (
            [80, 60],
            [80, 40],
            None,
            "a lead of 30, the runner-up moved 20",
        ),
        (
            [90, 50],
            [55, 60],
            Some("put a different option on top"),
            "the other order put the other option on top",
        ),
    ];
    for (listed, reversed, says, why) in cases {
        let (result, _) = decide((listed, json!({})), (reversed, json!({}))).await;
        let text = caution(&result);
        match says {
            Some(words) => {
                assert!(text.contains("not stable"), "{why}: {result}");
                assert!(text.contains(words), "{why}: {result}");
            }
            None => assert!(!text.contains("not stable"), "{why}: {result}"),
        }
    }
}

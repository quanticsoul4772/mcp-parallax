//! Acceptance for 012-diverge-perspectives (offline mechanism shape).
//!
//! Drives the real server (Anthropic mocked by wiremock): distinct per-lens
//! framings come back lens-labeled with no verdict after one comparison call,
//! and identical framings are dropped in code and listed. The live SC-001/SC-003/SC-004 properties (real divergence; stance
//! does not narrow; no over-divergence) are the dogfood — a mock cannot diverge.
//!
//! Run: `cargo run --example acceptance_diverge`

#![allow(clippy::print_stdout)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use mcp_parallax::client::AnthropicClient;
use mcp_parallax::config::Config;
use mcp_parallax::server::Parallax;
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::clock::SystemClock;
use rmcp::model::CallToolRequestParams;
use rmcp::ServiceExt;
use serde_json::{json, Value};
use std::sync::Arc;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn config() -> Config {
    common::config()
}

fn end_turn(value: &Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.to_string() }],
        "stop_reason": "end_turn",
        "usage": { "input_tokens": 100, "output_tokens": 10 }
    })
}

fn pass(framing: &str, implication: &str) -> Value {
    json!({
        "common_framing": "",
        "framing": framing,
        "implication": implication,
        "number_phrases": [],
        "nothing_new": null
    })
}

async fn serve(
    mock: &MockServer,
) -> (
    rmcp::service::RunningService<rmcp::service::RoleClient, ()>,
    Arc<SqliteStorage>,
    rmcp::service::RunningService<rmcp::service::RoleServer, Parallax>,
) {
    let cfg = config();
    let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
    let anthropic =
        Arc::new(AnthropicClient::with_base_url(&cfg, &mock.uri()).with_backoff_base_ms(1));
    let server = Parallax::new(
        anthropic,
        storage.clone(),
        Arc::new(SystemClock),
        &cfg,
        false,
    )
    .unwrap();
    let (sio, cio) = tokio::io::duplex(64 * 1024);
    let task = tokio::spawn(async move { server.serve(sio).await });
    let client = ().serve(cio).await.unwrap();
    let running = task.await.unwrap().unwrap();
    (client, storage, running)
}

fn dv(problem: &str) -> CallToolRequestParams {
    let mut p = CallToolRequestParams::new("diverge");
    p.arguments = json!({ "problem": problem }).as_object().cloned();
    p
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // Distinct per-lens framings → 5 lens-labeled perspectives, no verdict.
    {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(body_string_contains("You compare new framings"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(end_turn(&json!({ "repeats": [] }))),
            )
            .expect(1)
            .mount(&mock)
            .await;
        for (needle, framing) in [
            (
                "Flip the goal",
                "What if more steps is the fix, each earning trust?",
            ),
            (
                "Change whose problem",
                "Is this the user's problem or the team's metric?",
            ),
            (
                "Shift the time scale",
                "At a one-year horizon, is length even the lever?",
            ),
            (
                "load-bearing assumption",
                "Suppose length was never why people leave.",
            ),
            (
                "Reframe the problem's category",
                "Could this be a naming issue dressed as a flow issue?",
            ),
        ] {
            Mock::given(method("POST"))
                .and(path("/v1/messages"))
                .and(body_string_contains(needle))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(end_turn(&pass(framing, "it changes the frame"))),
                )
                .mount(&mock)
                .await;
        }
        let (client, storage, _srv) = serve(&mock).await;
        let result = client
            .call_tool(dv("We need to cut steps from onboarding."))
            .await
            .unwrap();
        let s = result.structured_content.as_ref().unwrap();
        let ps = s["perspectives"].as_array().unwrap();
        assert_eq!(ps.len(), 5);
        let lenses: Vec<&str> = ps.iter().map(|p| p["lens"].as_str().unwrap()).collect();
        assert_eq!(
            lenses,
            vec!["invert", "actor", "horizon", "assumption", "class"]
        );
        assert_eq!(s["lenses_not_run"], json!([]));
        assert_eq!(s["repeat_check_skipped"], Value::Null);
        assert!(s.get("verdict").is_none());
        assert_eq!(storage.list_invocations().await.unwrap().len(), 1);
        client.cancel().await.unwrap();
        println!("FR-002/003/007 distinct lens-labeled framings, no verdict: PASS");
    }

    // Identical framings across passes → deduplicated to one (earliest lens kept).
    {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(end_turn(&pass(
                "This is really a naming problem, not a flow problem.",
                "Renaming may resolve the felt friction.",
            ))))
            .mount(&mock)
            .await;
        let (client, _s, _srv) = serve(&mock).await;
        let result = client.call_tool(dv("Cut onboarding steps.")).await.unwrap();
        let s = result.structured_content.as_ref().unwrap();
        assert_eq!(s["perspectives"].as_array().unwrap().len(), 1);
        assert_eq!(s["perspectives"][0]["lens"], "invert");
        assert_eq!(s["left_out"].as_array().unwrap().len(), 4);
        assert_eq!(s["passes"], 5);
        client.cancel().await.unwrap();
        println!("FR-004 deterministic dedup (5 identical -> 1): PASS");
    }

    println!("\nacceptance_diverge: ALL CHECKS PASS");
}

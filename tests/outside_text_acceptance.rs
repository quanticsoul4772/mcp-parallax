//! Acceptance tests: text that hooks on the computer add to a `claude_cli`
//! model call is said to be outside the request, and is reported.
//!
//! The contract:
//! - every call asks the CLI for `--output-format stream-json --verbose
//!   --include-hook-events`, and its system prompt says that such text is
//!   `not part of the request`;
//! - a hook "adds text" when, before the model's last message, its report
//!   carries `hookSpecificOutput.additionalContext`, or it is a `SessionStart`
//!   or `UserPromptSubmit` hook that exits 0 with plain (not JSON) stdout;
//! - the invocation record has `outside_text_calls` (model calls that got such
//!   text) and `outside_text_chars` (its characters, trimmed), both `None`
//!   when no call got any;
//! - the results of the reasoning tools then carry `outside_text`
//!   `{calls, hooks, characters, note}`, and no field when there was none.
//!   The text itself is never in the result.

#![allow(clippy::significant_drop_tightening)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use mcp_parallax::client::ClaudeCliClient;
use mcp_parallax::config::{Backend, Config, DEFAULT_CLAUDE_CLI_MODEL};
use mcp_parallax::error::{AppError, Outcome};
use mcp_parallax::routing::{DefaultVar, RoutingTable};
use mcp_parallax::server::Parallax;
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::telemetry::InvocationRecord;
use mcp_parallax::traits::clock::SystemClock;
use mcp_parallax::traits::runner::{CliOutput, CliRequest, CliRunner};
use rmcp::ServiceExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const SESSION_NOTE: &str = "SESSION-NOTE: remember the house rules";
const PROMPT_NOTE: &str = "PROMPT-NOTE: ask for an explicit yes first";
const PLAIN_NOTE: &str = "PLAIN-NOTE from a script";
const LATE_NOTE: &str = "LATE-NOTE after the answer";

/// One `hook_response` line, shaped like Claude Code 2.1.358 prints it.
fn hook(event: &str, stdout: &str, exit_code: i32) -> Value {
    json!({
        "type": "system", "subtype": "hook_response",
        "hook_id": "h", "hook_name": event, "hook_event": event,
        "output": stdout, "stdout": stdout, "stderr": "",
        "exit_code": exit_code, "outcome": "success"
    })
}

fn context(event: &str, text: &str) -> String {
    format!(
        "{}\n",
        json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}})
    )
}

/// Hooks that run before the model answers.
fn before() -> Vec<Value> {
    vec![
        hook("SessionStart", &context("SessionStart", SESSION_NOTE), 0),
        hook(
            "UserPromptSubmit",
            &context("UserPromptSubmit", PROMPT_NOTE),
            0,
        ),
        hook("UserPromptSubmit", &format!("{PLAIN_NOTE}\n"), 0),
    ]
}

/// Hooks whose output no model message follows.
fn after() -> Vec<Value> {
    vec![
        hook("PreToolUse", &context("PreToolUse", LATE_NOTE), 0),
        hook("PostToolUse", &context("PostToolUse", LATE_NOTE), 0),
        hook(
            "Stop",
            &json!({"decision": "block", "reason": LATE_NOTE}).to_string(),
            0,
        ),
    ]
}

/// A stand-in CLI that prints a stream: hooks, the answer, more hooks, the
/// result.
struct StreamCli {
    before: Vec<Value>,
    after: Vec<Value>,
    structured: Value,
    api_error_status: Option<u16>,
    seen: Mutex<Vec<CliRequest>>,
}

impl StreamCli {
    fn new(before: Vec<Value>, after: Vec<Value>, structured: Value) -> Arc<Self> {
        Arc::new(Self {
            before,
            after,
            structured,
            api_error_status: None,
            seen: Mutex::new(Vec::new()),
        })
    }

    fn failing(before: Vec<Value>) -> Arc<Self> {
        Arc::new(Self {
            before,
            after: Vec::new(),
            structured: Value::Null,
            api_error_status: Some(400),
            seen: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait::async_trait]
impl CliRunner for StreamCli {
    async fn run(&self, request: &CliRequest) -> Result<CliOutput, AppError> {
        self.seen.lock().unwrap().push(request.clone());
        let mut lines = self.before.clone();
        lines.push(json!({"type": "system", "subtype": "init"}));
        lines.push(json!({"type": "assistant", "message": {"content": []}}));
        lines.extend(self.after.clone());
        let mut result = json!({
            "type": "result", "subtype": "success",
            "is_error": self.api_error_status.is_some(),
            "usage": {"input_tokens": 100, "output_tokens": 10},
            "total_cost_usd": 0.001
        });
        match self.api_error_status {
            Some(status) => result["api_error_status"] = json!(status),
            None => result["structured_output"] = self.structured.clone(),
        }
        lines.push(result);
        Ok(CliOutput {
            exit_code: Some(0),
            stdout: lines.iter().map(|l| l.to_string() + "\n").collect(),
            stderr: String::new(),
        })
    }
}

fn cli_config() -> Config {
    let mut config = test_config(2_000);
    config.backend = Backend::ClaudeCli;
    config.anthropic_api_key = String::new();
    config.routing = RoutingTable::single(DEFAULT_CLAUDE_CLI_MODEL, DefaultVar::ClaudeCliModel);
    config
}

/// Call one tool; return the structured result (or `None` on a tool error),
/// the invocation record, and the tool's published output schema.
async fn call(
    cli: Arc<StreamCli>,
    name: &str,
    args: &Value,
) -> (Option<Value>, InvocationRecord, Value) {
    let config = cli_config();
    let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
    let folder = std::env::temp_dir().join("parallax-outside-text-test");
    let model = Arc::new(ClaudeCliClient::with_runner(
        &config,
        cli,
        &folder,
        DEFAULT_CLAUDE_CLI_MODEL,
        None,
    ));
    let server = Parallax::new(
        model,
        storage.clone(),
        Arc::new(SystemClock),
        &config,
        false,
    )
    .unwrap();
    let (server_io, client_io) = tokio::io::duplex(256 * 1024);
    let server_task = tokio::spawn(async move { server.serve(server_io).await });
    let client = ().serve(client_io).await.expect("client init");
    let _running = server_task.await.expect("join").expect("server init");
    let schema = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.name == name)
        .and_then(|t| t.output_schema)
        .map(|s| Value::Object((*s).clone()))
        .expect("output schema");
    let structured = match client.call_tool(tool_call(name, args)).await {
        Ok(result) if result.is_error != Some(true) => result.structured_content.clone(),
        _ => None,
    };
    let mut records = storage.list_invocations().await.unwrap();
    assert_eq!(records.len(), 1);
    client.cancel().await.unwrap();
    (structured, records.remove(0), schema)
}

fn next_step() -> Value {
    json!({"next_step": "Bisect the file", "rationale": "Halving isolates it.", "watch_for": null})
}

fn stuck() -> Value {
    json!({"goal": "find the bad key", "blocked": "crash on boot", "tried": ["reading it"]})
}

fn added_chars() -> u64 {
    [SESSION_NOTE, PROMPT_NOTE, PLAIN_NOTE]
        .iter()
        .map(|t| t.chars().count() as u64)
        .sum()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_call_asks_for_hook_reports_and_says_outside_text_is_not_the_request() {
    let cli = StreamCli::new(Vec::new(), Vec::new(), next_step());
    call(cli.clone(), "unstick", &stuck()).await;
    let seen = cli.seen.lock().unwrap().clone();
    let args = &seen[0].args;
    for flag in [
        "stream-json",
        "--verbose",
        "--include-hook-events",
        "--safe-mode",
    ] {
        assert!(args.iter().any(|a| a == flag), "{flag}: {args:?}");
    }
    let prompt = &args[args.iter().position(|a| a == "--system-prompt").unwrap() + 1];
    assert!(prompt.contains("not part of the request"), "{prompt}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn added_text_is_counted_on_the_record_and_said_in_the_result() {
    let cli = StreamCli::new(before(), after(), next_step());
    let (out, record, schema) = call(cli, "unstick", &stuck()).await;
    let out = out.expect("success");
    assert_eq!(out["next_step"], "Bisect the file");
    assert_eq!(out["outside_text"]["calls"], 1);
    assert_eq!(
        out["outside_text"]["hooks"],
        json!(["SessionStart", "UserPromptSubmit"])
    );
    assert_eq!(out["outside_text"]["characters"], added_chars());
    let note = out["outside_text"]["note"].as_str().unwrap();
    assert!(note.contains("hook"), "{note}");
    assert_eq!(record.outside_text_calls, Some(1));
    assert_eq!(record.outside_text_chars, Some(added_chars()));
    let shown = out.to_string();
    for text in [SESSION_NOTE, PROMPT_NOTE, PLAIN_NOTE, LATE_NOTE] {
        assert!(!shown.contains(text), "{shown}");
    }
    assert!(schema["properties"]["outside_text"].is_object(), "{schema}");
    assert!(schema["properties"]["next_step"].is_object(), "{schema}");
    assert_eq!(schema["type"], "object");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_added_text_nothing_is_said() {
    let quiet = vec![
        hook("SessionStart", "", 0),
        hook("UserPromptSubmit", "{\"suppressOutput\": true}\n", 0),
        hook("UserPromptSubmit", "a warning the model never sees", 1),
        hook("PreToolUse", "plain text on a tool hook", 0),
    ];
    let cli = StreamCli::new(quiet, after(), next_step());
    let (out, record, _) = call(cli, "unstick", &stuck()).await;
    let out = out.expect("success");
    assert!(out.get("outside_text").is_none(), "{out}");
    assert_eq!(record.outside_text_calls, None);
    assert_eq!(record.outside_text_chars, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_with_several_calls_counts_each_one() {
    let answer = json!({
        "methodology": "weigh",
        "deciding_factors": ["cost"],
        "missing_options": [],
        "option_01_score": 80,
        "option_01_rationale": "cheap",
        "option_02_score": 20,
        "option_02_rationale": "costly"
    });
    let cli = StreamCli::new(before(), Vec::new(), answer);
    let (out, record, _) = call(
        cli.clone(),
        "decide",
        &json!({"decision": "which store", "options": ["a file", "a database"]}),
    )
    .await;
    let calls = cli.seen.lock().unwrap().len() as u64;
    assert_eq!(calls, 2);
    assert_eq!(out.expect("success")["outside_text"]["calls"], calls);
    assert_eq!(record.outside_text_calls, Some(2));
    assert_eq!(record.outside_text_chars, Some(2 * added_chars()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_call_still_records_the_added_text() {
    let cli = StreamCli::failing(before());
    let (out, record, _) = call(cli, "unstick", &stuck()).await;
    assert!(out.is_none());
    assert_eq!(record.outcome, Outcome::ProviderRejected);
    assert_eq!(record.outside_text_calls, Some(1));
    assert_eq!(record.outside_text_chars, Some(added_chars()));
}

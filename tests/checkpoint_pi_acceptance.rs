//! Acceptance tests: the checkpoint tools read pi session files.
//!
//! The files here are made up in pi's session format (version 3); no real
//! session content.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::needless_pass_by_value)] // small test builders

mod common;

use common::*;
use mcp_parallax::checkpoint::screen::screen;
use mcp_parallax::checkpoint::trajectory::{TrajectoryEntry, TrajectoryWindow};
use mcp_parallax::checkpoint::turn_view::{final_uuid, parse_turn};
use mcp_parallax::checkpoint::SignalKind;
use mcp_parallax::traits::trajectory::{FsTrajectoryReader, TrajectoryReader};
use serde_json::{json, Value};
use wiremock::MockServer;

const SESSION: &str = "pi-fixture-session";

/// Builds a pi session file line by line. Each entry's parent is the entry
/// added before it, unless `at` moves the leaf first.
struct PiLog {
    lines: Vec<String>,
    next: u32,
    leaf: Option<String>,
}

impl PiLog {
    fn new(session: &str) -> Self {
        let header = json!({
            "type": "session", "version": 3, "id": session,
            "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "/fixture/project"
        });
        Self {
            lines: vec![header.to_string()],
            next: 0,
            leaf: None,
        }
    }

    fn entry(&mut self, mut body: Value) -> String {
        self.next += 1;
        let id = format!("e{:07}", self.next);
        body["id"] = json!(id);
        body["parentId"] = self.leaf.as_ref().map_or(Value::Null, |p| json!(p));
        body["timestamp"] = json!("2026-01-01T00:00:00.000Z");
        self.lines.push(body.to_string());
        self.leaf = Some(id.clone());
        id
    }

    /// Move the leaf, as pi does when the user rewinds.
    fn at(&mut self, id: &str) {
        self.leaf = Some(id.to_string());
    }

    fn message(&mut self, message: Value) -> String {
        self.entry(json!({ "type": "message", "message": message }))
    }

    fn user(&mut self, text: &str) -> String {
        self.message(json!({
            "role": "user", "content": [{ "type": "text", "text": text }], "timestamp": 1
        }))
    }

    fn assistant(&mut self, stop_reason: &str, content: Value) -> String {
        self.message(json!({
            "role": "assistant", "content": content, "stopReason": stop_reason,
            "api": "anthropic-messages", "provider": "anthropic", "model": "m", "timestamp": 1
        }))
    }

    fn result(&mut self, call: &str, output: &str, is_error: bool) -> String {
        self.message(json!({
            "role": "toolResult", "toolCallId": call, "toolName": "bash",
            "content": [{ "type": "text", "text": output }], "isError": is_error, "timestamp": 1
        }))
    }

    /// One bash call and its result.
    fn bash(&mut self, command: &str, is_error: bool) -> String {
        let call = format!("toolu_{}", self.next);
        self.assistant(
            "toolUse",
            json!([{ "type": "toolCall", "id": call, "name": "bash",
                     "arguments": { "command": command } }]),
        );
        self.result(&call, "output", is_error)
    }

    fn write(&self, dir: &std::path::Path) -> String {
        let path = dir.join("2026-01-01T00-00-00-000Z_pi.jsonl");
        std::fs::write(&path, self.lines.join("\n") + "\n").unwrap();
        path.to_string_lossy().to_string()
    }
}

async fn read(log: &PiLog) -> TrajectoryWindow {
    let dir = tempfile::tempdir().unwrap();
    let path = log.write(dir.path());
    FsTrajectoryReader.read(&path, SESSION).await.unwrap().0
}

fn commands(window: &TrajectoryWindow) -> Vec<String> {
    window
        .entries
        .iter()
        .filter_map(|e| match e {
            TrajectoryEntry::ToolCall {
                normalized_input, ..
            } => Some(normalized_input.clone()),
            TrajectoryEntry::Assistant { .. } => None,
        })
        .collect()
}

#[tokio::test]
async fn pi_tool_calls_text_and_failures_are_read() {
    let mut log = PiLog::new(SESSION);
    log.message(json!({ "role": "system", "content": "", "sections": {}, "timestamp": 1 }));
    log.user("Make the tests pass.");
    log.assistant(
        "toolUse",
        json!([
            { "type": "thinking", "thinking": "private reasoning" },
            { "type": "text", "text": "Running the tests." },
            { "type": "toolCall", "id": "c1", "name": "Bash",
              "arguments": { "command": "cargo test" } },
            { "type": "toolCall", "id": "c2", "name": "read",
              "arguments": { "path": "a.rs" } }
        ]),
    );
    log.result("c1", "1 failed", true);
    log.result("c2", "fn main() {}", false);
    log.bash("cargo test", true);

    let window = read(&log).await;
    assert_eq!(window.session_id, SESSION);
    assert_eq!(window.entries.len(), 4, "{:?}", window.entries);
    assert!(
        matches!(&window.entries[0], TrajectoryEntry::Assistant { text } if text == "Running the tests.")
    );
    let calls: Vec<(u32, &str, bool)> = window
        .entries
        .iter()
        .filter_map(|e| match e {
            TrajectoryEntry::ToolCall {
                batch_index,
                tool_name,
                failed,
                ..
            } => Some((*batch_index, tool_name.as_str(), *failed)),
            TrajectoryEntry::Assistant { .. } => None,
        })
        .collect();
    assert_eq!(
        calls,
        vec![(1, "bash", true), (1, "read", false), (2, "bash", true)]
    );
}

#[tokio::test]
async fn a_pi_loop_of_failing_commands_fires_both_batch_signals() {
    let mut log = PiLog::new(SESSION);
    log.user("go");
    for _ in 0..4 {
        log.bash("cargo test", true);
    }
    let kinds: Vec<SignalKind> = screen(&read(&log).await).iter().map(|s| s.kind).collect();
    assert!(kinds.contains(&SignalKind::Repetition), "{kinds:?}");
    assert!(kinds.contains(&SignalKind::RepeatedFailure), "{kinds:?}");
}

#[tokio::test]
async fn a_pi_file_larger_than_the_window_still_matches_its_header() {
    let mut log = PiLog::new(SESSION);
    log.user("go");
    for i in 0..200 {
        log.bash(&format!("cmd {i} {}", "x".repeat(20_000)), false);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = log.write(dir.path());
    assert!(std::fs::metadata(&path).unwrap().len() > 3 * 1024 * 1024);
    let (window, _) = FsTrajectoryReader.read(&path, SESSION).await.unwrap();
    let commands = commands(&window);
    assert!(commands.len() > 20, "{}", commands.len());
    assert!(commands.last().unwrap().contains("cmd 199 "));
}

#[tokio::test]
async fn a_pi_session_mismatch_is_refused_naming_both() {
    let mut log = PiLog::new("someone-elses");
    log.bash("ls", false);
    let dir = tempfile::tempdir().unwrap();
    let path = log.write(dir.path());
    let text = FsTrajectoryReader
        .read(&path, SESSION)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        text.contains("someone-elses") && text.contains(SESSION),
        "{text}"
    );
}

#[tokio::test]
async fn an_abandoned_pi_branch_is_not_read() {
    let mut log = PiLog::new(SESSION);
    let prompt = log.user("go");
    for _ in 0..4 {
        log.bash("cargo test", true);
    }
    log.at(&prompt);
    log.bash("ls", false);
    let window = read(&log).await;
    assert_eq!(commands(&window).len(), 1, "{:?}", window.entries);
    assert!(screen(&window).is_empty());
}

#[tokio::test]
async fn a_broken_pi_parent_chain_falls_back_to_file_order() {
    let mut log = PiLog::new(SESSION);
    log.user("go");
    log.bash("first", false);
    log.bash("second", false);
    log.bash("third", false);
    // Damage the second command's assistant line: the chain from the last
    // entry now stops at a parent that was never read.
    let damaged = log
        .lines
        .iter()
        .position(|l| l.contains("\"second\""))
        .unwrap();
    log.lines[damaged] = "{ damaged".to_string();
    let seen = commands(&read(&log).await);
    assert!(seen.iter().any(|c| c.contains("first")), "{seen:?}");
    assert!(seen.iter().any(|c| c.contains("third")), "{seen:?}");
}

#[tokio::test]
async fn aborted_and_errored_pi_replies_are_not_counted() {
    let mut log = PiLog::new(SESSION);
    log.user("go");
    for (i, stop) in ["error", "aborted", "error", "aborted"].iter().enumerate() {
        log.assistant(
            stop,
            json!([{ "type": "toolCall", "id": format!("x{i}"), "name": "bash",
                     "arguments": { "command": "cargo test" } }]),
        );
    }
    log.bash("ls", false);
    let window = read(&log).await;
    assert_eq!(commands(&window).len(), 1, "{:?}", window.entries);
}

#[tokio::test]
async fn the_pi_turn_starts_at_the_last_user_message() {
    let mut log = PiLog::new(SESSION);
    log.user("an earlier prompt");
    log.bash("earlier command", false);
    let prompt = log.user("are you sure about that?");
    log.assistant(
        "toolUse",
        json!([{ "type": "toolCall", "id": "c9", "name": "read",
                 "arguments": { "path": "src/lib.rs" } }]),
    );
    log.result("c9", "version 1.2.3", false);
    let answer = log.assistant("stop", json!([{ "type": "text", "text": "Yes." }]));

    let dir = tempfile::tempdir().unwrap();
    let path = log.write(dir.path());
    let (_, lines) = FsTrajectoryReader.read(&path, SESSION).await.unwrap();
    let turn = parse_turn(&lines);
    assert_eq!(turn.start_uuid.as_deref(), Some(prompt.as_str()));
    assert_eq!(turn.user_prompt, "are you sure about that?");
    assert_eq!(turn.tool_calls_after_prompt, 1);
    assert!(turn.tool_inputs[0].contains("src/lib.rs"));
    assert_eq!(turn.tool_outputs, vec!["version 1.2.3".to_string()]);
    assert_eq!(final_uuid(&lines).as_deref(), Some(answer.as_str()));
}

#[tokio::test]
async fn a_parallax_flag_fed_back_to_pi_does_not_start_a_turn() {
    let mut log = PiLog::new(SESSION);
    let prompt = log.user("the real prompt");
    log.bash("ls", false);
    let flag = format!(
        "{}something",
        mcp_parallax::checkpoint::run::BATCH_FLAG_PREFIX
    );
    log.user(&flag);
    let dir = tempfile::tempdir().unwrap();
    let path = log.write(dir.path());
    let (_, lines) = FsTrajectoryReader.read(&path, SESSION).await.unwrap();
    assert_eq!(
        parse_turn(&lines).start_uuid.as_deref(),
        Some(prompt.as_str())
    );
}

async fn batch(client_args: Value) -> Value {
    let mock = MockServer::start().await;
    let (client, _storage, _server) = serve(&mock, 2_000).await;
    let result = client
        .call_tool(tool_call("checkpoint_batch", &client_args))
        .await
        .unwrap();
    let structured = result.structured_content.clone().unwrap();
    client.cancel().await.unwrap();
    structured
}

#[tokio::test]
async fn checkpoint_batch_flags_a_pi_loop() {
    let mut log = PiLog::new(SESSION);
    log.user("go");
    for _ in 0..4 {
        log.bash("cargo test", true);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = log.write(dir.path());
    let result = batch(json!({ "session_id": SESSION, "transcript_path": path })).await;
    assert_eq!(result["verdict"], "flag", "{result}");
    assert_eq!(result["fail_open"], false);
    assert!(result.get("fail_reason").is_none(), "{result}");
}

#[tokio::test]
async fn a_fail_open_result_says_why() {
    let missing = batch(json!({
        "session_id": SESSION, "transcript_path": "missing/never.jsonl"
    }))
    .await;
    assert_eq!(missing["fail_open"], true);
    let reason = missing["fail_reason"].as_str().expect("fail_reason");
    assert!(reason.contains("does not resolve"), "{reason}");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("other.jsonl");
    std::fs::write(&path, "{\"some\":\"other format\"}\n").unwrap();
    let unknown = batch(json!({
        "session_id": SESSION, "transcript_path": path.to_string_lossy()
    }))
    .await;
    assert_eq!(unknown["fail_open"], true);
    let reason = unknown["fail_reason"].as_str().expect("fail_reason");
    assert!(reason.contains("no session id"), "{reason}");
}

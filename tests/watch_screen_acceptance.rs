//! Acceptance tests: the loop screen leaves a healthy edit-and-retest loop
//! alone and still names a stuck one.
//!
//! The rule: a successful file change (`edit`, `write`, `multiedit`,
//! `notebookedit`) whose name and input are not already among the window's
//! successful file changes clears the counts of every action before it. A
//! failed change, or a repeat of an earlier one, clears nothing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mcp_parallax::checkpoint::screen::screen;
use mcp_parallax::checkpoint::SignalKind::{self, RepeatedFailure, Repetition};
use mcp_parallax::traits::trajectory::{FsTrajectoryReader, TrajectoryReader};
use serde_json::{json, Value};

const SESSION: &str = "watch-fixture";

/// A made-up pi session file, one tool call per assistant message.
struct PiLog {
    lines: Vec<String>,
    next: u32,
}

impl PiLog {
    fn new() -> Self {
        let header = json!({ "type": "session", "version": 3, "id": SESSION });
        Self {
            lines: vec![header.to_string()],
            next: 0,
        }
    }

    fn message(&mut self, message: &Value) {
        let parent = (self.next > 0).then(|| format!("e{}", self.next));
        self.next += 1;
        let id = format!("e{}", self.next);
        self.lines.push(
            json!({ "type": "message", "id": id, "parentId": parent, "message": message })
                .to_string(),
        );
    }

    fn call(&mut self, name: &str, arguments: &Value, failed: bool) {
        let call = format!("c{}", self.next);
        self.message(&json!({
            "role": "assistant", "stopReason": "toolUse",
            "content": [{ "type": "toolCall", "id": call, "name": name, "arguments": arguments }]
        }));
        self.message(&json!({
            "role": "toolResult", "toolCallId": call, "isError": failed, "content": []
        }));
    }

    fn test(&mut self, failed: bool) {
        self.call("bash", &json!({ "command": "cargo test" }), failed);
    }

    fn edit(&mut self, change: &str, failed: bool) {
        self.call(
            "edit",
            &json!({ "path": "src/a.rs", "oldText": "old", "newText": change }),
            failed,
        );
    }
}

async fn kinds_of(lines: &[String]) -> Vec<SignalKind> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let (window, _) = FsTrajectoryReader
        .read(path.to_str().unwrap(), SESSION)
        .await
        .unwrap();
    screen(&window).iter().map(|s| s.kind).collect()
}

async fn kinds(log: &PiLog) -> Vec<SignalKind> {
    kinds_of(&log.lines).await
}

#[tokio::test]
async fn fixing_failures_one_edit_at_a_time_is_quiet() {
    let mut log = PiLog::new();
    for change in ["one", "two", "three"] {
        log.edit(change, false);
        log.test(true);
    }
    assert_eq!(kinds(&log).await, vec![], "mid-way, three failures");
    log.edit("four", false);
    log.test(false);
    assert_eq!(kinds(&log).await, vec![], "after the pass");
}

#[tokio::test]
async fn testing_after_each_small_edit_is_quiet() {
    let mut log = PiLog::new();
    for change in ["one", "two", "three", "four"] {
        log.edit(change, false);
        log.test(false);
    }
    assert_eq!(kinds(&log).await, vec![]);
}

#[tokio::test]
async fn rereading_a_file_after_each_new_write_is_quiet() {
    let mut log = PiLog::new();
    for change in ["one", "two", "three", "four"] {
        log.call(
            "write",
            &json!({ "path": "src/a.rs", "content": change }),
            false,
        );
        log.call("read", &json!({ "path": "src/a.rs" }), false);
    }
    assert_eq!(kinds(&log).await, vec![]);
}

#[tokio::test]
async fn a_new_edit_starts_the_counts_again() {
    let mut log = PiLog::new();
    log.test(true);
    log.test(true);
    log.edit("fix", false);
    log.test(true);
    log.test(true);
    assert_eq!(kinds(&log).await, vec![]);
    log.test(true);
    assert_eq!(kinds(&log).await, vec![RepeatedFailure]);
}

#[tokio::test]
async fn a_failing_command_run_again_and_again_is_named() {
    let mut log = PiLog::new();
    for _ in 0..4 {
        log.test(true);
    }
    assert_eq!(kinds(&log).await, vec![Repetition, RepeatedFailure]);
}

#[tokio::test]
async fn a_rejected_edit_does_not_start_the_counts_again() {
    let mut log = PiLog::new();
    for change in ["one", "two", "three"] {
        log.edit(change, true);
        log.test(true);
    }
    assert_eq!(kinds(&log).await, vec![RepeatedFailure]);
}

#[tokio::test]
async fn the_same_edit_rejected_three_times_is_named() {
    let mut log = PiLog::new();
    for _ in 0..3 {
        log.edit("same", true);
        log.call("read", &json!({ "path": "src/a.rs" }), false);
    }
    assert_eq!(kinds(&log).await, vec![RepeatedFailure]);
}

#[tokio::test]
async fn flipping_between_two_edits_is_named() {
    let mut log = PiLog::new();
    for change in ["one", "two", "one", "two"] {
        log.edit(change, false);
        log.test(true);
    }
    assert_eq!(kinds(&log).await, vec![RepeatedFailure]);
}

#[tokio::test]
async fn the_same_edit_made_again_and_again_is_named() {
    let mut log = PiLog::new();
    for _ in 0..4 {
        log.edit("same", false);
    }
    assert_eq!(kinds(&log).await, vec![Repetition]);
}

#[tokio::test]
async fn a_claude_code_edit_and_retest_loop_is_quiet() {
    let mut lines = Vec::new();
    let mut call = |id: String, name: &str, input: Value, failed: bool| {
        lines.push(
            json!({ "type": "assistant", "sessionId": SESSION, "message": { "content": [
                { "type": "tool_use", "id": id, "name": name, "input": input }] } })
            .to_string(),
        );
        lines.push(
            json!({ "type": "user", "sessionId": SESSION, "message": { "content": [
                { "type": "tool_result", "tool_use_id": id, "is_error": failed }] } })
            .to_string(),
        );
    };
    for (i, name) in ["Edit", "Write", "MultiEdit", "NotebookEdit"]
        .iter()
        .enumerate()
    {
        call(
            format!("e{i}"),
            name,
            json!({ "file_path": "a.rs", "n": i }),
            false,
        );
        call(
            format!("t{i}"),
            "Bash",
            json!({ "command": "cargo test" }),
            true,
        );
    }
    assert_eq!(kinds_of(&lines).await, vec![]);
}

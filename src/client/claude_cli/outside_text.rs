//! Text that hooks on the computer added to one CLI run.
//!
//! The computer's managed hooks run inside every `claude -p` call, and what
//! they add reaches the model beside Parallax's prompt. This reads the CLI's
//! `stream-json` output and says which hooks added text and how much. The
//! text itself is only counted: it is never kept, returned or logged.
//!
//! Pure: no process, no environment read.

use serde_json::Value;
use std::collections::BTreeSet;

/// The events whose plain (not JSON) output the CLI hands to the model.
const PLAIN_TEXT_EVENTS: [&str; 2] = ["SessionStart", "UserPromptSubmit"];

/// What hooks added to one run's model call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddedText {
    /// The names of the events whose hooks added text, sorted.
    pub hooks: BTreeSet<String>,
    /// Characters of the added text, each addition trimmed.
    pub characters: u64,
}

/// The text hooks added before the model's last message, from the CLI's
/// output. `None` when there was none, or when the model sent no message.
#[must_use]
pub fn added_text(stdout: &str) -> Option<AddedText> {
    let lines: Vec<Value> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect();
    let last_message = lines.iter().rposition(|line| line["type"] == "assistant")?;
    let mut added = AddedText::default();
    for line in &lines[..last_message] {
        if line["type"] != "system" || line["subtype"] != "hook_response" {
            continue;
        }
        let event = line["hook_event"].as_str().unwrap_or("unknown");
        let characters = added_characters(line, event);
        if characters > 0 {
            added.characters = added.characters.saturating_add(characters);
            added.hooks.insert(event.to_string());
        }
    }
    (!added.hooks.is_empty()).then_some(added)
}

/// How many characters one hook report gave the model: its
/// `additionalContext` on any event, else the plain output of a successful
/// [`PLAIN_TEXT_EVENTS`] hook.
fn added_characters(report: &Value, event: &str) -> u64 {
    let stdout = report["stdout"].as_str().unwrap_or_default().trim();
    match serde_json::from_str::<Value>(stdout) {
        Ok(json) => json["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .map_or(0, trimmed_characters),
        Err(_) if PLAIN_TEXT_EVENTS.contains(&event) && report["exit_code"] == 0 => {
            trimmed_characters(stdout)
        }
        Err(_) => 0,
    }
}

fn trimmed_characters(text: &str) -> u64 {
    u64::try_from(text.trim().chars().count()).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hook(event: &str, stdout: &str, exit_code: i32) -> Value {
        json!({
            "type": "system", "subtype": "hook_response",
            "hook_event": event, "stdout": stdout, "exit_code": exit_code
        })
    }

    fn stream(lines: &[Value]) -> String {
        lines.iter().map(|l| l.to_string() + "\n").collect()
    }

    fn answer() -> Value {
        json!({"type": "assistant", "message": {"content": []}})
    }

    fn context(text: &str) -> String {
        json!({"hookSpecificOutput": {"additionalContext": text}}).to_string()
    }

    #[test]
    fn context_counts_on_any_event_and_plain_text_on_two() {
        let added = added_text(&stream(&[
            hook("UserPromptSubmit", "  héllo \n", 0),
            hook("SessionStart", "abc", 0),
            hook("PreToolUse", &context(" four "), 0),
            hook("SessionStart", &context("xy"), 0),
            answer(),
        ]))
        .unwrap();
        assert_eq!(added.characters, 5 + 3 + 4 + 2);
        assert_eq!(
            added.hooks.into_iter().collect::<Vec<_>>(),
            ["PreToolUse", "SessionStart", "UserPromptSubmit"]
        );
    }

    #[test]
    fn output_the_model_never_gets_counts_nothing() {
        let quiet = stream(&[
            hook("SessionStart", "  \n", 0),
            hook("SessionStart", "{\"suppressOutput\": true}", 0),
            hook("UserPromptSubmit", &context("   "), 0),
            hook("UserPromptSubmit", "failed", 1),
            hook("PreToolUse", "plain", 0),
            json!({
                "type": "system", "subtype": "hook_started",
                "hook_event": "SessionStart", "stdout": "x", "exit_code": 0
            }),
            answer(),
        ]);
        assert_eq!(added_text(&quiet), None);
    }

    #[test]
    fn only_reports_before_the_last_message_count() {
        let late = hook("PostToolUse", &context("late"), 0);
        let between = stream(&[answer(), late.clone(), answer(), late.clone()]);
        assert_eq!(added_text(&between).unwrap().characters, 4);
        assert_eq!(added_text(&stream(&[answer(), late.clone()])), None);
        // No message at all: nothing came before one.
        assert_eq!(added_text(&stream(&[late])), None);
    }

    #[test]
    fn lines_that_are_not_json_are_skipped() {
        let stdout = format!(
            "noise\n{}{}",
            stream(&[hook("SessionStart", "abc", 0)]),
            stream(&[answer()])
        );
        assert_eq!(added_text(&stdout).unwrap().characters, 3);
        assert_eq!(added_text("not json"), None);
    }
}

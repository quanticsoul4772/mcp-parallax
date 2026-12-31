//! pi session files (format version 3): telling them from Claude Code
//! transcripts, picking the active branch and reading it into entries.
//!
//! A pi file is a tree: the first line is a session header, every other line
//! an entry naming its parent, and a rewind leaves the old branch in the file.

use crate::checkpoint::trajectory::{normalize_input, parse_lines, TrajectoryEntry};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Max bytes read from the start of a file to find the header line.
pub const HEADER_BYTES: u64 = 64 * 1024;

/// Parse the tail window `lines` of the file that starts with `head`, in
/// whichever of the two formats it is. `tail` says the lines are the end of
/// a larger file.
///
/// Returns the entries, the session id the file names and the lines the
/// entries were built from: all of them for a Claude Code transcript, the
/// active branch for a pi session file.
#[must_use]
pub fn parse_window<'a>(
    head: &[u8],
    lines: Vec<&'a str>,
    tail: bool,
) -> (Vec<TrajectoryEntry>, Option<String>, Vec<&'a str>) {
    let Some(session_id) = header_id(head) else {
        let (entries, found_session) = parse_lines(&lines);
        return (entries, found_session, lines);
    };
    let branch = active_branch(&lines, tail);
    (parse_entries(&branch), Some(session_id), branch)
}

/// The `message` of a pi conversation line; `None` for any other line.
#[must_use]
pub fn message(value: &Value) -> Option<&Value> {
    if value["type"] != "message" {
        return None;
    }
    let message = &value["message"];
    message["role"].is_string().then_some(message)
}

/// The content blocks of an assistant reply that counts: `None` for another
/// role, or a reply that errored or was aborted.
#[must_use]
pub fn reply_blocks(message: &Value) -> Option<&[Value]> {
    let cut_short = matches!(message["stopReason"].as_str(), Some("error" | "aborted"));
    if message["role"] != "assistant" || cut_short {
        return None;
    }
    message["content"].as_array().map(Vec::as_slice)
}

/// The session id in a pi header: the first line of `head`.
fn header_id(head: &[u8]) -> Option<String> {
    let first = head.split(|&byte| byte == b'\n').next()?;
    let value: Value = serde_json::from_slice(first).ok()?;
    if value["type"] != "session" {
        return None;
    }
    value["id"].as_str().map(str::to_string)
}

/// A tree entry's id. The header has an `id` too, but is not in the tree.
fn entry_id(value: &Value) -> Option<&str> {
    if value["type"] == "session" {
        return None;
    }
    value["id"].as_str()
}

/// The lines of the active branch, in file order; every line when there are
/// no ids or the tree is damaged.
fn active_branch<'a>(lines: &[&'a str], tail: bool) -> Vec<&'a str> {
    let parsed: Vec<Option<Value>> = lines
        .iter()
        .map(|line| serde_json::from_str(line).ok())
        .collect();
    branch_indices(&parsed, tail).map_or_else(
        || lines.to_vec(),
        |indices| indices.into_iter().map(|i| lines[i]).collect(),
    )
}

/// Follow `parentId` up from the last entry. The indices reached, ascending;
/// `None` means file order.
fn branch_indices(parsed: &[Option<Value>], tail: bool) -> Option<Vec<usize>> {
    let ids: HashMap<&str, usize> = parsed
        .iter()
        .enumerate()
        .filter_map(|(i, value)| Some((entry_id(value.as_ref()?)?, i)))
        .collect();
    let mut at = *ids.values().max()?;
    let mut reached = HashSet::from([at]);
    loop {
        let parent = match parsed[at].as_ref()?.get("parentId") {
            Some(Value::Null) => break,
            parent => parent.and_then(Value::as_str).and_then(|id| ids.get(id)),
        };
        match parent {
            Some(&next) if reached.insert(next) => at = next,
            // The parent is before the window of a larger file, not damaged.
            None if tail && parsed.iter().all(Option::is_some) => break,
            // A cycle, or a damaged chain.
            _ => return None,
        }
    }
    let mut indices: Vec<usize> = reached.into_iter().collect();
    indices.sort_unstable();
    Some(indices)
}

/// Read pi lines (oldest first) into entries; malformed and unknown lines
/// are skipped.
fn parse_entries(lines: &[&str]) -> Vec<TrajectoryEntry> {
    let mut entries = Vec::new();
    let mut batch_index: u32 = 0;
    // toolCall id → index into `entries`, for marking failures from results.
    let mut pending: HashMap<String, usize> = HashMap::new();
    for value in lines
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        let Some(message) = message(&value) else {
            continue;
        };
        if message["role"] == "toolResult" && message["isError"] == true {
            if let Some(TrajectoryEntry::ToolCall { failed, .. }) = message["toolCallId"]
                .as_str()
                .and_then(|id| pending.get(id))
                .and_then(|&index| entries.get_mut(index))
            {
                *failed = true;
            }
        }
        let Some(blocks) = reply_blocks(message) else {
            continue;
        };
        let mut batch_used = false;
        for block in blocks {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(text) = block["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        entries.push(TrajectoryEntry::Assistant {
                            text: text.to_string(),
                        });
                    }
                }
                Some("toolCall") => {
                    if !batch_used {
                        batch_index += 1;
                        batch_used = true;
                    }
                    if let Some(id) = block["id"].as_str() {
                        pending.insert(id.to_string(), entries.len());
                    }
                    entries.push(TrajectoryEntry::ToolCall {
                        batch_index,
                        tool_name: block["name"].as_str().unwrap_or("(unknown)").to_lowercase(),
                        normalized_input: block
                            .get("arguments")
                            .map_or_else(String::new, normalize_input),
                        failed: false,
                    });
                }
                _ => {}
            }
        }
    }
    entries
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::checkpoint::turn_view::{final_uuid, parse_turn};
    use serde_json::json;

    fn entry(id: &str, parent: Option<&str>, message: &Value) -> String {
        json!({ "type": "message", "id": id, "parentId": parent, "message": message }).to_string()
    }

    fn call(id: &str, parent: Option<&str>, stop: &str, command: &str) -> String {
        entry(
            id,
            parent,
            &json!({ "role": "assistant", "stopReason": stop, "content": [
                { "type": "toolCall", "id": format!("call-{id}"), "name": "Bash",
                  "arguments": { "command": command } }
            ]}),
        )
    }

    fn user(id: &str, parent: Option<&str>, content: &Value) -> String {
        entry(id, parent, &json!({ "role": "user", "content": content }))
    }

    fn refs(lines: &[String]) -> Vec<&str> {
        lines.iter().map(String::as_str).collect()
    }

    #[test]
    fn only_a_session_header_with_a_string_id_is_pi() {
        assert_eq!(
            header_id(b"{\"type\":\"session\",\"id\":\"s1\"}\r\n{}").as_deref(),
            Some("s1")
        );
        for other in [
            "",
            "{}",
            "[1]",
            "{\"type\":\"session\",\"id\":7}",
            "{\"type\":\"user\",\"id\":\"s1\"}",
            "{}\n{\"type\":\"session\",\"id\":\"s1\"}",
        ] {
            assert_eq!(header_id(other.as_bytes()), None, "{other}");
        }
    }

    #[test]
    fn the_branch_of_the_last_entry_is_kept_in_file_order() {
        let header = json!({ "type": "session", "id": "s1" }).to_string();
        let lines = vec![
            header,
            user("a", None, &json!("go")),
            call("b", Some("a"), "toolUse", "abandoned"),
            call("c", Some("a"), "toolUse", "kept"),
        ];
        assert_eq!(
            active_branch(&refs(&lines), false),
            vec![lines[1].as_str(), lines[3].as_str()]
        );
    }

    #[test]
    fn a_missing_parent_ends_the_branch_only_in_an_undamaged_tail() {
        let lines = vec![
            call("b", Some("gone"), "toolUse", "abandoned"),
            call("c", Some("gone"), "toolUse", "kept"),
        ];
        assert_eq!(active_branch(&refs(&lines), true), vec![lines[1].as_str()]);
        assert_eq!(active_branch(&refs(&lines), false), refs(&lines));
        let damaged = vec![lines[0].clone(), "{ cut".to_string(), lines[1].clone()];
        assert_eq!(active_branch(&refs(&damaged), true), refs(&damaged));
    }

    #[test]
    fn a_cycle_or_lines_without_ids_mean_file_order() {
        let cycle = vec![
            call("a", Some("b"), "toolUse", "one"),
            call("b", Some("a"), "toolUse", "two"),
        ];
        assert_eq!(active_branch(&refs(&cycle), true), refs(&cycle));
        let old = vec!["{\"type\":\"message\"}".to_string(), "nope".to_string()];
        assert_eq!(active_branch(&refs(&old), false), refs(&old));
    }

    #[test]
    fn cut_short_replies_are_skipped_and_errors_mark_their_call() {
        let lines = vec![
            call("a", None, "aborted", "never ran"),
            call("b", Some("a"), "toolUse", "ran"),
            entry(
                "c",
                Some("b"),
                &json!({ "role": "toolResult", "toolCallId": "call-b", "isError": true }),
            ),
        ];
        let entries = parse_entries(&refs(&lines));
        assert_eq!(
            entries,
            vec![TrajectoryEntry::ToolCall {
                batch_index: 1,
                tool_name: "bash".to_string(),
                normalized_input: "{command=ran;}".to_string(),
                failed: true,
            }]
        );
    }

    #[test]
    fn turn_data_is_found_without_the_header_line() {
        let lines = vec![
            user("a", None, &json!("the prompt")),
            call("b", Some("a"), "toolUse", "cargo test"),
            entry(
                "c",
                Some("b"),
                &json!({ "role": "toolResult", "toolCallId": "call-b",
                         "content": [{ "type": "text", "text": "ok" }] }),
            ),
            entry(
                "d",
                Some("c"),
                &json!({ "role": "assistant", "stopReason": "stop",
                         "content": [{ "type": "text", "text": "Done." }] }),
            ),
            entry(
                "e",
                Some("d"),
                &json!({ "role": "assistant", "stopReason": "error",
                         "content": [{ "type": "text", "text": "partial" }] }),
            ),
        ];
        let turn = parse_turn(&lines);
        assert_eq!(turn.start_uuid.as_deref(), Some("a"));
        assert_eq!(turn.user_prompt, "the prompt");
        assert_eq!(turn.tool_inputs, vec!["cargo test".to_string()]);
        assert_eq!(turn.tool_outputs, vec!["ok".to_string()]);
        assert_eq!(turn.tool_calls_after_prompt, 1);
        assert_eq!(final_uuid(&lines).as_deref(), Some("d"));
    }
}

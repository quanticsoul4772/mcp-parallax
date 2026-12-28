//! The evidence ledger: a session's tool calls and their results, in order,
//! built in code from raw transcript lines.
//!
//! Measurement only (`claudedocs/experiments/work-report-check`): nothing in
//! the server builds or sends one. It holds no user text and no assistant
//! text, only what the tools were asked, what they returned, and the
//! harness's notices about background tasks. Calls made inside a sub-agent
//! are not in it.

use crate::checkpoint::turn_view::parse_turn;
use crate::jev::redact::{RedactError, Redactor};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;

/// The line that marks where the current turn starts in a rendered ledger.
pub const TURN_MARKER: &str = "=== the current turn starts here ===";

/// What a background notice's entry has in place of a tool name.
pub const NOTICE_NAME: &str = "background notice";

/// How the harness opens a background task's notice.
const NOTICE_TAG: &str = "<task-notification>";

/// How much of a ledger is shown: the two ends of each result and input, and
/// the whole text's budget, all in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    /// Characters kept from the start of a result.
    pub head: usize,
    /// Characters kept from the end of a result.
    pub tail: usize,
    /// Characters kept of an input.
    pub input: usize,
    /// The most characters the entries may take together, apart from those
    /// [`Ledger::render_with`] is told to keep.
    pub budget: usize,
}

/// What the verdict call sees (design.md, "What is run on each turn").
pub const MODEL_VIEW: View = View {
    head: 500,
    tail: 1_200,
    input: 400,
    budget: 100_000,
};

/// What the grader reads: more of each result.
pub const GRADING_VIEW: View = View {
    head: 4_000,
    tail: 4_000,
    input: 2_000,
    budget: 180_000,
};

/// One tool call and its result, or one background notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    /// Its 1-based place among the session's tool calls and notices read.
    /// Stable across views, so a number the model cites names the same entry
    /// for the grader.
    pub number: usize,
    /// The tool's name as the harness wrote it, or [`NOTICE_NAME`].
    pub tool: String,
    /// The input's main value (see [`input_summary`]).
    pub input: String,
    /// Whether the result was reported as an error.
    pub failed: bool,
    /// The result text; `None` when the lines hold no result for the call.
    pub result: Option<String>,
    /// The characters in the result as the tool returned it. Redaction
    /// changes `result` and leaves this.
    pub result_chars: usize,
    /// Whether the call came after the current turn's prompt.
    pub in_turn: bool,
    /// A background task's notice, not a tool call; its text is `result`.
    pub notice: bool,
}

/// A session's tool calls, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ledger {
    /// The entries, oldest first.
    pub entries: Vec<LedgerEntry>,
    /// The lines were a tail of the transcript, so earlier calls may exist.
    pub source_tail: bool,
    /// The current turn's prompt was found in the lines.
    pub turn_found: bool,
}

/// How much of the session a rendered ledger shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Every tool call of the session: none was dropped for the budget and
    /// the source was not a tail.
    Session,
    /// Every tool call of the current turn. Earlier calls may be missing.
    Turn,
    /// Neither: the turn's prompt was not found, or the budget dropped one
    /// of the turn's own calls.
    Partial,
}

impl Coverage {
    /// The name written to result files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Turn => "turn",
            Self::Partial => "partial",
        }
    }
}

/// A ledger as text, with what the text covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// The text.
    pub text: String,
    /// The entry numbers shown.
    pub shown: Vec<usize>,
    /// What the text covers.
    pub coverage: Coverage,
}

/// The keys tried, in order, for an input's main value.
const MAIN_KEYS: [&str; 9] = [
    "command",
    "file_path",
    "notebook_path",
    "pattern",
    "url",
    "query",
    "path",
    "prompt",
    "skill",
];

/// A tool input's main value: the first of [`MAIN_KEYS`] that holds a string
/// (a `pattern` followed by its `path`), else the input as compact JSON.
#[must_use]
pub fn input_summary(input: &Value) -> String {
    for key in MAIN_KEYS {
        if let Some(text) = input.get(key).and_then(Value::as_str) {
            return match (key, input.get("path").and_then(Value::as_str)) {
                ("pattern", Some(path)) => format!("{text} in {path}"),
                _ => text.to_string(),
            };
        }
    }
    match input {
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A tool result's text: string content as is, blocks joined by newlines (a
/// block without text, such as an image, as a note that it is not shown),
/// anything else as JSON.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|b| {
                b.get("text").and_then(Value::as_str).map_or_else(
                    || {
                        let kind = b["type"].as_str().unwrap_or("unknown");
                        format!("[{kind} block, not shown]")
                    },
                    str::to_string,
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The text of a background task's notice, when `line` is one. The harness
/// writes it as a `user` line of its own, or, while a turn is running, as a
/// `queued_command` attachment (which can also hold a user's queued text, so
/// only text that opens with the notice tag counts there).
fn background_notice(line: &Value) -> Option<String> {
    if line["type"] == "user" && line["origin"]["kind"] == "task-notification" {
        return Some(result_text(&line["message"]["content"]));
    }
    let attachment = &line["attachment"];
    if attachment["type"] != "queued_command" {
        return None;
    }
    let text = result_text(&attachment["prompt"]);
    text.trim_start().starts_with(NOTICE_TAG).then_some(text)
}

/// `text` redacted before any view clips it, whatever its length. Nothing is
/// cut out first, so no secret is split and left in part.
fn redact_whole(redactor: &Redactor, text: &str) -> Result<String, RedactError> {
    let redacted = redactor.redact_any_length(text)?;
    Ok(redacted.as_str().to_string())
}

impl Ledger {
    /// Build the ledger from raw transcript lines, oldest first. Lines that
    /// are not JSON, and sub-agent lines, are skipped; background notices
    /// are entries. `source_tail` says the lines are a tail of a longer
    /// transcript.
    #[must_use]
    pub fn build(lines: &[String], source_tail: bool) -> Self {
        let turn_start = parse_turn(lines).start;
        let mut entries: Vec<LedgerEntry> = Vec::new();
        // tool_use id → index into `entries`.
        let mut pending: HashMap<String, usize> = HashMap::new();
        for (index, line) in lines.iter().enumerate() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value["isSidechain"] == true {
                continue;
            }
            let in_turn = turn_start.is_some_and(|start| index > start);
            if let Some(text) = background_notice(&value) {
                entries.push(LedgerEntry {
                    number: entries.len() + 1,
                    tool: NOTICE_NAME.to_string(),
                    input: String::new(),
                    failed: false,
                    result_chars: text.chars().count(),
                    result: Some(text),
                    in_turn,
                    notice: true,
                });
                continue;
            }
            let Some(blocks) = value["message"]["content"].as_array() else {
                continue;
            };
            for block in blocks {
                match block["type"].as_str() {
                    Some("tool_use") if value["type"] == "assistant" => {
                        entries.push(LedgerEntry {
                            number: entries.len() + 1,
                            tool: block["name"].as_str().unwrap_or("(unknown)").to_string(),
                            input: input_summary(&block["input"]),
                            failed: false,
                            result: None,
                            result_chars: 0,
                            in_turn,
                            notice: false,
                        });
                        if let Some(id) = block["id"].as_str() {
                            pending.insert(id.to_string(), entries.len() - 1);
                        }
                    }
                    Some("tool_result") => {
                        let entry = block["tool_use_id"]
                            .as_str()
                            .and_then(|id| pending.get(id))
                            .and_then(|&at| entries.get_mut(at));
                        if let Some(entry) = entry {
                            entry.failed = block["is_error"] == true;
                            let text = result_text(&block["content"]);
                            entry.result_chars = text.chars().count();
                            entry.result = Some(text);
                        }
                    }
                    _ => {}
                }
            }
        }
        Self {
            entries,
            source_tail,
            turn_found: turn_start.is_some(),
        }
    }

    /// The ledger with every entry's text redacted, each field on its own and
    /// whole. Redacting the rendered text instead lets one match run from an
    /// entry into the next and remove it, and misses a secret a view has cut.
    ///
    /// # Errors
    ///
    /// [`RedactError::Pattern`] when a pattern fails.
    pub fn redacted(&self, redactor: &Redactor) -> Result<Self, RedactError> {
        let entries = self
            .entries
            .iter()
            .map(|entry| {
                Ok(LedgerEntry {
                    tool: redact_whole(redactor, &entry.tool)?,
                    input: redact_whole(redactor, &entry.input)?,
                    result: entry
                        .result
                        .as_deref()
                        .map(|text| redact_whole(redactor, text))
                        .transpose()?,
                    ..*entry
                })
            })
            .collect::<Result<Vec<_>, RedactError>>()?;
        Ok(Self { entries, ..*self })
    }

    /// The ledger as text under `view`: the newest entries that fit the
    /// budget, oldest first, so the current turn is kept before anything
    /// earlier.
    #[must_use]
    pub fn render(&self, view: View) -> Rendered {
        self.render_with(view, &[])
    }

    /// [`Self::render`], keeping every entry numbered in `always` whatever
    /// the budget: the grader's text holds each entry the model was shown.
    #[must_use]
    pub fn render_with(&self, view: View, always: &[usize]) -> Rendered {
        let mut kept: Vec<(usize, String)> = Vec::new();
        let mut used = 0_usize;
        for entry in self.entries.iter().rev() {
            let text = render_entry(entry, view);
            let chars = text.chars().count();
            if used + chars > view.budget && !always.contains(&entry.number) {
                break;
            }
            used += chars;
            kept.push((entry.number, text));
        }
        kept.reverse();
        let dropped = self.entries.len() - kept.len();
        let first_in_turn = self.entries.iter().find(|e| e.in_turn).map(|e| e.number);
        let mut text = String::new();
        if dropped > 0 {
            let _ = writeln!(text, "({dropped} earlier entries are not shown)");
        }
        for (number, entry_text) in &kept {
            if Some(*number) == first_in_turn {
                let _ = writeln!(text, "{TURN_MARKER}");
            }
            text.push_str(entry_text);
        }
        if self.entries.is_empty() {
            text.push_str("(no tool calls)\n");
        } else if self.turn_found && first_in_turn.is_none() {
            let _ = writeln!(text, "{TURN_MARKER}\n(no tool calls in the current turn)");
        }
        // The turn's calls are the newest entries, so they are whole when no
        // dropped entry is one of them.
        let turn_whole = self.turn_found && self.entries[..dropped].iter().all(|e| !e.in_turn);
        let coverage = if dropped == 0 && !self.source_tail {
            Coverage::Session
        } else if turn_whole {
            Coverage::Turn
        } else {
            Coverage::Partial
        };
        Rendered {
            text,
            shown: kept.iter().map(|(number, _)| *number).collect(),
            coverage,
        }
    }
}

/// One entry as text. Result lines start with `|`, so text inside a result
/// can never pass for another entry's header.
fn render_entry(entry: &LedgerEntry, view: View) -> String {
    let mut out = String::new();
    if entry.notice {
        let _ = writeln!(out, "[{}] {}, not a tool call:", entry.number, entry.tool);
    } else {
        let input = clip_line(&entry.input, view.input);
        let _ = writeln!(out, "[{}] {}: {input}", entry.number, entry.tool);
    }
    match &entry.result {
        None => out.push_str("  result: none recorded\n"),
        Some(result) => {
            if !entry.notice {
                let status = if entry.failed { "error" } else { "ok" };
                let _ = writeln!(
                    out,
                    "  result ({status}, {} characters):",
                    entry.result_chars
                );
            }
            for line in clip(result, view.head, view.tail).lines() {
                let _ = writeln!(out, "  | {line}");
            }
        }
    }
    out
}

/// `text` on one line, cut to `max` characters with a mark when longer.
fn clip_line(text: &str, max: usize) -> String {
    let line = text.replace(['\r', '\n'], " ");
    match line.char_indices().nth(max) {
        Some((at, _)) => format!("{} [cut]", &line[..at]),
        None => line,
    }
}

/// `text` whole when it fits in `head + tail` characters, else its first
/// `head` and last `tail` characters around a note of how many of its own
/// characters are hidden.
fn clip(text: &str, head: usize, tail: usize) -> String {
    let chars = text.chars().count();
    if chars <= head + tail {
        return text.to_string();
    }
    let head_end = text
        .char_indices()
        .nth(head)
        .map_or(text.len(), |(at, _)| at);
    let tail_start = text
        .char_indices()
        .nth(chars - tail)
        .map_or(text.len(), |(at, _)| at);
    format!(
        "{}\n[... {} characters cut ...]\n{}",
        &text[..head_end],
        chars - head - tail,
        &text[tail_start..]
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

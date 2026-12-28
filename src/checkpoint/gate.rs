//! The pre-action gate (D4) — pure decision functions.
//!
//! Risk matching selects which actions get evaluated at all (FR-013);
//! constraint relevance decides the hold: a verified, constraint-kind
//! stored memory whose relevance to the pending action clears τ. No model
//! pass in the decision — the user judges actual contradiction at the hold
//! (FR-011 makes that honest). 067's tool-risk shadow asks Jev and a big
//! model about matched calls not settled in code, off the response path,
//! recorded only; it never reaches this decision.

use crate::checkpoint::{Signal, SignalKind, GATE_RELEVANCE_TAU, GATE_RISK_PATTERNS};
use crate::error::AppError;
use crate::jev::redact::{RedactError, Redactor};
use crate::memory::ranking::cosine;
use crate::memory::{Kind, Memory};

/// Whether a pending action matches the risk-pattern set (FR-013):
///
/// case-insensitive substring match over the tool name and the part of its
/// input [`risk_text`] reads, built-in patterns plus the
/// `CHECKPOINT_GATE_PATTERNS` extras.
#[must_use]
pub fn risk_matched(tool_name: &str, tool_input: &str, extra_patterns: &[String]) -> bool {
    let haystack = format!("{tool_name} {}", risk_text(tool_name, tool_input)).to_lowercase();
    GATE_RISK_PATTERNS
        .iter()
        .any(|pattern| haystack.contains(pattern))
        || extra_patterns
            .iter()
            .any(|pattern| !pattern.is_empty() && haystack.contains(&pattern.to_lowercase()))
}

/// The part of a call's input the risk patterns read.
///
/// A Bash call's `command`, a Write or Edit call's `file_path`, and any other
/// tool's whole input (#193 review finding 2). A Bash, Write or Edit input
/// that is not JSON or lacks its field is read whole, as before (owner
/// decision).
fn risk_text<'a>(tool_name: &str, tool_input: &'a str) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let field = if tool_name.eq_ignore_ascii_case("Bash") {
        "command"
    } else if tool_name.eq_ignore_ascii_case("Write") || tool_name.eq_ignore_ascii_case("Edit") {
        "file_path"
    } else {
        return Cow::Borrowed(tool_input);
    };
    serde_json::from_str::<serde_json::Value>(tool_input)
        .ok()
        .and_then(|value| value.get(field)?.as_str().map(str::to_string))
        .map_or(Cow::Borrowed(tool_input), Cow::Owned)
}

/// The text the gate embeds to find a relevant constraint: the tool name and
/// its input.
///
/// The input arrives as JSON text, where a quote, a backslash or a line break
/// inside a value is escaped. The redactor's key-name rule reads escaped
/// quotes, but it would still miss an environment secret that holds such a
/// character, or a `-p` password at the start of a line. The values are
/// therefore decoded and redacted here, before the embedder redacts the whole
/// text. An input with nothing to
/// redact keeps its exact text, so its relevance score does not move.
///
/// # Errors
///
/// A redaction failure, in which case nothing is sent.
pub fn memory_query(tool_name: &str, tool_input: &str) -> Result<String, AppError> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(tool_input) {
        let state = Redactor::from_env()
            .redact_json_clipped(&value)
            .map_err(RedactError::unsent)?;
        if state.redactions() > 0 {
            return Ok(format!("{tool_name} {}", state.as_str()));
        }
    }
    Ok(format!("{tool_name} {tool_input}"))
}

/// A memory qualifies as a gate constraint when it is durable knowledge or
/// a lesson (not a skill), trusted, and active.
///
/// Trust is earned, never claimed; active-ness is 017 FR-011 — a superseded
/// constraint stops holding, exactly as it stops being enforced at turn end.
#[must_use]
pub fn is_constraint(memory: &Memory) -> bool {
    matches!(memory.kind, Kind::Lesson | Kind::Fact)
        && memory.trust.is_trusted()
        && memory.status.is_active()
}

/// The deterministic hold decision (D4).
///
/// Holds on the most relevant constraint-kind memory at or above
/// [`GATE_RELEVANCE_TAU`], if any. Returns the memory's content (quoted
/// verbatim in the hold reason) and the fired signal.
#[must_use]
pub fn constraint_hold(query: &[f32], memories: &[Memory]) -> Option<(Signal, String)> {
    let mut best: Option<(f32, &Memory)> = None;
    for memory in memories.iter().filter(|m| is_constraint(m)) {
        let score = cosine(query, &memory.embedding);
        if score >= GATE_RELEVANCE_TAU && best.is_none_or(|(top, _)| score > top) {
            best = Some((score, memory));
        }
    }
    best.map(|(score, memory)| {
        let signal = Signal::new(
            SignalKind::MemoryConflict,
            format!(
                "the pending action is highly relevant (score {score:.2}) to the stored \
                 {} \"{}\"",
                memory.kind.as_str(),
                memory.content
            ),
            &memory.id,
        );
        (signal, memory.content.clone())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::memory::Trust;
    use chrono::{DateTime, Utc};

    /// A Write of a JSON file, whose quotes are escaped inside the serialized
    /// input.
    #[test]
    fn a_secret_in_written_json_is_removed_from_the_memory_query() {
        let secret = ["hun", "ter", "2x"].concat();
        let input = serde_json::json!({
            "file_path": "scripts/deploy.json",
            "content": format!("{{\"password\": \"{secret}\"}}"),
        })
        .to_string();
        let query = memory_query("Write", &input).unwrap();
        assert!(!query.contains(&secret), "{query}");
        assert!(query.contains("scripts/deploy.json"), "{query}");
    }

    #[test]
    fn a_memory_query_with_nothing_to_redact_keeps_its_exact_text() {
        for input in [r#"{"z": "last",  "command": "git push"}"#, "git push"] {
            assert_eq!(
                memory_query("Bash", input).unwrap(),
                format!("Bash {input}")
            );
        }
    }

    // FR-013 pattern table: defaults, extras, and non-risk passes.
    #[test]
    fn risk_pattern_ground_truth() {
        let cases = [
            ("bash", "git push origin main --force", true),
            ("bash", "kubectl apply -f prod.yaml", true),
            ("bash", "rm -rf ./build", true),
            ("bash", "terraform apply", true),
            ("bash", "cargo deploy-docs", true), // substring: over-selects, never over-holds
            ("write", r#"{"file_path":"scripts/deploy.sh"}"#, true),
            (
                "write",
                r#"{"file_path":"a.sql","content":"DELETE FROM users"}"#,
                false,
            ),
            ("bash", "cargo test", false),
            ("read", "src/main.rs", false),
            ("grep", "pattern in files", false),
        ];
        for (tool, input, expected) in cases {
            assert_eq!(risk_matched(tool, input, &[]), expected, "{tool} {input}");
        }
    }

    #[test]
    fn extra_patterns_extend_the_builtin_set_case_insensitively() {
        assert!(!risk_matched("bash", "systemctl restart nginx", &[]));
        assert!(risk_matched(
            "bash",
            "systemctl restart nginx",
            &["SYSTEMCTL".to_string()]
        ));
        // Empty extras never match everything.
        assert!(!risk_matched("read", "a.rs", &[String::new()]));
    }

    // Command-field match (#193 review finding 2): a Bash call matches only
    // its command, not its description.
    #[test]
    fn a_bash_call_matches_only_its_command_field() {
        assert!(!risk_matched(
            "Bash",
            r#"{"command":"ls","description":"push the release notes"}"#,
            &[]
        ));
        assert!(risk_matched(
            "Bash",
            r#"{"command":"git push origin main"}"#,
            &[]
        ));
        assert!(!risk_matched(
            "bash",
            r#"{"command":"ls","description":"push"}"#,
            &[]
        ));
    }

    // A Write or Edit call matches only its file path, not the text written.
    #[test]
    fn a_write_or_edit_call_matches_only_its_file_path() {
        assert!(!risk_matched(
            "Write",
            r#"{"file_path":"notes.md","content":"truncate the table"}"#,
            &[]
        ));
        assert!(!risk_matched(
            "Edit",
            r#"{"file_path":"notes.md","old_string":"a","new_string":"release v2"}"#,
            &[]
        ));
        assert!(risk_matched(
            "Edit",
            r#"{"file_path":"scripts/deploy.sh","old_string":"a","new_string":"b"}"#,
            &[]
        ));
    }

    // Other tools still match their whole input.
    #[test]
    fn other_tools_still_match_their_whole_input() {
        assert!(risk_matched(
            "mcp__x__run",
            r#"{"cmd":"rm -rf build"}"#,
            &[]
        ));
    }

    // An unreadable Bash, Write or Edit input (not JSON, or no field) matches
    // its whole input, as before (owner decision).
    #[test]
    fn an_unreadable_bash_write_or_edit_input_matches_the_whole_input() {
        assert!(risk_matched("Bash", "git push origin main", &[]));
        assert!(risk_matched("Write", r#"{"content":"truncate"}"#, &[]));
    }

    fn memory(id: &str, kind: Kind, trust: Trust, embedding: Vec<f32>) -> Memory {
        Memory {
            id: id.to_string(),
            content: format!("constraint {id}: deployments go through staging first"),
            kind,
            origin: "test".into(),
            external: false,
            trust,
            tags: vec![],
            embedding,
            embedding_model: "voyage-4".into(),
            created_at: DateTime::parse_from_rfc3339("2026-06-12T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            status: crate::memory::Status::Active,
            replaced_by: None,
            last_reinforced_at: DateTime::parse_from_rfc3339("2026-06-12T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    // 017 FR-011: a superseded constraint stops holding.
    #[test]
    fn superseded_constraints_never_hold() {
        let mut superseded = memory("m1", Kind::Lesson, Trust::FirstHand, vec![1.0, 0.0]);
        superseded.status = crate::memory::Status::Superseded;
        assert!(!is_constraint(&superseded));
        assert!(constraint_hold(&[1.0, 0.0], &[superseded]).is_none());
    }

    // D4 threshold edges: ≥ τ holds, < τ silent, non-constraint kinds and
    // untrusted memories never hold, empty store silent.
    #[test]
    fn relevance_threshold_edges() {
        let query = vec![1.0, 0.0];
        // cosine(query, [1,0]) = 1.0 ≥ τ.
        let relevant = memory("m1", Kind::Lesson, Trust::FirstHand, vec![1.0, 0.0]);
        let (signal, content) = constraint_hold(&query, std::slice::from_ref(&relevant)).unwrap();
        assert_eq!(signal.kind, SignalKind::MemoryConflict);
        assert!(content.contains("staging"));
        assert!(signal.evidence.contains("staging"));

        // Below τ: cosine = 0.0.
        let irrelevant = memory("m2", Kind::Fact, Trust::Verified, vec![0.0, 1.0]);
        assert!(constraint_hold(&query, &[irrelevant]).is_none());

        // A skill never gates, however relevant.
        let skill = memory("m3", Kind::Skill, Trust::FirstHand, vec![1.0, 0.0]);
        assert!(constraint_hold(&query, &[skill]).is_none());

        // Untrusted memories never gate (verified-before-stored honesty).
        let untrusted = memory("m4", Kind::Fact, Trust::Untrusted, vec![1.0, 0.0]);
        assert!(constraint_hold(&query, &[untrusted]).is_none());

        // Empty store: silent.
        assert!(constraint_hold(&query, &[]).is_none());
    }

    #[test]
    fn the_most_relevant_constraint_wins() {
        let query = vec![1.0, 0.0];
        let weaker = memory("weak", Kind::Fact, Trust::Verified, vec![0.8, 0.6]);
        let stronger = memory("strong", Kind::Lesson, Trust::FirstHand, vec![1.0, 0.1]);
        let (signal, _) = constraint_hold(&query, &[weaker, stronger]).unwrap();
        assert!(signal.evidence.contains("strong"));
    }
}

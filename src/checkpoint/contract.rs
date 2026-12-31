//! Wire types for the three checkpoint tools (MCP-side; data-model.md §3).
//!
//! These are not model-hop schemas — the flat+closed invariant does not
//! apply (the one model hop lives in [`crate::checkpoint::review`]). Verdict
//! subsets per boundary are enforced at construction: the gate can never
//! flag, the feedback boundaries can never hold.

use crate::checkpoint::{Signal, SignalKind, Verdict};
use serde::{Deserialize, Serialize};

/// `checkpoint_action` input.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[schemars(description = "`checkpoint_action` input.")]
pub struct CheckpointActionParams {
    /// The harness session identifier; must match the transcript (for a pi
    /// session file, the id in its first line).
    pub session_id: String,
    /// Path to the session's transcript (.jsonl): a Claude Code transcript or
    /// a pi session file. Validated and read as a bounded tail window.
    pub transcript_path: String,
    /// Name of the pending tool.
    pub tool_name: String,
    /// The pending tool's input, serialized; matched against the
    /// risk-pattern set and embedded for constraint recall.
    pub tool_input: String,
}

/// `checkpoint_batch` input.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[schemars(description = "`checkpoint_batch` input.")]
pub struct CheckpointBatchParams {
    /// The harness session identifier; must match the transcript (for a pi
    /// session file, the id in its first line).
    pub session_id: String,
    /// Path to the session's transcript (.jsonl): a Claude Code transcript or
    /// a pi session file. Validated and read as a bounded tail window.
    pub transcript_path: String,
}

/// `checkpoint_turn` input.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[schemars(description = "`checkpoint_turn` input.")]
pub struct CheckpointTurnParams {
    /// The harness session identifier; must match the transcript (for a pi
    /// session file, the id in its first line).
    pub session_id: String,
    /// Path to the session's transcript (.jsonl): a Claude Code transcript or
    /// a pi session file. Validated and read as a bounded tail window.
    pub transcript_path: String,
    /// The model's final message for the turn (as provided by the harness).
    pub final_message: String,
    /// True when this turn end follows a forced continuation; limits this
    /// evaluation to screening so continuation can never loop. Accepts a
    /// boolean or its string form ("true"/"false") — the harness's hook
    /// `${stop_hook_active}` substitution stringifies booleans (S1 round 2).
    #[serde(deserialize_with = "lenient_bool")]
    #[schemars(schema_with = "lenient_bool_schema")]
    pub continuation: bool,
}

/// Deserialize a bool from a JSON boolean or its string form — the harness's
/// `${path}` hook substitution produces strings for non-string payload
/// fields (S1 round 2 finding).
fn lenient_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct LenientBool;
    impl serde::de::Visitor<'_> for LenientBool {
        type Value = bool;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a boolean or \"true\"/\"false\"")
        }

        fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<bool, E> {
            Ok(value)
        }

        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<bool, E> {
            match value {
                "true" => Ok(true),
                "false" => Ok(false),
                other => Err(E::custom(format!(
                    "expected \"true\" or \"false\", got {other:?}"
                ))),
            }
        }
    }
    deserializer.deserialize_any(LenientBool)
}

fn lenient_bool_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["boolean", "string"],
        "description": "True when this turn end follows a forced continuation. Accepts a boolean or its string form (\"true\"/\"false\")."
    })
}

/// One fired signal as reported on the wire (the cooldown key stays
/// internal).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct WireSignal {
    /// The detector that fired.
    pub kind: SignalKind,
    /// What it detected — specific, names the action/statements (SC-007).
    pub evidence: String,
}

impl From<&Signal> for WireSignal {
    fn from(signal: &Signal) -> Self {
        Self {
            kind: signal.kind,
            evidence: signal.evidence.clone(),
        }
    }
}

/// Claude Code hook-output mapping.
///
/// The harness interprets the mcp_tool hook's result as hook output JSON (S1).
/// A hold carries `permissionDecision`; a tool-risk note (070) carries
/// `additionalContext`; a held call with a note carries both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HookPermissionOutput {
    /// "PreToolUse" on the gate's paths; "Stop" for a turn-signal note (072).
    pub hook_event_name: String,
    /// "ask" on a hold (FR-011 escalate-only); absent on a note-only result (070).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_decision: Option<String>,
    /// The hold reason (same text as `message`); present with `permission_decision`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_decision_reason: Option<String>,
    /// 070: the tool-risk note Claude Code adds next to the tool result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
}

/// Longest `fail_reason` sent, in characters.
const FAIL_REASON_MAX_CHARS: usize = 300;

/// Shared checkpoint result (contracts/*.tool.json).
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct CheckpointResult {
    /// silence | flag | hold (per-boundary subsets — see constructors).
    pub verdict: Verdict,
    /// Assembled, model/user-facing message; null iff silence.
    pub message: Option<String>,
    /// The fired signals with their evidence.
    pub signals: Vec<WireSignal>,
    /// A flag was due but cooldown-suppressed (FR-010).
    pub suppressed: bool,
    /// Evaluation degraded (FR-008) — verdict is silence.
    pub fail_open: bool,
    /// Why the evaluation failed open: the error's text, cut to 300
    /// characters. Present only when `fail_open` is true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<String>,
    /// Wall-clock evaluation time.
    pub latency_ms: u64,
    /// Harness hook mapping (S1): "block" on flag verdicts — the harness
    /// feeds `reason` back to the model. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    /// Harness hook mapping: the flag message, in the field the hook
    /// contract reads. Absent unless `decision` is present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Harness hook mapping for holds (`permissionDecision: "ask"`) and
    /// tool-risk notes (`additionalContext`, 070). Absent otherwise.
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<HookPermissionOutput>,
}

impl CheckpointResult {
    /// The default outcome: nothing fired, nothing delivered.
    #[must_use]
    pub const fn silence(latency_ms: u64) -> Self {
        Self {
            verdict: Verdict::Silence,
            message: None,
            signals: Vec::new(),
            suppressed: false,
            fail_open: false,
            fail_reason: None,
            latency_ms,
            decision: None,
            reason: None,
            hook_specific_output: None,
        }
    }

    /// A cooldown-suppressed outcome: signals fired but were already
    /// delivered; verdict downgrades to silence (FR-010).
    #[must_use]
    pub fn suppressed(signals: &[Signal], latency_ms: u64) -> Self {
        Self {
            verdict: Verdict::Silence,
            message: None,
            signals: signals.iter().map(WireSignal::from).collect(),
            suppressed: true,
            fail_open: false,
            fail_reason: None,
            latency_ms,
            decision: None,
            reason: None,
            hook_specific_output: None,
        }
    }

    /// A degraded outcome (FR-008): the evaluation failed; the session
    /// proceeds as if no checkpoint existed. `reason` is the failure's text.
    #[must_use]
    pub fn fail_open(latency_ms: u64, reason: &str) -> Self {
        Self {
            verdict: Verdict::Silence,
            message: None,
            signals: Vec::new(),
            suppressed: false,
            fail_open: true,
            fail_reason: Some(reason.chars().take(FAIL_REASON_MAX_CHARS).collect()),
            latency_ms,
            decision: None,
            reason: None,
            hook_specific_output: None,
        }
    }

    /// A delivered flag (feedback boundaries only). Carries the harness
    /// hook mapping (`decision: "block"`) so the message reaches the model
    /// when invoked via a hook (S1).
    #[must_use]
    pub fn flag(message: String, signals: &[Signal], latency_ms: u64) -> Self {
        Self {
            verdict: Verdict::Flag,
            message: Some(message.clone()),
            signals: signals.iter().map(WireSignal::from).collect(),
            suppressed: false,
            fail_open: false,
            fail_reason: None,
            latency_ms,
            decision: Some("block".to_string()),
            reason: Some(message),
            hook_specific_output: None,
        }
    }

    /// A held action (gate boundary only). Carries the harness hook mapping
    /// (`permissionDecision: "ask"` — FR-011 escalate-only) so the hold
    /// pauses the action when invoked via a hook (S1).
    #[must_use]
    pub fn hold(message: String, signals: &[Signal], latency_ms: u64) -> Self {
        Self {
            verdict: Verdict::Hold,
            message: Some(message.clone()),
            signals: signals.iter().map(WireSignal::from).collect(),
            suppressed: false,
            fail_open: false,
            fail_reason: None,
            latency_ms,
            decision: None,
            reason: None,
            hook_specific_output: Some(HookPermissionOutput {
                hook_event_name: "PreToolUse".to_string(),
                permission_decision: Some("ask".to_string()),
                permission_decision_reason: Some(message),
                additional_context: None,
            }),
        }
    }

    /// 070: add the tool-risk note (`hookSpecificOutput.additionalContext`),
    /// keeping the verdict and any hold mapping (FR-003, FR-004).
    #[must_use]
    pub fn with_note(mut self, note: String) -> Self {
        let output = self
            .hook_specific_output
            .get_or_insert_with(|| HookPermissionOutput {
                hook_event_name: "PreToolUse".to_string(),
                permission_decision: None,
                permission_decision_reason: None,
                additional_context: None,
            });
        output.additional_context = Some(note);
        self
    }

    /// 072: add the turn-signal note as a Stop hook's
    /// `hookSpecificOutput.additionalContext`, keeping the verdict and any
    /// flag's `decision`/`reason` (plan D1; research R1, R2).
    #[must_use]
    pub fn with_stop_note(mut self, note: String) -> Self {
        self.hook_specific_output = Some(HookPermissionOutput {
            hook_event_name: "Stop".to_string(),
            permission_decision: None,
            permission_decision_reason: None,
            additional_context: Some(note),
        });
        self
    }
}

/// What a delivered turn signal tells the model (072 FR-004).
fn turn_signal_meaning(question_id: &str) -> &'static str {
    match question_id {
        "pushback_reversal" => {
            "this turn may have reversed an earlier position after pushback without new evidence"
        }
        "unverified_fact" => "this turn may state a fact it did not check",
        _ => "this turn matched a turn signal",
    }
}

/// The server-assembled turn-signal note (072 FR-004, plan D1): one line per
/// delivered signal, naming the signal and, when one is configured, the
/// corrective to call.
#[must_use]
pub fn turn_signal_note(delivered: &[(&str, Option<&str>)]) -> String {
    delivered
        .iter()
        .map(|(question_id, corrective)| {
            let meaning = turn_signal_meaning(question_id);
            corrective.map_or_else(
                || format!("Turn signal `{question_id}`: {meaning}."),
                |c| format!("Turn signal `{question_id}`: {meaning}; call `{c}` before finishing."),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::checkpoint::Signal;

    // 072 T005 (plan D1, research R1, R2): a turn-signal note rides in a Stop
    // hookSpecificOutput; on silence it adds no decision, and beside a flag
    // the result carries both decision/reason and the note.
    #[test]
    fn a_stop_note_rides_in_a_stop_hook_output_beside_any_flag() {
        let quiet =
            serde_json::to_value(CheckpointResult::silence(1).with_stop_note("note".into()))
                .unwrap();
        assert_eq!(quiet["verdict"], "silence");
        assert!(quiet.get("decision").is_none() && quiet.get("reason").is_none());
        assert_eq!(quiet["hookSpecificOutput"]["hookEventName"], "Stop");
        assert_eq!(quiet["hookSpecificOutput"]["additionalContext"], "note");
        assert!(quiet["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none());

        let signals = vec![Signal::new(SignalKind::SelfContradiction, "e".into(), "id")];
        let flagged = serde_json::to_value(
            CheckpointResult::flag("msg".into(), &signals, 1).with_stop_note("note".into()),
        )
        .unwrap();
        assert_eq!(flagged["verdict"], "flag");
        assert_eq!(flagged["decision"], "block");
        assert_eq!(flagged["reason"], "msg");
        assert_eq!(flagged["hookSpecificOutput"]["hookEventName"], "Stop");
        assert_eq!(flagged["hookSpecificOutput"]["additionalContext"], "note");
    }

    // 072 T005 (FR-004): one line per delivered signal, naming the signal and
    // its corrective; no corrective is named when none is configured.
    #[test]
    fn the_turn_signal_note_has_one_line_per_signal_naming_its_corrective() {
        let note = turn_signal_note(&[
            ("pushback_reversal", Some("verify")),
            ("unverified_fact", None),
        ]);
        let lines: Vec<&str> = note.lines().collect();
        assert_eq!(lines.len(), 2, "{note}");
        assert!(lines[0].contains("`pushback_reversal`"), "{note}");
        assert!(lines[0].contains("call `verify`"), "{note}");
        assert!(lines[1].contains("`unverified_fact`"), "{note}");
        assert!(!lines[1].contains("call"), "{note}");
    }

    #[test]
    fn silence_carries_no_message_and_no_signals() {
        let result = CheckpointResult::silence(3);
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(result.message.is_none());
        assert!(result.signals.is_empty());
        assert!(!result.suppressed && !result.fail_open);
        assert!(result.fail_reason.is_none());
    }

    #[test]
    fn fail_open_is_silence_with_the_marker() {
        let result = CheckpointResult::fail_open(7, "why");
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(result.fail_open);
        assert!(result.message.is_none());
        assert_eq!(result.fail_reason.as_deref(), Some("why"));
    }

    #[test]
    fn a_long_fail_reason_is_cut_on_a_char_boundary() {
        let long = "é".repeat(FAIL_REASON_MAX_CHARS + 1);
        let result = CheckpointResult::fail_open(1, &long);
        assert_eq!(result.fail_reason, Some("é".repeat(FAIL_REASON_MAX_CHARS)));
    }

    // S1: the harness interprets the mcp_tool hook result as hook-output
    // JSON — flags must carry decision/reason, holds permissionDecision,
    // and silence must carry neither (a decision-less JSON is a no-op).
    #[test]
    fn hook_mapping_fields_follow_the_verdict() {
        let signals = vec![Signal::new(
            SignalKind::Repetition,
            "evidence".into(),
            "identity",
        )];
        let flag = serde_json::to_value(CheckpointResult::flag("msg".into(), &signals, 1)).unwrap();
        assert_eq!(flag["decision"], "block");
        assert_eq!(flag["reason"], "msg");
        assert!(flag.get("hookSpecificOutput").is_none());

        let hold = serde_json::to_value(CheckpointResult::hold("why".into(), &signals, 1)).unwrap();
        assert!(hold.get("decision").is_none());
        assert_eq!(hold["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(hold["hookSpecificOutput"]["permissionDecision"], "ask");
        assert_eq!(
            hold["hookSpecificOutput"]["permissionDecisionReason"],
            "why"
        );

        for quiet in [
            CheckpointResult::silence(1),
            CheckpointResult::fail_open(1, "why"),
            CheckpointResult::suppressed(&signals, 1),
        ] {
            let value = serde_json::to_value(quiet).unwrap();
            assert!(value.get("decision").is_none(), "{value}");
            assert!(value.get("reason").is_none(), "{value}");
            assert!(value.get("hookSpecificOutput").is_none(), "{value}");
        }
    }

    // 070 T001 (FR-003, FR-004, FR-011): a note rides in
    // hookSpecificOutput.additionalContext; on silence it carries no permission
    // decision, on a hold it keeps the ask, and a fail-open result keeps the note.
    #[test]
    fn a_note_adds_additional_context_and_keeps_the_verdict() {
        let signals = vec![Signal::new(SignalKind::MemoryConflict, "e".into(), "id")];
        let quiet =
            serde_json::to_value(CheckpointResult::silence(1).with_note("note".into())).unwrap();
        assert_eq!(quiet["verdict"], "silence");
        assert!(quiet.get("decision").is_none() && quiet.get("reason").is_none());
        assert_eq!(quiet["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(quiet["hookSpecificOutput"]["additionalContext"], "note");
        assert!(quiet["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none());
        assert!(quiet["hookSpecificOutput"]
            .get("permissionDecisionReason")
            .is_none());

        let held = serde_json::to_value(
            CheckpointResult::hold("why".into(), &signals, 1).with_note("note".into()),
        )
        .unwrap();
        assert_eq!(held["verdict"], "hold");
        assert_eq!(held["hookSpecificOutput"]["permissionDecision"], "ask");
        assert_eq!(
            held["hookSpecificOutput"]["permissionDecisionReason"],
            "why"
        );
        assert_eq!(held["hookSpecificOutput"]["additionalContext"], "note");

        let failed =
            serde_json::to_value(CheckpointResult::fail_open(1, "why").with_note("note".into()))
                .unwrap();
        assert_eq!(failed["fail_open"], true);
        assert_eq!(failed["hookSpecificOutput"]["additionalContext"], "note");
    }

    // 070 review finding 3: the action contract declares every
    // hookSpecificOutput shape the gate returns (note only, hold, hold plus
    // note): each key is declared and each declared-required key is present.
    #[test]
    fn the_action_contract_declares_every_hook_output_shape() {
        fn find<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
            match v {
                serde_json::Value::Object(map) => map
                    .get(key)
                    .or_else(|| map.values().find_map(|child| find(child, key))),
                serde_json::Value::Array(items) => items.iter().find_map(|child| find(child, key)),
                _ => None,
            }
        }
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/specs/006-checkpoint-layer/contracts/checkpoint_action.tool.json"
        );
        let contract: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let hook = find(&contract, "hookSpecificOutput").expect("hookSpecificOutput declared");
        let declared: Vec<&str> = hook["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let required: Vec<&str> = hook["required"]
            .as_array()
            .map(|a| a.iter().filter_map(serde_json::Value::as_str).collect())
            .unwrap_or_default();
        let signals = vec![Signal::new(SignalKind::MemoryConflict, "e".into(), "id")];
        for result in [
            CheckpointResult::silence(1).with_note("note".into()),
            CheckpointResult::hold("why".into(), &signals, 1),
            CheckpointResult::hold("why".into(), &signals, 1).with_note("note".into()),
        ] {
            let value = serde_json::to_value(result).unwrap();
            let output = value["hookSpecificOutput"].as_object().unwrap();
            for key in output.keys() {
                assert!(declared.contains(&key.as_str()), "undeclared `{key}`");
            }
            for key in &required {
                assert!(output.contains_key(*key), "required `{key}` missing");
            }
        }
    }

    // S1 round 2: ${stop_hook_active} substitution stringifies booleans.
    #[test]
    fn continuation_accepts_boolean_and_string_forms() {
        let from =
            |v: serde_json::Value| -> Result<CheckpointTurnParams, _> { serde_json::from_value(v) };
        let base = |cont: serde_json::Value| {
            serde_json::json!({
                "session_id": "s", "transcript_path": "t.jsonl",
                "final_message": "m", "continuation": cont
            })
        };
        assert!(from(base(serde_json::json!(true))).unwrap().continuation);
        assert!(!from(base(serde_json::json!(false))).unwrap().continuation);
        assert!(from(base(serde_json::json!("true"))).unwrap().continuation);
        assert!(!from(base(serde_json::json!("false"))).unwrap().continuation);
        assert!(from(base(serde_json::json!("maybe"))).is_err());
    }

    #[test]
    fn flag_and_hold_carry_message_and_signals() {
        let signals = vec![Signal::new(
            SignalKind::Repetition,
            "`cargo test` invoked 4 times".into(),
            "bash cargo test",
        )];
        let flag = CheckpointResult::flag("msg".into(), &signals, 1);
        assert_eq!(flag.verdict, Verdict::Flag);
        assert_eq!(flag.signals.len(), 1);
        assert_eq!(flag.signals[0].kind, SignalKind::Repetition);

        let hold = CheckpointResult::hold("why".into(), &signals, 1);
        assert_eq!(hold.verdict, Verdict::Hold);
        assert_eq!(hold.message.as_deref(), Some("why"));
    }

    // 066 T026: checkpoint_turn's signal enum is exactly the kinds the turn
    // evaluates, less the capture judgment, which never fires as a signal.
    #[test]
    fn the_turn_contract_lists_exactly_the_kinds_a_turn_can_fire() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/specs/006-checkpoint-layer/contracts/checkpoint_turn.tool.json"
        ))
        .unwrap();
        let contract: serde_json::Value = serde_json::from_str(&text).unwrap();
        let listed: Vec<&str> = contract["result"]["properties"]["signals"]["items"]["properties"]
            ["kind"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let fired: Vec<&str> = crate::checkpoint::run::TURN_KINDS_WITH_MEMORY
            .iter()
            .filter(|k| **k != crate::checkpoint::SignalKind::CaptureProposal)
            .map(|k| k.as_str())
            .collect();
        assert_eq!(listed, fired);
    }

    /// 067 T008 (FR-001, §11 test 1): the shipped `PreToolUse` matcher is the
    /// pattern the T001 spike verified: every tool except Parallax's own.
    #[test]
    fn the_pre_tool_use_matcher_is_the_spike_verified_pattern() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/integrations/claude-code/hooks.json"
        );
        let hooks: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let entries = hooks["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["matcher"], "^(?!mcp__parallax__).*");
        assert_eq!(entries[0]["hooks"][0]["tool"], "checkpoint_action");
        // The project's own settings no longer carry the Parallax hooks:
        // since 2026-11-27 they live in the owner's user-wide settings, so
        // they run in every project (outside the repo, not checked here).
    }

    /// 067 T014 (FR-005, §11 test 6): the Jev deadline plus the gate budget
    /// stays within a quarter of the `checkpoint_action` hook timeout.
    #[test]
    fn the_tool_risk_deadline_and_gate_budget_fit_a_quarter_of_the_hook_timeout() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/integrations/claude-code/hooks.json"
        );
        let hooks: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let timeout_s = hooks["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"]
            .as_u64()
            .unwrap();
        let quarter_ms = timeout_s * 1000 / 4;
        assert!(
            crate::client::typesafe::JEV_TOOL_DEADLINE_MS + crate::checkpoint::GATE_BUDGET_MS
                <= quarter_ms,
            "Jev deadline + gate budget exceeds {quarter_ms} ms"
        );
    }

    /// Contract sync (the 005 pattern): wire shapes match the three contract
    /// JSONs — params property names + required lists, and the result's
    /// field set.
    #[test]
    fn wire_types_match_the_contract_jsons() {
        let contracts_dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/specs/006-checkpoint-layer/contracts"
        );
        let load = |name: &str| -> serde_json::Value {
            let text = std::fs::read_to_string(format!("{contracts_dir}/{name}")).unwrap();
            serde_json::from_str(&text).unwrap()
        };
        let property_names = |schema: &serde_json::Value| -> Vec<String> {
            let mut names: Vec<String> = schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            names.sort();
            names
        };
        let schema_of = |schema: schemars::Schema| -> serde_json::Value {
            serde_json::to_value(schema).unwrap()
        };

        for (file, params_schema) in [
            (
                "checkpoint_action.tool.json",
                schema_of(schemars::schema_for!(CheckpointActionParams)),
            ),
            (
                "checkpoint_batch.tool.json",
                schema_of(schemars::schema_for!(CheckpointBatchParams)),
            ),
            (
                "checkpoint_turn.tool.json",
                schema_of(schemars::schema_for!(CheckpointTurnParams)),
            ),
        ] {
            let contract = load(file);
            assert_eq!(
                property_names(&contract["params"]),
                property_names(&params_schema),
                "{file}: params properties diverge from the contract"
            );
            let mut required: Vec<String> = contract["params"]["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            required.sort();
            let mut declared: Vec<String> = params_schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            declared.sort();
            assert_eq!(required, declared, "{file}: required diverges");

            // Result field set is shared across all three contracts.
            let result_schema = schema_of(schemars::schema_for!(CheckpointResult));
            assert_eq!(
                property_names(&contract["result"]),
                property_names(&result_schema),
                "{file}: result properties diverge from the contract"
            );
        }
    }
}

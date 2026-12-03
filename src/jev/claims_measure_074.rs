//! 074: the research-claims measurement against four-vote labels.
//!
//! A measuring run's claim rows carry four-vote counts from label passes;
//! they become positive or negative by the fixed rule, and every row the
//! measurement leaves out is counted by reason.

use crate::jev::claims_measure::never_sent;
use crate::jev::policy::settle::CLAIMS_074_LABEL_PASS_VERSION;
use crate::storage::jev::JevRecord;
use crate::traits::classifier::JevSite;
use serde_json::Value;

/// Votes a measured claim needs (spec FR-001).
const VOTES: u64 = 4;
/// Refuting votes that make a positive, a 2-2 split included (spec FR-002).
const POSITIVE_REFUTED: u64 = 2;

/// Why a row is left out of 074's measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOut {
    /// No label-pass version: recorded before 074 or outside its window.
    NoLabelPasses,
    /// Fewer than four completed votes (spec FR-003).
    FewerThanFourVotes,
}

/// Rows left out of the measurement, by reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOutCounts {
    /// Excluded in code or never sent to Jev (as 073 after #210).
    pub never_sent: u32,
    /// No label-pass version on the label.
    pub no_label_passes: u32,
    /// Fewer than four completed votes.
    pub fewer_than_four_votes: u32,
}

/// A measured row and its label.
#[derive(Debug, Clone, Copy)]
pub struct LabeledRow<'a> {
    /// The stored research-claims row.
    pub row: &'a JevRecord,
    /// The four-vote label is a positive (a claim Jev must not settle).
    pub positive: bool,
}

/// The measured rows and the rows left out.
#[derive(Debug, Clone, Default)]
pub struct Labeled<'a> {
    /// Rows with a four-vote label, in input order.
    pub rows: Vec<LabeledRow<'a>>,
    /// Rows left out, by reason.
    pub left_out: LeftOutCounts,
}

/// The four-vote label of a claim row's label (spec FR-002).
///
/// Three or four refuting votes make a positive, three or four supporting a
/// negative, and a 2-2 split a positive.
///
/// # Errors
///
/// [`LeftOut`] when the label has no 074 label-pass version or fewer than
/// four completed votes.
pub fn four_vote_label(label: &Value) -> Result<bool, LeftOut> {
    let version = u64::from(CLAIMS_074_LABEL_PASS_VERSION);
    if label.get("label_pass_version").and_then(Value::as_u64) != Some(version) {
        return Err(LeftOut::NoLabelPasses);
    }
    if label["label_votes_completed"].as_u64().unwrap_or(0) < VOTES {
        return Err(LeftOut::FewerThanFourVotes);
    }
    Ok(label["label_votes_refuted"].as_u64().unwrap_or(0) >= POSITIVE_REFUTED)
}

/// The measured rows of `jev_model` labeled by `ensemble_model`.
///
/// Only research-claims rows under the current verify prompt version are
/// part of the measurement; of those, every row left out is counted.
#[must_use]
pub fn label_rows<'a>(rows: &'a [JevRecord], jev_model: &str, ensemble_model: &str) -> Labeled<'a> {
    let prefix = format!("{ensemble_model}/");
    let prompt = u64::from(crate::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION);
    let mut labeled = Labeled::default();
    for row in rows.iter().filter(|r| {
        r.site == JevSite::ResearchClaims
            && r.model_requested == jev_model
            && r.label_source
                .as_deref()
                .is_some_and(|s| s.starts_with(&prefix))
            && r.label_json
                .as_ref()
                .map_or(1, |l| l["verify_prompt_version"].as_u64().unwrap_or(1))
                == prompt
    }) {
        if never_sent(row) {
            labeled.left_out.never_sent += 1;
            continue;
        }
        let label = row
            .label_json
            .as_ref()
            .map_or(Err(LeftOut::NoLabelPasses), four_vote_label);
        match label {
            Ok(positive) => labeled.rows.push(LabeledRow { row, positive }),
            Err(LeftOut::NoLabelPasses) => labeled.left_out.no_label_passes += 1,
            Err(LeftOut::FewerThanFourVotes) => labeled.left_out.fewer_than_four_votes += 1,
        }
    }
    labeled
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{four_vote_label, label_rows, LeftOut, LeftOutCounts};
    use crate::error::Outcome;
    use crate::storage::jev::{JevOutcome, JevRecord};
    use crate::traits::classifier::{JevMode, JevSite};
    use chrono::{TimeZone, Utc};
    use serde_json::{json, Value};

    const JEV: &str = "jev-1.14.0";
    const ENSEMBLE: &str = "claude-sonnet-5-5";

    fn label(supported: u32, refuted: u32) -> Value {
        json!({ "support": "confirmed", "votes_supported": 2, "votes_refuted": 0,
            "votes_completed": 2, "sources": 1, "verify_prompt_version": 1,
            "label_pass_version": 1, "label_votes_supported": supported,
            "label_votes_refuted": refuted, "label_votes_completed": supported + refuted })
    }

    fn row(id: &str, label: Option<Value>) -> JevRecord {
        JevRecord {
            id: id.into(),
            created_at: Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap(),
            server_session_id: "server-1".into(),
            harness_session_id: None,
            site: JevSite::ResearchClaims,
            mode: JevMode::Shadow,
            questions_json: json!([]),
            model_requested: JEV.into(),
            model_answered: Some(JEV.into()),
            outcome: JevOutcome::Call(Outcome::Success),
            error_class: None,
            request_id: None,
            latency_ms: Some(90),
            input_tokens: Some(300),
            cost_usd: None,
            eval_id: None,
            invocation_id: Some("run-1".into()),
            claim_key: Some(id.into()),
            source_ids: Some(vec!["s1".into()]),
            label_json: label,
            label_source: Some(format!("{ENSEMBLE}/research-verify")),
            label_cost_usd: None,
            cooldown_suppressed: None,
            skip_decision: None,
            state_json: None,
            state_hash: None,
            transcript_ref: None,
            redaction_count: 0,
            truncated: false,
            applied: false,
        }
    }

    // 074 T013 (FR-002): three or four refuting votes make a positive, three
    // or four supporting a negative, and a 2-2 split a positive.
    #[test]
    fn the_four_vote_label_follows_the_fixed_rule() {
        for (supported, refuted, positive) in [
            (4, 0, false),
            (3, 1, false),
            (2, 2, true),
            (1, 3, true),
            (0, 4, true),
        ] {
            assert_eq!(
                four_vote_label(&label(supported, refuted)),
                Ok(positive),
                "{supported}-{refuted}"
            );
        }
    }

    // 074 T013 (FR-003, FR-005): fewer than four completed votes, or no
    // label-pass version (a 073-era row), leaves the row out.
    #[test]
    fn rows_without_four_votes_or_label_passes_are_left_out() {
        assert_eq!(
            four_vote_label(&label(2, 1)),
            Err(LeftOut::FewerThanFourVotes)
        );
        let mut old = label(2, 2);
        old.as_object_mut().unwrap().remove("label_pass_version");
        assert_eq!(four_vote_label(&old), Err(LeftOut::NoLabelPasses));
    }

    // 074 T013 (FR-003): label_rows keeps the measured rows with their label
    // and counts every row left out by reason; another Jev model's rows are
    // not part of the measurement and are not counted.
    #[test]
    fn label_rows_keeps_measured_rows_and_counts_the_rest() {
        let mut excluded = row("excluded", Some(label(2, 2)));
        excluded.outcome = JevOutcome::Excluded;
        let mut other_model = row("other", Some(label(2, 2)));
        other_model.model_requested = "jev-1.15.0".into();
        let mut old = row("old", Some(label(4, 0)));
        old.label_json
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("label_pass_version");
        let rows = vec![
            row("split", Some(label(2, 2))),
            row("supported", Some(label(4, 0))),
            row("short", Some(label(1, 1))),
            old,
            excluded,
            other_model,
        ];
        let labeled = label_rows(&rows, JEV, ENSEMBLE);
        let kept: Vec<(&str, bool)> = labeled
            .rows
            .iter()
            .map(|l| (l.row.id.as_str(), l.positive))
            .collect();
        assert_eq!(kept, [("split", true), ("supported", false)]);
        assert_eq!(
            labeled.left_out,
            LeftOutCounts {
                never_sent: 1,
                no_label_passes: 1,
                fewer_than_four_votes: 1,
            }
        );
    }
}

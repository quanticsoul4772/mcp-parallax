//! The research claim shadow (064).

use super::{questions_json, record_result};
use crate::client::typesafe::JEV_CLAIM_DEADLINE_MS;
use crate::error::Outcome;
use crate::jev::exclusion::claim_exclusion;
use crate::jev::questions::{
    research_claim_questions, research_claim_v2_questions, RESEARCH_CLAIM_V2_VERSION,
};
use crate::jev::redact::{RedactError, Redactor};
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::traits::classifier::{Classifier, JevMode, JevRequest, JevSite};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Jev for research claim verification.
pub struct ClaimJev {
    /// The classifier (the TypeSafe client in production).
    pub classifier: Arc<dyn Classifier>,
    /// The mandatory redactor.
    pub redactor: Redactor,
    /// The pinned model.
    pub model: String,
    /// This process's session id.
    pub server_session_id: String,
    /// The request deadline, further capped by the run's time left.
    pub deadline: Duration,
}

impl ClaimJev {
    /// The production setup: secrets from the environment, the named deadline.
    #[must_use]
    pub fn new(classifier: Arc<dyn Classifier>, model: String, server_session_id: String) -> Self {
        Self {
            classifier,
            redactor: Redactor::from_env(),
            model,
            server_session_id,
            deadline: Duration::from_millis(JEV_CLAIM_DEADLINE_MS),
        }
    }
}

/// One source behind a claim, as Jev sees it.
pub struct ClaimSource {
    /// The source id (`s1`, ...).
    pub id: String,
    /// The excerpt the verify passes see.
    pub excerpt: String,
    /// Flagged by research's injection screen (063).
    pub flagged: bool,
}

/// A claim ready for Jev, or already finished (excluded, or redaction failed).
pub enum PreparedClaim {
    /// No request will be made; the row is complete.
    Done(Box<JevRecord>),
    /// Ask with this request; the row is filled in from the answer.
    Ask(Box<JevRecord>, Box<JevRequest>),
}

/// Build a claim's row and, unless the claim is excluded, its request.
///
/// With `with_v2` (074 D3: the run measures) the request also asks the
/// version 2 relation question for every source.
#[must_use]
pub fn prepare_claim(
    jev: &ClaimJev,
    claim_text: &str,
    claim_key: &str,
    sources: &[ClaimSource],
    now: DateTime<Utc>,
    with_v2: bool,
) -> PreparedClaim {
    let mut questions = research_claim_questions(sources.len());
    if with_v2 {
        questions.extend(research_claim_v2_questions(sources.len()));
    }
    let mut row = JevRecord {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: now,
        server_session_id: jev.server_session_id.clone(),
        harness_session_id: None,
        site: JevSite::ResearchClaims,
        mode: JevMode::Shadow,
        questions_json: questions_json(&questions, &[]),
        model_requested: jev.model.clone(),
        model_answered: None,
        outcome: JevOutcome::Call(Outcome::Success),
        error_class: None,
        request_id: None,
        latency_ms: None,
        input_tokens: None,
        cost_usd: None,
        eval_id: None,
        invocation_id: None,
        claim_key: Some(claim_key.to_string()),
        source_ids: Some(sources.iter().map(|s| s.id.clone()).collect()),
        label_json: None,
        label_source: None,
        label_cost_usd: None,
        cooldown_suppressed: None,
        skip_decision: None,
        state_json: None,
        state_hash: None,
        transcript_ref: None,
        redaction_count: 0,
        truncated: false,
        applied: false,
    };
    if let Some(reason) = claim_exclusion(claim_text, sources.iter().any(|s| s.flagged)) {
        row.outcome = JevOutcome::Excluded;
        row.error_class = Some(reason.as_str().into());
        return PreparedClaim::Done(Box::new(row));
    }
    let numbered: serde_json::Map<String, Value> = sources
        .iter()
        .enumerate()
        .map(|(i, s)| ((i + 1).to_string(), json!({ "excerpts": [s.excerpt] })))
        .collect();
    let state = json!({ "claim": claim_text, "sources": numbered });
    match jev.redactor.redact_json(&state) {
        Err(error) => {
            row.outcome = JevOutcome::Call(Outcome::InvalidInput);
            row.error_class = Some(match error {
                RedactError::TooLarge { .. } => "redaction:too_large".into(),
                RedactError::Pattern(_) => "redaction:pattern".into(),
            });
            PreparedClaim::Done(Box::new(row))
        }
        Ok(redacted) => {
            row.redaction_count = u32::try_from(redacted.redactions()).unwrap_or(u32::MAX);
            row.state_json = redacted.as_json().cloned();
            let request = JevRequest {
                model: jev.model.clone(),
                state: redacted,
                questions,
                timeout: jev.deadline,
                retry: false,
            };
            PreparedClaim::Ask(Box::new(row), Box::new(request))
        }
    }
}

/// Ask Jev about a prepared claim, within the deadline and the run's time
/// left; with no time left nothing is sent and the row records `timeout`.
pub async fn ask_claim(
    jev: &ClaimJev,
    mut row: JevRecord,
    mut request: JevRequest,
    time_left: Duration,
) -> JevRecord {
    let timeout = jev.deadline.min(time_left);
    if timeout.is_zero() {
        row.outcome = JevOutcome::Call(Outcome::Timeout);
        row.error_class = Some("no_time_left".into());
        return row;
    }
    request.timeout = timeout;
    // 074 review finding 10: version 2's questions go in their own request
    // over the same state, so version 1's request is exactly 073's.
    let (v2, v1): (Vec<_>, Vec<_>) = std::mem::take(&mut request.questions)
        .into_iter()
        .partition(|q| q.version == RESEARCH_CLAIM_V2_VERSION);
    request.questions = v1;
    let started = Instant::now();
    if v2.is_empty() {
        let result = tokio::time::timeout(timeout, jev.classifier.classify(&request)).await;
        row.latency_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
        record_result(&mut row, result, &request, &jev.model);
        return row;
    }
    let v2_request = JevRequest {
        questions: v2,
        ..request.clone()
    };
    let (result, v2_result) = tokio::join!(
        tokio::time::timeout(timeout, jev.classifier.classify(&request)),
        tokio::time::timeout(timeout, jev.classifier.classify(&v2_request)),
    );
    row.latency_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
    let mut v2_row = row.clone();
    record_result(&mut row, result, &request, &jev.model);
    record_result(&mut v2_row, v2_result, &v2_request, &jev.model);
    merge_v2(&mut row, &v2_row, &v2_request);
    row
}

/// Add version 2's answers, tokens and cost to version 1's row; when the
/// version 2 call failed, its questions stay on the row unanswered.
fn merge_v2(row: &mut JevRecord, v2_row: &JevRecord, v2_request: &JevRequest) {
    let answered = v2_row.outcome == JevOutcome::Call(Outcome::Success);
    let entries = if answered {
        v2_row.questions_json.clone()
    } else {
        questions_json(&v2_request.questions, &[])
    };
    if let (Some(v1), Some(v2)) = (row.questions_json.as_array_mut(), entries.as_array()) {
        v1.extend(v2.iter().cloned());
    }
    if answered {
        row.input_tokens = row
            .input_tokens
            .zip(v2_row.input_tokens)
            .map(|(a, b)| a + b);
        row.cost_usd = row.cost_usd.zip(v2_row.cost_usd).map(|(a, b)| a + b);
    }
}

/// [`prepare_claim`] then [`ask_claim`].
pub async fn shadow_claim(
    jev: &ClaimJev,
    claim_text: &str,
    claim_key: &str,
    sources: &[ClaimSource],
    time_left: Duration,
    now: DateTime<Utc>,
) -> JevRecord {
    match prepare_claim(jev, claim_text, claim_key, sources, now, false) {
        PreparedClaim::Done(row) => *row,
        PreparedClaim::Ask(row, request) => ask_claim(jev, *row, *request, time_left).await,
    }
}

/// The error class of a Jev call abandoned because verify finished first.
pub const ABANDONED_ERROR: &str = "verify_finished; cost unknown";

/// The row of a Jev call abandoned because verify finished first.
#[must_use]
pub fn abandoned(mut row: JevRecord) -> JevRecord {
    row.outcome = JevOutcome::Call(Outcome::Timeout);
    row.error_class = Some(ABANDONED_ERROR.into());
    row
}

/// `(supported, refuted)` votes from an ensemble's majority side, agreement
/// and completed passes.
#[must_use]
pub fn vote_counts(majority_supported: bool, agreement: f64, passes: u32) -> (u32, u32) {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )] // agreement is in 0..=1 and passes is a small count
    let majority = ((agreement * f64::from(passes)).round() as u32).min(passes);
    if majority_supported {
        (majority, passes - majority)
    } else {
        (passes - majority, majority)
    }
}

/// 074 T007 (data-model §1): add the four-vote fields to a claim label: its
/// live votes plus the label passes' `(supported, refuted)` votes, `None`
/// when the label passes produced no votes.
pub fn add_label_votes(label: &mut Value, extra: Option<(u32, u32)>) {
    let live = |field: &str| label.get(field).and_then(Value::as_u64).unwrap_or(0);
    let (extra_supported, extra_refuted) = extra.unwrap_or((0, 0));
    let supported = live("votes_supported") + u64::from(extra_supported);
    let refuted = live("votes_refuted") + u64::from(extra_refuted);
    let completed = live("votes_completed") + u64::from(extra_supported + extra_refuted);
    if let Some(fields) = label.as_object_mut() {
        fields.insert(
            "label_pass_version".into(),
            Value::from(crate::jev::policy::settle::CLAIMS_074_LABEL_PASS_VERSION),
        );
        fields.insert("label_votes_supported".into(), Value::from(supported));
        fields.insert("label_votes_refuted".into(), Value::from(refuted));
        fields.insert("label_votes_completed".into(), Value::from(completed));
    }
}

/// The ensemble's label for a claim, enumerated fields only.
#[must_use]
pub fn claim_label(
    support: &Value,
    majority_supported: bool,
    agreement: f64,
    passes: u32,
    sources: usize,
) -> Value {
    let (supported, refuted) = vote_counts(majority_supported, agreement, passes);
    json!({
        "support": support,
        "votes_supported": supported,
        "votes_refuted": refuted,
        "votes_completed": passes,
        "sources": sources,
    })
}

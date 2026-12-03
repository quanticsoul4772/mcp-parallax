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
///
/// While measuring, version 2 is asked after version 1 answered (074 review
/// finding 2).
pub async fn ask_claim(
    jev: &ClaimJev,
    row: JevRecord,
    mut request: JevRequest,
    time_left: Duration,
) -> JevRecord {
    let v2 = split_v2(&mut request);
    let started = Instant::now();
    let row = ask_v1(jev, row, request, time_left).await;
    match v2 {
        Some(v2) if answered(&row) => {
            ask_v2(jev, row, &v2, time_left.saturating_sub(started.elapsed())).await
        }
        _ => row,
    }
}

/// Ask Jev about a prepared claim beside its live `verify`, never waiting on
/// Jev once verify is done (064).
///
/// While measuring (074 review finding 2), version 2 goes out only after
/// version 1 answered, so a claim holds one Jev slot at a time; a version 2
/// answer still missing when verify finishes leaves version 1's row as 073
/// records it, with version 2's questions unanswered.
pub async fn ask_beside<F: std::future::Future>(
    jev: &ClaimJev,
    row: JevRecord,
    mut request: JevRequest,
    time_left: Duration,
    verify: F,
) -> (F::Output, JevRecord) {
    use futures::FutureExt as _;
    let fallback = row.clone();
    let v2 = split_v2(&mut request);
    let started = Instant::now();
    tokio::pin!(verify);
    let v1 = ask_v1(jev, row, request, time_left);
    tokio::pin!(v1);
    let row = tokio::select! {
        biased;
        verified = &mut verify => {
            let row = v1.as_mut().now_or_never().unwrap_or_else(|| abandoned(fallback));
            return (verified, with_v2_unanswered(row, v2.as_ref()));
        }
        row = &mut v1 => row,
    };
    let Some(v2) = v2.filter(|_| answered(&row)) else {
        return (verify.await, row);
    };
    let ask = ask_v2(
        jev,
        row.clone(),
        &v2,
        time_left.saturating_sub(started.elapsed()),
    );
    tokio::pin!(ask);
    tokio::select! {
        biased;
        verified = &mut verify => {
            let row = ask.as_mut().now_or_never().unwrap_or_else(|| {
                // 074 re-review finding 2: version 2 was cut off and may
                // have been billed, so the row's cost is unknown.
                let mut row = with_v2_unanswered(row, Some(&v2));
                row.cost_usd = None;
                row.error_class = Some(V2_CUT_OFF.into());
                row
            });
            (verified, row)
        }
        row = &mut ask => (verify.await, row),
    }
}

/// Whether the row's call answered.
fn answered(row: &JevRecord) -> bool {
    row.outcome == JevOutcome::Call(Outcome::Success)
}

/// Take version 2's questions out of `request`, so version 1's request is
/// exactly 073's (074 review finding 10); `None` when it asks none.
fn split_v2(request: &mut JevRequest) -> Option<JevRequest> {
    let (v2, v1): (Vec<_>, Vec<_>) = std::mem::take(&mut request.questions)
        .into_iter()
        .partition(|q| q.version == RESEARCH_CLAIM_V2_VERSION);
    request.questions = v1;
    (!v2.is_empty()).then(|| JevRequest {
        questions: v2,
        ..request.clone()
    })
}

/// Ask version 1 (073's request).
async fn ask_v1(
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
    let started = Instant::now();
    let result = tokio::time::timeout(timeout, jev.classifier.classify(&request)).await;
    row.latency_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
    record_result(&mut row, result, &request, &jev.model);
    row
}

/// Ask version 2 for a claim whose version 1 answered, folding its answers,
/// tokens and cost into the row.
async fn ask_v2(
    jev: &ClaimJev,
    mut row: JevRecord,
    v2: &JevRequest,
    time_left: Duration,
) -> JevRecord {
    let timeout = jev.deadline.min(time_left);
    if timeout.is_zero() {
        return with_v2_unanswered(row, Some(v2));
    }
    let mut request = v2.clone();
    request.timeout = timeout;
    let result = tokio::time::timeout(timeout, jev.classifier.classify(&request)).await;
    // 074 re-review finding 1: version 2's copy starts with no tokens, so
    // only what version 2 itself reported is added to the row; clearing its
    // cost too only keeps the copy's billing fields consistent.
    let mut v2_row = row.clone();
    v2_row.input_tokens = None;
    v2_row.cost_usd = None;
    record_result(&mut v2_row, result, &request, &jev.model);
    merge_v2(&mut row, &v2_row, &request);
    row
}

/// Version 2's questions, unanswered, on a row whose version 1 answered; a
/// row whose version 1 did not answer still lists them from
/// [`prepare_claim`].
fn with_v2_unanswered(mut row: JevRecord, v2: Option<&JevRequest>) -> JevRecord {
    if let Some(v2) = v2.filter(|_| answered(&row)) {
        let entries = questions_json(&v2.questions, &[]);
        if let (Some(v1), Some(v2)) = (row.questions_json.as_array_mut(), entries.as_array()) {
            v1.extend(v2.iter().cloned());
        }
    }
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
    // 074 review finding 4: a billed version 2 call counts whether or not
    // its answer was valid.
    if v2_row.input_tokens.is_some() {
        row.input_tokens = row
            .input_tokens
            .zip(v2_row.input_tokens)
            .map(|(a, b)| a + b);
        row.cost_usd = row.cost_usd.zip(v2_row.cost_usd).map(|(a, b)| a + b);
    }
    // 074 re-review finding 2: a version 2 call cut off by its deadline may
    // have been billed; its error says so, and the row's cost is unknown.
    if v2_row
        .error_class
        .as_deref()
        .is_some_and(|class| class.contains("cost unknown"))
    {
        row.cost_usd = None;
        row.error_class = Some(V2_CUT_OFF.into());
    }
    // 074 review nit A4: an answer that failed validation and reported no
    // tokens may still have been billed; version 1 would leave the cost null.
    if v2_row.outcome == JevOutcome::Call(Outcome::ValidationFailure)
        && v2_row.input_tokens.is_none()
    {
        row.cost_usd = None;
        row.error_class = Some(V2_COST_UNKNOWN.into());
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

/// The error class of a row whose version 2 call was cut off (074 review
/// nit A3): its cost is unknown, version 1's answers stand.
pub const V2_CUT_OFF: &str = "version 2 cut off; cost unknown";

/// The error class of a row whose version 2 answer failed validation with no
/// tokens reported (074 review nit A4): its cost is unknown.
pub const V2_COST_UNKNOWN: &str = "version 2 cost unknown";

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

#[cfg(test)]
mod tests;

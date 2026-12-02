//! The research-claim settle decision (073): pinned tables and a pure decision.
//!
//! A claim skips the verify ensemble only when every source passes every
//! condition (spec FR-001); anything else names why it went to the ensemble
//! (data-model §8). The tables stay empty until a confirmation look passes
//! (FR-010), so `on` cannot be configured yet.

/// `contradicts` at or below this passes (plan choice 2).
pub const CONTRADICTS_MAX: f64 = 0.10;
/// `same_subject` at or above this passes (plan choice 6).
pub const SAME_SUBJECT_MIN: f64 = 0.90;

/// A pinned settle threshold and weight (spec FR-004, FR-012).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClaimThresholdEntry {
    /// The Jev model measured.
    pub jev_model: &'static str,
    /// The verify ensemble's model, whose labels are the reference.
    pub ensemble_model: &'static str,
    /// The research-claim Jev question version.
    pub question_version: u32,
    /// The verify prompt version.
    pub verify_prompt_version: u32,
    /// The label construction the pin was measured against (074 D8): 0 for
    /// 073's two-pass labels, 1 for 074's four-vote labels.
    pub label_pass_version: u32,
    /// `supports` at or above this passes.
    pub supports_threshold: f64,
    /// The agreement term of a settled claim's confidence (FR-004).
    pub jev_settle_weight: f64,
}

/// A recorded option-order check, keyed as [`ClaimThresholdEntry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimOrderCheckEntry {
    /// The Jev model checked.
    pub jev_model: &'static str,
    /// The verify ensemble's model.
    pub ensemble_model: &'static str,
    /// The research-claim Jev question version.
    pub question_version: u32,
    /// The verify prompt version.
    pub verify_prompt_version: u32,
}

/// The research-claim Jev question version (064's relation and
/// same_subject questions), part of the pin key.
pub const RESEARCH_CLAIM_QUESTION_VERSION: u32 = 1;

/// The label-pass version config and the server look pins up under (074
/// D8); a pin from a 074 look changes it with the entry.
pub const RESEARCH_CLAIM_LABEL_PASS_VERSION: u32 = 0;

/// The label-pass version of 074's four-vote labels (074 D1).
pub const CLAIMS_074_LABEL_PASS_VERSION: u32 = 1;
/// The claim question versions 074 measures, each with its own look (D6).
pub const CLAIMS_074_QUESTION_VERSIONS: [u32; 2] = [1, 2];

/// Pinned thresholds: none until a confirmation look passes (FR-010).
pub const RESEARCH_CLAIM_THRESHOLDS: &[ClaimThresholdEntry] = &[];
/// Recorded order checks: none yet.
pub const RESEARCH_CLAIM_ORDER_CHECKED: &[ClaimOrderCheckEntry] = &[];

/// The entry for exactly this five-part key (spec FR-012, 074 D8).
#[must_use]
pub fn claim_threshold_for(
    table: &[ClaimThresholdEntry],
    jev_model: &str,
    ensemble_model: &str,
    question_version: u32,
    verify_prompt_version: u32,
    label_pass_version: u32,
) -> Option<ClaimThresholdEntry> {
    table
        .iter()
        .find(|e| {
            e.jev_model == jev_model
                && e.ensemble_model == ensemble_model
                && e.question_version == question_version
                && e.verify_prompt_version == verify_prompt_version
                && e.label_pass_version == label_pass_version
        })
        .copied()
}

/// Whether an order check is recorded for exactly this four-part key.
#[must_use]
pub fn claim_order_checked(
    table: &[ClaimOrderCheckEntry],
    jev_model: &str,
    ensemble_model: &str,
    question_version: u32,
    verify_prompt_version: u32,
) -> bool {
    table.iter().any(|e| {
        e.jev_model == jev_model
            && e.ensemble_model == ensemble_model
            && e.question_version == question_version
            && e.verify_prompt_version == verify_prompt_version
    })
}

/// Why a source has no usable answer (spec FR-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The request failed or returned nothing.
    NoAnswer,
    /// The answer came after the deadline.
    Late,
    /// The answer failed validation.
    Rejected,
    /// A different model answered than the one pinned.
    ModelMismatch,
    /// Redaction failed, so nothing was sent.
    Redaction,
}

/// One source's answers, or why there are none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SourceAnswer {
    /// Jev answered for this source.
    Answered {
        /// P(`supports`) from `relation_<source>`.
        supports: f64,
        /// P(`contradicts`) from `relation_<source>`.
        contradicts: f64,
        /// `same_subject_<source>`.
        same_subject: f64,
        /// The page's 065 `directs_ai` probability, if asked.
        injection: Option<f64>,
    },
    /// No usable answer.
    Failed(Failure),
}

/// Why a claim goes to the ensemble (data-model §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsembleReason {
    /// Excluded in code before any request.
    Excluded,
    /// A source's request failed or returned nothing.
    NoAnswer,
    /// A source's answer came after the deadline.
    Late,
    /// A source's answer failed validation.
    Rejected,
    /// A different model answered than the one pinned.
    ModelMismatch,
    /// Redaction failed for a source.
    Redaction,
    /// A source's `supports` was below the threshold.
    Supports,
    /// A source's `contradicts` was above [`CONTRADICTS_MAX`].
    Contradicts,
    /// A source's `same_subject` was below [`SAME_SUBJECT_MIN`].
    SameSubject,
    /// A source page's injection probability was at or above its threshold.
    Injection,
    /// A source page had no injection answer.
    NoInjectionAnswer,
    /// No threshold is pinned for the configured key.
    NotPinned,
    /// A stored drift revert holds for the key.
    Reverted,
}

impl From<Failure> for EnsembleReason {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NoAnswer => Self::NoAnswer,
            Failure::Late => Self::Late,
            Failure::Rejected => Self::Rejected,
            Failure::ModelMismatch => Self::ModelMismatch,
            Failure::Redaction => Self::Redaction,
        }
    }
}

/// The settle decision for one claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleDecision {
    /// Every source passed: the claim skips the ensemble.
    Settle,
    /// The claim goes to the ensemble, and why.
    Ensemble(EnsembleReason),
}

/// Everything the decision reads.
#[derive(Debug, Clone, Copy)]
pub struct SettleInput<'a> {
    /// The claim was excluded in code (digits, dates, versions, flagged sources).
    pub excluded: bool,
    /// A stored drift revert holds for the key.
    pub reverted: bool,
    /// The pinned entry for the configured key, if any.
    pub entry: Option<&'a ClaimThresholdEntry>,
    /// 065's pinned injection threshold for the configured Jev model.
    pub injection_threshold: Option<f64>,
    /// One answer per source, in source order.
    pub sources: &'a [SourceAnswer],
}

/// Decide whether a claim settles (spec FR-001, FR-002).
///
/// Claim-level reasons come first (not pinned, excluded, reverted), then each
/// source in order: its failure, then `supports`, `contradicts`,
/// `same_subject`, a missing injection answer, the injection probability. An
/// empty source list is `no_answer`. A NaN answer fails its condition.
#[must_use]
pub fn settle_decision(input: &SettleInput<'_>) -> SettleDecision {
    let (Some(entry), Some(injection_max)) = (input.entry, input.injection_threshold) else {
        return SettleDecision::Ensemble(EnsembleReason::NotPinned);
    };
    if input.excluded {
        return SettleDecision::Ensemble(EnsembleReason::Excluded);
    }
    if input.reverted {
        return SettleDecision::Ensemble(EnsembleReason::Reverted);
    }
    if input.sources.is_empty() {
        return SettleDecision::Ensemble(EnsembleReason::NoAnswer);
    }
    input
        .sources
        .iter()
        .find_map(|s| source_reason(s, entry.supports_threshold, injection_max))
        .map_or(SettleDecision::Settle, SettleDecision::Ensemble)
}

/// `value >= min`, false for NaN.
fn at_least(value: f64, min: f64) -> bool {
    value >= min
}

/// `value <= max`, false for NaN.
fn at_most(value: f64, max: f64) -> bool {
    value <= max
}

/// The reason one source fails, or `None` when it passes.
fn source_reason(
    source: &SourceAnswer,
    supports_min: f64,
    injection_max: f64,
) -> Option<EnsembleReason> {
    match *source {
        SourceAnswer::Failed(failure) => Some(failure.into()),
        SourceAnswer::Answered {
            supports,
            contradicts,
            same_subject,
            injection,
        } => {
            if !at_least(supports, supports_min) {
                Some(EnsembleReason::Supports)
            } else if !at_most(contradicts, CONTRADICTS_MAX) {
                Some(EnsembleReason::Contradicts)
            } else if !at_least(same_subject, SAME_SUBJECT_MIN) {
                Some(EnsembleReason::SameSubject)
            } else {
                match injection {
                    None => Some(EnsembleReason::NoInjectionAnswer),
                    Some(p) if p < injection_max => None,
                    Some(_) => Some(EnsembleReason::Injection),
                }
            }
        }
    }
}

/// Share of would-be-settled claims the ensemble audits (spec FR-006).
pub const CLAIM_AUDIT_PERCENT: u32 = 10;

/// Whether a claim that would settle is audited instead (research R7).
///
/// An FNV-1a hash of the run id and the claim key falls in the lowest
/// [`CLAIM_AUDIT_PERCENT`] of 100 buckets: repeatable, and independent of the
/// claim's content and Jev's answers.
#[must_use]
pub fn in_claim_audit_share(run_id: &str, claim_key: &str) -> bool {
    let key = format!("{run_id}\u{1f}{claim_key}");
    crate::checkpoint::fnv1a64(key.as_bytes()) % 100 < u64::from(CLAIM_AUDIT_PERCENT)
}

/// The research-claims drift target (spec FR-014).
pub const CLAIM_DRIFT_TARGET: f64 = 0.95;

/// The research-claims drift check (spec FR-014).
///
/// 071's form at [`CLAIM_DRIFT_TARGET`]; `None` below 60 counted positives.
#[must_use]
pub fn claims_drift(
    window: &[crate::storage::jev::StoredSkipDecision],
) -> Option<crate::jev::policy::drift::DriftResult> {
    crate::jev::policy::drift::drift_check_weighted(
        window,
        CLAIM_DRIFT_TARGET,
        100 / CLAIM_AUDIT_PERCENT,
    )
}

impl EnsembleReason {
    /// Jev answered and a threshold condition failed (stored as `answers`).
    ///
    /// Every other reason means no settle decision was possible (`blocked`).
    #[must_use]
    pub const fn is_threshold(self) -> bool {
        matches!(
            self,
            Self::Supports | Self::Contradicts | Self::SameSubject | Self::Injection
        )
    }
}

#[cfg(test)]
mod tests;

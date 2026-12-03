//! 073: the research-claims settle measurement over stored rows.
//!
//! Stored rows become claim items; items split by research run at the tune
//! cutoff; the tune rule picks the supports threshold; the confirm step
//! applies the count gate, the promotion rule and the single-look record.

use crate::error::{AppError, Outcome};
use crate::jev::metrics::{
    clopper_pearson_lower, settle_promotion, split_by_cutoff, SettlePromotionInput, Split,
};
use crate::jev::policy::settle::{
    settle_decision, ClaimThresholdEntry, Failure, SettleDecision, SettleInput, SourceAnswer,
};
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::storage::jev_confirm_look::{self, JevConfirmLook, LookInsert, LookKey};
use crate::traits::classifier::JevSite;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;
use std::collections::{BTreeMap, HashMap};

/// The supports thresholds the tune rule searches (plan choice 1).
pub const TUNE_GRID: [f64; 11] = [
    0.50, 0.55, 0.60, 0.65, 0.70, 0.75, 0.80, 0.85, 0.90, 0.95, 1.00,
];
/// The recall target (spec FR-009, FR-010).
pub const TARGET_RECALL: f64 = 0.95;
/// The wrong-settle cap (spec FR-010).
pub const WRONG_SETTLE_CAP: f64 = 0.02;
/// The skip-share minimum (spec FR-010).
pub const SKIP_SHARE_MIN: f64 = 0.20;
/// The split cutoff (research R4): the newest research-claim row the
/// 2026-12-01 count read. A run with every row at or before it is tune.
pub const CLAIMS_TUNE_CUTOFF: &str = "2026-12-01T22:57:55.538890500+00:00";
/// Confirmation positives the count gate needs (spec FR-010a).
pub const MIN_CONFIRM_POSITIVES: u32 = 59;

/// One labeled research claim as the measurement sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimItem {
    /// The research run (invocation id).
    pub run: String,
    /// When the row was stored.
    pub created_at: DateTime<Utc>,
    /// The ensemble refuted or contested it.
    pub positive: bool,
    /// One answer per source, in source order.
    pub answers: Vec<SourceAnswer>,
}

fn question<'a>(row: &'a JevRecord, id: &str) -> Option<&'a serde_json::Value> {
    row.questions_json
        .as_array()
        .and_then(|qs| qs.iter().find(|q| q["id"] == id))
}

/// Stored rows of `jev_model` labeled by `ensemble_model` under the current
/// verify prompt version (a label without one counts as version 1, research
/// R11), as claim items with the run's injection answers.
#[must_use]
pub fn claim_items(rows: &[JevRecord], jev_model: &str, ensemble_model: &str) -> Vec<ClaimItem> {
    let injection = injection_answers(rows);
    let prefix = format!("{ensemble_model}/");
    let version = u64::from(crate::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION);
    let question_version = u64::from(crate::jev::policy::settle::RESEARCH_CLAIM_QUESTION_VERSION);
    rows.iter()
        .filter(|r| r.site == JevSite::ResearchClaims && r.model_requested == jev_model)
        // A claim never sent to Jev is not part of the measurement (spec basis:
        // 220 Jev-asked positives, about 4 per run).
        .filter(|r| !never_sent(r))
        // Review nit 2b: as the settle key and the drift window, only rows
        // asked at the claim question version.
        .filter(|r| {
            r.questions_json.as_array().is_some_and(|qs| {
                qs.iter()
                    .any(|q| q["version"].as_u64() == Some(question_version))
            })
        })
        .filter(|r| {
            r.label_source
                .as_deref()
                .is_some_and(|s| s.starts_with(&prefix))
        })
        .filter_map(|r| {
            let label = r.label_json.as_ref()?;
            if label["verify_prompt_version"].as_u64().unwrap_or(1) != version {
                return None;
            }
            let support = label["support"].as_str()?;
            let run = r.invocation_id.clone()?;
            let mut answers = row_answers(r, jev_model, &run, &injection, "relation");
            pad_unasked_sources(&mut answers, r, label);
            Some(ClaimItem {
                answers,
                run,
                created_at: r.created_at,
                positive: matches!(support, "refuted" | "contested"),
            })
        })
        .collect()
}

/// Whether a claim row was never sent to Jev: excluded in code, redaction
/// failed, or the run had no time left. A sent call that failed is not.
pub(crate) fn never_sent(row: &JevRecord) -> bool {
    let class = row.error_class.as_deref().unwrap_or("");
    match row.outcome {
        JevOutcome::Excluded => true,
        JevOutcome::Call(Outcome::InvalidInput) => class.starts_with("redaction"),
        JevOutcome::Call(Outcome::Timeout) => class == "no_time_left",
        JevOutcome::Call(_) => false,
    }
}

/// Each run's 065 injection answer per source, from the stored injection rows.
pub(crate) fn injection_answers(rows: &[JevRecord]) -> HashMap<(String, String), f64> {
    rows.iter()
        .filter(|r| {
            r.site == JevSite::ResearchInjection && r.outcome == JevOutcome::Call(Outcome::Success)
        })
        .filter_map(|r| {
            let run = r.invocation_id.clone()?;
            let source = r.source_ids.as_ref()?.first()?.clone();
            let p = question(r, "directs_ai")?["answer"].as_f64()?;
            Some(((run, source), p))
        })
        .collect()
}

/// Review finding 5: as live, each claim source Jev was not asked about (the
/// label's `sources` beyond the asked ones) has no answer.
pub(crate) fn pad_unasked_sources(
    answers: &mut Vec<SourceAnswer>,
    row: &JevRecord,
    label: &serde_json::Value,
) {
    let total = label["sources"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let asked = row.source_ids.as_ref().map_or(0, Vec::len);
    answers.extend((asked..total).map(|_| SourceAnswer::Failed(Failure::NoAnswer)));
}

/// Each asked source's answers from a stored row, or why there are none,
/// reading the relation questions `<relation>_<n>` (074: `relation2` for
/// question version 2).
pub(crate) fn row_answers(
    row: &JevRecord,
    jev_model: &str,
    run: &str,
    injection: &HashMap<(String, String), f64>,
    relation: &str,
) -> Vec<SourceAnswer> {
    let sources = row.source_ids.clone().unwrap_or_default();
    let failure = match row.outcome {
        JevOutcome::Call(Outcome::Success) => None,
        JevOutcome::Call(Outcome::Timeout) => Some(Failure::Late),
        JevOutcome::Call(Outcome::ValidationFailure)
            if row
                .model_answered
                .as_deref()
                .is_some_and(|m| m != jev_model) =>
        {
            Some(Failure::ModelMismatch)
        }
        JevOutcome::Call(Outcome::ValidationFailure) => Some(Failure::Rejected),
        _ => Some(Failure::NoAnswer),
    };
    if sources.is_empty() {
        return vec![SourceAnswer::Failed(failure.unwrap_or(Failure::NoAnswer))];
    }
    sources
        .iter()
        .enumerate()
        .map(|(index, source)| {
            if let Some(failure) = failure {
                return SourceAnswer::Failed(failure);
            }
            let n = index + 1;
            let relation = question(row, &format!("{relation}_{n}"));
            let probability = |o: &str| relation.and_then(|q| q["probabilities"][o].as_f64());
            let same_subject =
                question(row, &format!("same_subject_{n}")).and_then(|q| q["answer"].as_f64());
            match (
                probability("supports"),
                probability("contradicts"),
                same_subject,
            ) {
                (Some(supports), Some(contradicts), Some(same_subject)) => SourceAnswer::Answered {
                    supports,
                    contradicts,
                    same_subject,
                    injection: injection.get(&(run.to_string(), source.clone())).copied(),
                },
                _ => SourceAnswer::Failed(Failure::NoAnswer),
            }
        })
        .collect()
}

/// Items split by research run at `cutoff` (spec FR-008): tune, confirmation.
#[must_use]
pub fn split_items(items: &[ClaimItem], cutoff: DateTime<Utc>) -> (Vec<ClaimItem>, Vec<ClaimItem>) {
    let mut times: BTreeMap<&str, Vec<DateTime<Utc>>> = BTreeMap::new();
    for item in items {
        times
            .entry(item.run.as_str())
            .or_default()
            .push(item.created_at);
    }
    items
        .iter()
        .cloned()
        .partition(|item| split_by_cutoff(&times[item.run.as_str()], &cutoff) == Split::Tune)
}

/// Whether the rule at `threshold` settles one item.
pub(crate) fn settles(item: &ClaimItem, threshold: f64, injection_threshold: f64) -> bool {
    let entry = ClaimThresholdEntry {
        jev_model: "",
        ensemble_model: "",
        question_version: 0,
        verify_prompt_version: 0,
        label_pass_version: 0,
        supports_threshold: threshold,
        jev_settle_weight: 0.0,
    };
    settle_decision(&SettleInput {
        excluded: false,
        reverted: false,
        entry: Some(&entry),
        injection_threshold: Some(injection_threshold),
        sources: &item.answers,
    }) == SettleDecision::Settle
}

/// What the tune rule chose.
#[derive(Debug, Clone, PartialEq)]
pub enum TuneResult {
    /// The lowest grid value whose recall bound reached the target.
    Pinned {
        /// The supports threshold.
        threshold: f64,
        /// Tune positives.
        positives: u32,
        /// Tune positives it would settle.
        misses: u32,
        /// Its one-sided 95% Clopper-Pearson recall lower bound.
        recall_lower: f64,
    },
    /// No grid value qualified.
    Unpinned {
        /// Why.
        reason: String,
        /// The grid value with the best recall bound (074's closing look).
        best_threshold: f64,
        /// That bound.
        best_bound: f64,
        /// Tune positives.
        positives: u32,
        /// Tune positives the best value would settle.
        misses: u32,
    },
}

/// The tune rule (spec FR-009): the lowest value on [`TUNE_GRID`] whose
/// one-sided 95% recall lower bound over tune positives reaches
/// [`TARGET_RECALL`], with contradicts, same_subject and injection fixed.
#[must_use]
pub fn tune_threshold(tune: &[ClaimItem], injection_threshold: f64) -> TuneResult {
    let positives = u32::try_from(tune.iter().filter(|i| i.positive).count()).unwrap_or(u32::MAX);
    if positives == 0 {
        return TuneResult::Unpinned {
            reason: "no positives in the tune set".into(),
            best_threshold: TUNE_GRID[0],
            best_bound: 0.0,
            positives: 0,
            misses: 0,
        };
    }
    // A bound of 0 means every positive settles, so the first value's
    // misses are all the positives until a better bound appears.
    let mut best = (0.0_f64, TUNE_GRID[0], positives);
    for threshold in TUNE_GRID {
        let misses = u32::try_from(
            tune.iter()
                .filter(|i| i.positive && settles(i, threshold, injection_threshold))
                .count(),
        )
        .unwrap_or(u32::MAX);
        let bound =
            clopper_pearson_lower(positives.saturating_sub(misses), positives, 0.05).unwrap_or(0.0);
        if bound >= TARGET_RECALL {
            return TuneResult::Pinned {
                threshold,
                positives,
                misses,
                recall_lower: bound,
            };
        }
        if bound > best.0 {
            best = (bound, threshold, misses);
        }
    }
    TuneResult::Unpinned {
        reason: format!(
            "no grid value reaches a recall lower bound of {TARGET_RECALL}; the best is {:.4} at {:.2} over {positives} positives",
            best.0, best.1
        ),
        best_threshold: best.1,
        best_bound: best.0,
        positives,
        misses: best.2,
    }
}

/// What the confirm step did.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfirmOutcome {
    /// Fewer than [`MIN_CONFIRM_POSITIVES`]: nothing looked at or written.
    Refused {
        /// Confirmation positives so far.
        positives: u32,
        /// How many more are needed.
        needed: u32,
    },
    /// A look for this key exists; nothing written.
    AlreadyLooked(Box<JevConfirmLook>),
    /// The single look, recorded.
    Looked(Box<JevConfirmLook>),
}

/// The confirm step (spec FR-010, FR-010a, FR-011): the count gate, then the
/// promotion rule at `threshold` over the confirmation runs, recorded once.
///
/// # Errors
///
/// [`AppError::Storage`] when the look cannot be read or written.
#[allow(clippy::too_many_arguments)]
pub async fn confirm_look(
    pool: &SqlitePool,
    confirm: &[ClaimItem],
    tune_runs: u32,
    threshold: f64,
    injection_threshold: f64,
    key: LookKey,
    id: &str,
    now: DateTime<Utc>,
) -> Result<ConfirmOutcome, AppError> {
    let positives =
        u32::try_from(confirm.iter().filter(|i| i.positive).count()).unwrap_or(u32::MAX);
    if positives < MIN_CONFIRM_POSITIVES {
        return Ok(ConfirmOutcome::Refused {
            positives,
            needed: MIN_CONFIRM_POSITIVES - positives,
        });
    }
    let mut runs: BTreeMap<&str, Vec<(bool, bool)>> = BTreeMap::new();
    for item in confirm {
        runs.entry(item.run.as_str())
            .or_default()
            .push((settles(item, threshold, injection_threshold), item.positive));
    }
    let clusters: Vec<Vec<(bool, bool)>> = runs.into_values().collect();
    let promotion = settle_promotion(&SettlePromotionInput {
        clusters: &clusters,
        target_recall: TARGET_RECALL,
        wrong_settle_cap: WRONG_SETTLE_CAP,
        skip_share_min: SKIP_SHARE_MIN,
    });
    let look = JevConfirmLook {
        id: id.into(),
        created_at: now,
        key,
        threshold,
        tune_runs,
        confirm_runs: u32::try_from(clusters.len()).unwrap_or(u32::MAX),
        confirm_positives: positives,
        settled: promotion.settled,
        misses: promotion.misses,
        recall_cp_lower: promotion.recall_cp_lower,
        recall_boot_lower: promotion.recall_boot_lower,
        wrong_settle_upper: promotion.wrong_settle_upper,
        skip_share_lower: promotion.skip_share_lower,
        beats_baselines: promotion.beats_baselines(),
        passed: promotion.promote,
    };
    Ok(match jev_confirm_look::insert(pool, &look).await? {
        LookInsert::Inserted => ConfirmOutcome::Looked(Box::new(look)),
        LookInsert::AlreadyLooked(earlier) => ConfirmOutcome::AlreadyLooked(earlier),
    })
}

#[cfg(test)]
mod tests;

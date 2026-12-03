//! 074: the research-claims measurement against four-vote labels.
//!
//! A measuring run's claim rows carry four-vote counts from label passes;
//! they become positive or negative by the fixed rule, and every row the
//! measurement leaves out is counted by reason.

use crate::jev::claims_measure::{
    injection_answers, never_sent, pad_unasked_sources, row_answers, ClaimItem,
    MIN_CONFIRM_POSITIVES,
};
use crate::jev::metrics::{split_by_cutoff, Split};
use crate::jev::policy::settle::CLAIMS_074_LABEL_PASS_VERSION;
use crate::jev::questions::RESEARCH_CLAIM_V2_VERSION;
use crate::research::Depth;
use crate::storage::jev::JevRecord;
use crate::traits::classifier::JevSite;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;
use std::collections::HashMap;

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

/// One measured claim for one question version, with its run's depth.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionItem {
    /// The claim as 073's tune rule and confirmation read it.
    pub item: ClaimItem,
    /// The research run's depth; `None` when the run has no record.
    pub depth: Option<Depth>,
}

/// The relation question id prefix of a claim question version.
const fn relation_prefix(question_version: u32) -> &'static str {
    if question_version == RESEARCH_CLAIM_V2_VERSION {
        "relation2"
    } else {
        "relation"
    }
}

/// Each measured claim's item for `question_version`, with its run's depth.
///
/// A claim the version left unanswered (its call failed) is left out and
/// counted (spec edge case); the second value is that count.
#[must_use]
pub fn version_items<S: std::hash::BuildHasher>(
    labeled: &Labeled<'_>,
    rows: &[JevRecord],
    jev_model: &str,
    question_version: u32,
    depths: &HashMap<String, Depth, S>,
) -> (Vec<VersionItem>, u32) {
    let injection = injection_answers(rows);
    let relation = relation_prefix(question_version);
    let asked_prefix = format!("{relation}_");
    let mut items = Vec::new();
    let mut unanswered = 0_u32;
    for measured in &labeled.rows {
        let row = measured.row;
        let answered = row.questions_json.as_array().is_some_and(|qs| {
            qs.iter().any(|q| {
                q["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with(&asked_prefix))
                    && !q["answer"].is_null()
            })
        });
        let (true, Some(run), Some(label)) =
            (answered, row.invocation_id.clone(), row.label_json.as_ref())
        else {
            unanswered += 1;
            continue;
        };
        let mut answers = row_answers(row, jev_model, &run, &injection, relation);
        pad_unasked_sources(&mut answers, row, label);
        items.push(VersionItem {
            depth: depths.get(&run).copied(),
            item: ClaimItem {
                run,
                created_at: row.created_at,
                positive: measured.positive,
                answers,
            },
        });
    }
    (items, unanswered)
}

/// One version's collection progress before the tune set is fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Positives counted so far.
    pub positives: u32,
    /// Positives still needed to reach 59.
    pub needed: u32,
    /// Research runs counted.
    pub runs_counted: u32,
    /// Runs left at the observed positives per run; `None` before any
    /// positive has been counted.
    pub runs_left: Option<u32>,
}

/// The tune set, once fixed, or how far each version has come (D5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuneSet {
    /// Both versions have at least 59 positives in the runs up to
    /// `tune_until`, the newest row time of the last tune run.
    Fixed {
        /// The tune mark: runs with every row at or before it are tune runs.
        tune_until: DateTime<Utc>,
        /// Tune positives for versions 1 and 2.
        positives: [u32; 2],
    },
    /// Not yet; versions 1 and 2 in order.
    Short {
        /// Each version's progress.
        progress: [Progress; 2],
    },
}

/// Each run's row times across `items`.
fn run_times(items: &[VersionItem]) -> BTreeMap<&str, Vec<DateTime<Utc>>> {
    let mut times: BTreeMap<&str, Vec<DateTime<Utc>>> = BTreeMap::new();
    for v in items {
        times
            .entry(v.item.run.as_str())
            .or_default()
            .push(v.item.created_at);
    }
    times
}

/// Positives `items` holds for `run`.
fn positives_in(items: &[VersionItem], run: &str) -> u32 {
    let count = items
        .iter()
        .filter(|v| v.item.run == run && v.item.positive)
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// One version's progress from `positives` over `runs` counted runs.
fn progress(positives: u32, runs: u32) -> Progress {
    let needed = MIN_CONFIRM_POSITIVES.saturating_sub(positives);
    let runs_left = (runs > 0 && positives > 0).then(|| {
        u32::try_from((u64::from(needed) * u64::from(runs)).div_ceil(u64::from(positives)))
            .unwrap_or(u32::MAX)
    });
    Progress {
        positives,
        needed,
        runs_counted: runs,
        runs_left,
    }
}

/// Fix the tune set by time (074 D5).
///
/// Runs in order of their newest row are tune runs until both versions
/// have at least 59 positives; until then, each version's progress.
#[must_use]
pub fn fix_tune_set(v1: &[VersionItem], v2: &[VersionItem]) -> TuneSet {
    let mut newest: BTreeMap<&str, DateTime<Utc>> = BTreeMap::new();
    for (run, times) in run_times(v1).into_iter().chain(run_times(v2)) {
        if let Some(last) = times.into_iter().max() {
            let entry = newest.entry(run).or_insert(last);
            *entry = (*entry).max(last);
        }
    }
    let mut order: Vec<(DateTime<Utc>, &str)> =
        newest.into_iter().map(|(run, t)| (t, run)).collect();
    order.sort_unstable();
    let mut positives = [0_u32, 0_u32];
    for (t, run) in &order {
        positives[0] += positives_in(v1, run);
        positives[1] += positives_in(v2, run);
        if positives.iter().all(|p| *p >= MIN_CONFIRM_POSITIVES) {
            return TuneSet::Fixed {
                tune_until: *t,
                positives,
            };
        }
    }
    let runs = u32::try_from(order.len()).unwrap_or(u32::MAX);
    TuneSet::Short {
        progress: [progress(positives[0], runs), progress(positives[1], runs)],
    }
}

/// Whole runs split at the tune mark: tune, then confirmation (FR-005).
#[must_use]
pub fn split_at_mark(
    items: &[VersionItem],
    tune_until: DateTime<Utc>,
) -> (Vec<VersionItem>, Vec<VersionItem>) {
    let times = run_times(items);
    items.iter().cloned().partition(|v| {
        times
            .get(v.item.run.as_str())
            .is_none_or(|t| split_by_cutoff(t, &tune_until) == Split::Tune)
    })
}

#[cfg(test)]
mod tests;

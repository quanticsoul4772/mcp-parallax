//! 074: the research-claims measurement against four-vote labels.
//!
//! A measuring run's claim rows carry four-vote counts from label passes;
//! they become positive or negative by the fixed rule, and every row the
//! measurement leaves out is counted by reason.

use crate::error::AppError;
use crate::jev::claims_measure::{
    confirm_look, injection_answers, never_sent, pad_unasked_sources, row_answers, settles,
    tune_threshold, ClaimItem, ConfirmOutcome, TuneResult, MIN_CONFIRM_POSITIVES,
};
use crate::jev::policy::settle::CLAIMS_074_LABEL_PASS_VERSION;
use crate::jev::questions::RESEARCH_CLAIM_V2_VERSION;
use crate::research::Depth;
use crate::storage::jev::JevRecord;
use crate::storage::jev_confirm_look::{self, JevConfirmLook, LookInsert, LookKey};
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
    /// Sent to Jev, but the call was not answered (no label passes started).
    pub unanswered: u32,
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
    /// Rows left out, by reason, counted in 074's runs only.
    pub left_out: LeftOutCounts,
    /// 074's runs: those with at least one label-pass row, sorted.
    pub runs: Vec<String>,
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
    let measured: Vec<&JevRecord> = rows
        .iter()
        .filter(|r| {
            r.site == JevSite::ResearchClaims
                && r.model_requested == jev_model
                && r.label_source
                    .as_deref()
                    .is_some_and(|s| s.starts_with(&prefix))
                && r.label_json
                    .as_ref()
                    .map_or(1, |l| l["verify_prompt_version"].as_u64().unwrap_or(1))
                    == prompt
        })
        .collect();
    // Review finding 3: 074's data starts at its label-pass rows (D5); a run
    // without one is not part of the measurement and is not counted. 074
    // review finding 8: version 2 entries, on every measuring row from the
    // start, also mark a 074 run, so one with no labeled row is counted.
    let version = u64::from(CLAIMS_074_LABEL_PASS_VERSION);
    let runs: std::collections::BTreeSet<&str> = measured
        .iter()
        .filter(|r| {
            r.label_json
                .as_ref()
                .is_some_and(|l| l["label_pass_version"].as_u64() == Some(version))
                || asks_v2(r)
        })
        .filter_map(|r| r.invocation_id.as_deref())
        .collect();
    let mut labeled = Labeled {
        runs: runs.iter().map(|r| (*r).to_string()).collect(),
        ..Labeled::default()
    };
    for row in measured.into_iter().filter(|r| {
        r.invocation_id
            .as_deref()
            .is_some_and(|run| runs.contains(run))
    }) {
        if never_sent(row) {
            labeled.left_out.never_sent += 1;
            continue;
        }
        if row.outcome != crate::storage::jev::JevOutcome::Call(crate::error::Outcome::Success) {
            labeled.left_out.unanswered += 1;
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

/// Whether a row asks the version 2 relation question (074 measuring rows).
fn asks_v2(row: &JevRecord) -> bool {
    row.questions_json.as_array().is_some_and(|questions| {
        questions
            .iter()
            .any(|q| q["version"].as_u64() == Some(u64::from(RESEARCH_CLAIM_V2_VERSION)))
    })
}

/// One measured claim for one question version, with its run's depth.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionItem {
    /// The claim as 073's tune rule and confirmation read it.
    pub item: ClaimItem,
    /// The research run's depth; `None` when the run has no record.
    pub depth: Option<Depth>,
    /// The claim question version the item reads (074 review finding 4).
    pub question_version: u32,
}

/// The relation question id prefix of a claim question version.
const fn relation_prefix(question_version: u32) -> Option<&'static str> {
    match question_version {
        1 => Some("relation"),
        RESEARCH_CLAIM_V2_VERSION => Some("relation2"),
        _ => None,
    }
}

/// Each measured claim's item for `question_version`, with its run's depth.
///
/// A claim the version left unanswered (its call failed) is left out and
/// counted (spec edge case); the second value is that count.
///
/// # Errors
///
/// [`AppError::InvalidInput`] for a question version 074 does not measure.
pub fn version_items<S: std::hash::BuildHasher>(
    labeled: &Labeled<'_>,
    rows: &[JevRecord],
    jev_model: &str,
    question_version: u32,
    depths: &HashMap<String, Depth, S>,
) -> Result<(Vec<VersionItem>, u32), AppError> {
    let Some(relation) = relation_prefix(question_version) else {
        return Err(AppError::InvalidInput(format!(
            "074 measures claim question versions 1 and 2, not {question_version}"
        )));
    };
    let injection = injection_answers(rows);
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
            question_version,
            item: ClaimItem {
                run,
                created_at: row.created_at,
                positive: measured.positive,
                answers,
            },
        });
    }
    Ok((items, unanswered))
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
        /// The tune runs: exactly these are tune runs (074 review).
        tune_runs: Vec<String>,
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
/// have at least 59 positives; until then, each version's progress, whose
/// run count also includes `runs` (074's runs, items or not: review
/// finding 5).
#[must_use]
pub fn fix_tune_set(v1: &[VersionItem], v2: &[VersionItem], runs: &[String]) -> TuneSet {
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
    for (counted, (t, run)) in order.iter().enumerate() {
        positives[0] += positives_in(v1, run);
        positives[1] += positives_in(v2, run);
        if positives.iter().all(|p| *p >= MIN_CONFIRM_POSITIVES) {
            return TuneSet::Fixed {
                tune_until: *t,
                positives,
                tune_runs: order[..=counted]
                    .iter()
                    .map(|(_, r)| (*r).to_string())
                    .collect(),
            };
        }
    }
    let counted: std::collections::BTreeSet<&str> = order
        .iter()
        .map(|(_, r)| *r)
        .chain(runs.iter().map(String::as_str))
        .collect();
    let runs = u32::try_from(counted.len()).unwrap_or(u32::MAX);
    TuneSet::Short {
        progress: [progress(positives[0], runs), progress(positives[1], runs)],
    }
}

/// Whole runs split by the tune mark's run list: tune, then confirmation
/// (FR-005); the same list for both versions keeps every run on one side.
#[must_use]
pub fn split_at_mark(
    items: &[VersionItem],
    tune_runs: &[String],
) -> (Vec<VersionItem>, Vec<VersionItem>) {
    items
        .iter()
        .cloned()
        .partition(|v| tune_runs.contains(&v.item.run))
}

/// A version's confirmation items and the number of confirmation runs,
/// including runs whose claims were all left out (074 review finding 5).
#[derive(Debug, Clone, Copy)]
pub struct ConfirmSet<'a> {
    /// The confirmation items.
    pub items: &'a [VersionItem],
    /// Confirmation runs, items or not.
    pub runs: u32,
}

/// One depth's confirmation counts at the version's threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepthRow {
    /// The research depth; `None` for runs with no record.
    pub depth: Option<Depth>,
    /// Confirmation positives.
    pub positives: u32,
    /// Confirmation claims the rule would settle.
    pub settled: u32,
    /// Positives the rule would settle.
    pub misses: u32,
}

/// One question version's measurement result.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionReport {
    /// The tune rule's result.
    pub tune: TuneResult,
    /// What the confirm step did.
    pub outcome: ConfirmOutcome,
    /// The look recorded is a closing look (the tune rule pinned nothing).
    pub closing: bool,
    /// Below the count gate: runs left at the observed positives per run.
    pub runs_left: Option<u32>,
    /// Per-depth counts, once the look is recorded.
    pub by_depth: Vec<DepthRow>,
}

/// Research runs among `items`.
fn run_count(items: &[VersionItem]) -> u32 {
    u32::try_from(run_times(items).len()).unwrap_or(u32::MAX)
}

/// Per-depth counts of `confirm` at `threshold`, in order of first appearance.
fn depth_rows(confirm: &[VersionItem], threshold: f64, injection_threshold: f64) -> Vec<DepthRow> {
    let mut rows: Vec<DepthRow> = Vec::new();
    for v in confirm {
        let index = rows
            .iter()
            .position(|r| r.depth == v.depth)
            .unwrap_or_else(|| {
                rows.push(DepthRow {
                    depth: v.depth,
                    positives: 0,
                    settled: 0,
                    misses: 0,
                });
                rows.len() - 1
            });
        let settled = settles(&v.item, threshold, injection_threshold);
        let row = &mut rows[index];
        row.positives += u32::from(v.item.positive);
        row.settled += u32::from(settled);
        row.misses += u32::from(v.item.positive && settled);
    }
    rows
}

/// Whether the recorded look is a closing look (passed false, no
/// confirmation runs), read from the stored look (074 review finding 2).
fn is_closing(outcome: &ConfirmOutcome) -> bool {
    match outcome {
        ConfirmOutcome::Looked(look) | ConfirmOutcome::AlreadyLooked(look) => {
            !look.passed && look.confirm_runs == 0
        }
        ConfirmOutcome::Refused { .. } => false,
    }
}

/// One question version's tune rule and single look (074 D7).
///
/// A pinned threshold goes through 073's count gate and confirmation terms;
/// an unpinned version gets a closing look built from the tune result
/// alone, so the measuring window can close (owner decision, 2026-12-02).
///
/// # Errors
///
/// [`AppError::Storage`] when the look cannot be read or written.
pub async fn confirm_version(
    pool: &sqlx::SqlitePool,
    tune: &[VersionItem],
    confirm: &ConfirmSet<'_>,
    injection_threshold: f64,
    key: LookKey,
    id: &str,
    now: DateTime<Utc>,
) -> Result<VersionReport, AppError> {
    // Review finding 4: a look cannot be undone, so a key that does not match
    // what is measured is refused before anything is written.
    if key.label_pass_version != CLAIMS_074_LABEL_PASS_VERSION {
        return Err(AppError::InvalidInput(format!(
            "a 074 look needs label-pass version {CLAIMS_074_LABEL_PASS_VERSION}, not {}",
            key.label_pass_version
        )));
    }
    let version = key.confirm.question_version;
    if tune
        .iter()
        .chain(confirm.items)
        .any(|v| v.question_version != version)
    {
        return Err(AppError::InvalidInput(format!(
            "the items do not all read question version {version}, the look key's"
        )));
    }
    let tune_items: Vec<ClaimItem> = tune.iter().map(|v| v.item.clone()).collect();
    let tune_runs = run_count(tune);
    let result = tune_threshold(&tune_items, injection_threshold);
    match &result {
        TuneResult::Unpinned {
            best_threshold,
            best_bound,
            positives,
            misses,
            ..
        } => {
            let look = JevConfirmLook {
                id: id.into(),
                created_at: now,
                key,
                threshold: *best_threshold,
                tune_runs,
                confirm_runs: 0,
                confirm_positives: *positives,
                settled: 0,
                misses: *misses,
                recall_cp_lower: *best_bound,
                recall_boot_lower: 0.0,
                wrong_settle_upper: 1.0,
                skip_share_lower: 0.0,
                beats_baselines: false,
                passed: false,
            };
            let outcome = match jev_confirm_look::insert(pool, &look).await? {
                LookInsert::Inserted => ConfirmOutcome::Looked(Box::new(look)),
                LookInsert::AlreadyLooked(earlier) => ConfirmOutcome::AlreadyLooked(earlier),
            };
            Ok(VersionReport {
                closing: is_closing(&outcome),
                tune: result,
                outcome,
                runs_left: None,
                by_depth: Vec::new(),
            })
        }
        TuneResult::Pinned { threshold, .. } => {
            let threshold = *threshold;
            let confirm_items: Vec<ClaimItem> =
                confirm.items.iter().map(|v| v.item.clone()).collect();
            let outcome = confirm_look(
                pool,
                &confirm_items,
                tune_runs,
                threshold,
                injection_threshold,
                key,
                id,
                now,
            )
            .await?;
            let (runs_left, by_depth) = match &outcome {
                ConfirmOutcome::Refused { positives, .. } => {
                    (progress(*positives, confirm.runs).runs_left, Vec::new())
                }
                ConfirmOutcome::Looked(_) => (
                    None,
                    depth_rows(confirm.items, threshold, injection_threshold),
                ),
                // Review finding 6: the single look already happened, so a
                // rerun shows its breakdown at the recorded threshold; a
                // closing look read no confirmation data and has none.
                ConfirmOutcome::AlreadyLooked(look) if !is_closing(&outcome) => (
                    None,
                    depth_rows(confirm.items, look.threshold, injection_threshold),
                ),
                ConfirmOutcome::AlreadyLooked(_) => (None, Vec::new()),
            };
            Ok(VersionReport {
                closing: is_closing(&outcome),
                tune: result,
                outcome,
                runs_left,
                by_depth,
            })
        }
    }
}

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod tests;

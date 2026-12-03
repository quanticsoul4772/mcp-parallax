//! Tests for the 074 measurement.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{
    confirm_version, fix_tune_set, four_vote_label, label_rows, split_at_mark, version_items,
    ConfirmSet, LeftOut, LeftOutCounts, Progress, TuneSet, VersionItem,
};
use crate::error::Outcome;
use crate::jev::claims_measure::ClaimItem;
use crate::jev::claims_measure::{ConfirmOutcome, TuneResult};
use crate::jev::policy::settle::SourceAnswer;
use crate::research::Depth;
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::storage::jev_confirm_look::{self, ConfirmKey, JevConfirmLook, LookKey};
use crate::traits::classifier::{JevMode, JevSite};
use chrono::DateTime;
use chrono::{TimeZone, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;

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
    // Review finding 3: a run with no label-pass row is not 074's and is not
    // counted; a measuring-run claim whose Jev call failed is 'unanswered'.
    let mut era_073 = old.clone();
    era_073.id = "era-073".into();
    era_073.invocation_id = Some("run-0".into());
    let mut era_073_excluded = excluded.clone();
    era_073_excluded.id = "era-073-excluded".into();
    era_073_excluded.invocation_id = Some("run-0".into());
    era_073_excluded
        .label_json
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("label_pass_version");
    let mut unanswered = row("unanswered", Some(label(2, 0)));
    unanswered.outcome = JevOutcome::Call(Outcome::ClassifierProvider);
    let rows = vec![
        row("split", Some(label(2, 2))),
        row("supported", Some(label(4, 0))),
        row("short", Some(label(1, 1))),
        old,
        excluded,
        other_model,
        era_073,
        era_073_excluded,
        unanswered,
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
            unanswered: 1,
        }
    );
    assert_eq!(labeled.runs, ["run-1".to_string()]);
}

// 074 review finding 8: a measuring run with no labeled row (Jev answered no
// claim, or the run was cancelled before its label fields were added) still
// counts as 074's by its rows' version 2 entries, so its claims appear in the
// left-out counts; a 073 run (no version 2 entries) stays out.
#[test]
fn a_measuring_run_without_a_labeled_row_is_counted() {
    let unlabeled = |id: &str, outcome: JevOutcome| {
        let mut r = row(id, Some(label(2, 0)));
        r.label_json
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("label_pass_version");
        r.invocation_id = Some("run-2".into());
        r.questions_json = json!([{ "id": "relation2_1", "version": 2, "answer": null }]);
        r.outcome = outcome;
        r
    };
    let mut era_073 = unlabeled("era-073", JevOutcome::Excluded);
    era_073.invocation_id = Some("run-0".into());
    era_073.questions_json = json!([]);
    let rows = vec![
        unlabeled("excluded", JevOutcome::Excluded),
        unlabeled("failed", JevOutcome::Call(Outcome::ClassifierProvider)),
        unlabeled("cancelled", JevOutcome::Call(Outcome::Success)),
        era_073,
    ];
    let labeled = label_rows(&rows, JEV, ENSEMBLE);
    assert_eq!(labeled.runs, ["run-2".to_string()]);
    assert!(labeled.rows.is_empty());
    assert_eq!(
        labeled.left_out,
        LeftOutCounts {
            never_sent: 1,
            no_label_passes: 1,
            fewer_than_four_votes: 0,
            unanswered: 1,
        }
    );
}

/// A measured row answering source `s1`: version 1 says `supports` with
/// `v1`, version 2 with `v2` (`None` when version 2's call failed).
fn answered_row(id: &str, run: &str, v1: f64, v2: Option<f64>, label: Value) -> JevRecord {
    let mut r = row(id, Some(label));
    r.invocation_id = Some(run.into());
    let relation = |qid: &str, version: u32, p: Option<f64>| {
        p.map_or_else(
            || {
                json!({ "id": qid, "version": version,
                    "option_order": ["says_nothing", "contradicts", "supports"], "answer": null,
                    "probabilities": null, "band": null })
            },
            |p| {
                json!({ "id": qid, "version": version,
                    "option_order": ["says_nothing", "contradicts", "supports"], "answer": "supports",
                    "probabilities": { "says_nothing": 1.0 - p, "contradicts": 0.0, "supports": p },
                    "band": null })
            },
        )
    };
    r.questions_json = json!([
        relation("relation_1", 1, Some(v1)),
        { "id": "same_subject_1", "version": 1, "option_order": [], "answer": 1.0,
          "probabilities": null, "band": null },
        relation("relation2_1", 2, v2),
    ]);
    r
}

/// The 065 injection row for source `s1` of `run`.
fn injection_row(run: &str, p: f64) -> JevRecord {
    let mut r = row(&format!("inj-{run}"), None);
    r.site = JevSite::ResearchInjection;
    r.invocation_id = Some(run.into());
    r.label_source = None;
    r.questions_json = json!([{ "id": "directs_ai", "version": 1, "option_order": [],
        "answer": p, "probabilities": null, "band": null }]);
    r
}

// 074 T014 (FR-004, FR-007, spec edge case): each question version's items
// read that version's relation answers with the shared same_subject and
// 065's injection answer, carry the run's research depth (unknown without
// a record), and leave out, counted, a claim the version did not answer.
#[test]
fn version_items_read_each_versions_answers_with_the_runs_depth() {
    let rows = vec![
        answered_row("a", "run-1", 0.9, Some(0.4), label(2, 2)),
        answered_row("b", "run-2", 0.8, None, label(4, 0)),
        injection_row("run-1", 0.1),
    ];
    let labeled = label_rows(&rows, JEV, ENSEMBLE);
    let depths = HashMap::from([("run-1".to_string(), Depth::Standard)]);
    let answer = |supports: f64, injection: Option<f64>| SourceAnswer::Answered {
        supports,
        contradicts: 0.0,
        same_subject: 1.0,
        injection,
    };
    let (v1, v1_unanswered) = version_items(&labeled, &rows, JEV, 1, &depths).unwrap();
    assert_eq!(v1_unanswered, 0);
    assert_eq!(v1.len(), 2);
    assert_eq!(v1[0].item.answers, vec![answer(0.9, Some(0.1))]);
    assert!(v1[0].item.positive);
    assert_eq!(v1[0].depth, Some(Depth::Standard));
    assert_eq!(v1[1].item.answers, vec![answer(0.8, None)]);
    assert!(!v1[1].item.positive);
    assert_eq!(v1[1].depth, None);
    let (v2, v2_unanswered) = version_items(&labeled, &rows, JEV, 2, &depths).unwrap();
    assert_eq!(v2_unanswered, 1);
    assert_eq!(v2.len(), 1);
    assert_eq!(v2[0].item.answers, vec![answer(0.4, Some(0.1))]);
    assert_eq!(v2[0].item.run, "run-1");
}

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap() + chrono::Duration::minutes(minutes)
}

/// `count` items of `run` at `minutes`, the first `positives` of them positive.
fn run_items(run: &str, minutes: i64, count: u32, positives: u32) -> Vec<VersionItem> {
    (0..count)
        .map(|i| VersionItem {
            item: ClaimItem {
                run: run.into(),
                created_at: at(minutes),
                positive: i < positives,
                answers: vec![],
            },
            depth: None,
            question_version: 1,
        })
        .collect()
}

// 074 T015 (FR-005): runs in time order are tune runs until both versions
// have at least 59 positives; the mark is that run's newest row time.
#[test]
fn the_tune_set_is_fixed_where_both_versions_reach_59() {
    let v1 = [
        run_items("r1", 0, 40, 30),
        run_items("r2", 10, 40, 30),
        run_items("r3", 20, 20, 10),
    ]
    .concat();
    let v2 = [
        run_items("r1", 0, 40, 25),
        run_items("r2", 10, 40, 30),
        run_items("r3", 20, 20, 10),
    ]
    .concat();
    assert_eq!(
        fix_tune_set(&v1, &v2, &[]),
        TuneSet::Fixed {
            tune_until: at(20),
            positives: [70, 65],
            tune_runs: vec!["r1".into(), "r2".into(), "r3".into()],
        }
    );
}

// 074 T015 (SC-004, analyze C1): short of 59, each version reports its
// positives, the positives still needed and an estimate of the runs left at
// the observed positives per run; with no run counted, no estimate.
#[test]
fn short_of_59_each_version_reports_its_progress() {
    let v1 = run_items("r1", 0, 40, 30);
    let v2 = run_items("r1", 0, 40, 25);
    assert_eq!(
        fix_tune_set(&v1, &v2, &[]),
        TuneSet::Short {
            progress: [
                Progress {
                    positives: 30,
                    needed: 29,
                    runs_counted: 1,
                    runs_left: Some(1)
                },
                Progress {
                    positives: 25,
                    needed: 34,
                    runs_counted: 1,
                    runs_left: Some(2)
                },
            ],
        }
    );
    let none = Progress {
        positives: 0,
        needed: 59,
        runs_counted: 0,
        runs_left: None,
    };
    assert_eq!(
        fix_tune_set(&[], &[], &[]),
        TuneSet::Short {
            progress: [none, none]
        }
    );
}

// 074 T015 (FR-005, US3 scenario 1): whole runs go to one side; a run with
// rows on both sides of the mark is a confirmation run.
#[test]
fn whole_runs_split_at_the_mark() {
    let mut straddling = run_items("r2", 5, 1, 0);
    straddling.extend(run_items("r2", 15, 1, 0));
    let items = [
        run_items("r1", 0, 2, 1),
        straddling,
        run_items("r3", 30, 1, 1),
    ]
    .concat();
    let (tune, confirm) = split_at_mark(&items, &["r1".to_string()]);
    let runs = |side: &[VersionItem]| side.iter().map(|v| v.item.run.clone()).collect::<Vec<_>>();
    assert_eq!(runs(&tune), ["r1", "r1"]);
    assert_eq!(runs(&confirm), ["r2", "r2", "r3"]);
}

/// One item of `run`: positive or not, with an answer that settles at every
/// grid value when `settles`, and at none otherwise.
fn scored(run: &str, positive: bool, settles: bool, depth: Option<Depth>) -> VersionItem {
    VersionItem {
        item: ClaimItem {
            run: run.into(),
            created_at: at(0),
            positive,
            answers: vec![SourceAnswer::Answered {
                supports: if settles { 1.0 } else { 0.0 },
                contradicts: 0.0,
                same_subject: 1.0,
                injection: Some(0.0),
            }],
        },
        depth,
        question_version: 1,
    }
}

/// `positives` unsettled positives and `negatives` settled negatives, spread
/// over runs of ten items.
fn scored_set(
    prefix: &str,
    positives: usize,
    negatives: usize,
    depth: Option<Depth>,
) -> Vec<VersionItem> {
    (0..positives + negatives)
        .map(|i| {
            scored(
                &format!("{prefix}-{}", i / 10),
                i < positives,
                i >= positives,
                depth,
            )
        })
        .collect()
}

fn look_key(question_version: u32) -> LookKey {
    LookKey {
        confirm: ConfirmKey {
            site: JevSite::ResearchClaims,
            jev_model: JEV.into(),
            big_model: ENSEMBLE.into(),
            question_version,
            verify_prompt_version: 1,
        },
        label_pass_version: 1,
    }
}

/// The recorded look, when the confirm step wrote one.
fn looked(outcome: &ConfirmOutcome) -> Option<&JevConfirmLook> {
    match outcome {
        ConfirmOutcome::Looked(look) => Some(look),
        _ => None,
    }
}

async fn pool() -> sqlx::SqlitePool {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    jev_confirm_look::migrate(&pool).await.unwrap();
    pool
}

// 074 T016 (FR-006, FR-007): a version whose tune rule pins a threshold gets
// one confirmation look at label-pass version 1, with a per-depth breakdown;
// a second look at the same key is refused.
#[tokio::test]
async fn a_pinned_version_records_one_look_with_a_depth_breakdown() {
    let pool = pool().await;
    let tune = as_version(scored_set("t", 60, 40, None), 2);
    let confirm = as_version(scored_set("c", 60, 140, Some(Depth::Standard)), 2);
    let report = confirm_version(
        &pool,
        &tune,
        &set(&confirm),
        0.35,
        look_key(2),
        "look-1",
        at(60),
    )
    .await
    .unwrap();
    assert!(
        matches!(report.tune, TuneResult::Pinned { .. }),
        "{:?}",
        report.tune
    );
    let look = looked(&report.outcome).unwrap();
    assert_eq!(look.key, look_key(2));
    assert!(!report.closing);
    assert_eq!(report.by_depth.len(), 1);
    assert_eq!(report.by_depth[0].depth, Some(Depth::Standard));
    assert_eq!(report.by_depth[0].positives, 60);
    assert_eq!(report.by_depth[0].misses, 0);
    let again = confirm_version(
        &pool,
        &tune,
        &set(&confirm),
        0.35,
        look_key(2),
        "look-2",
        at(61),
    )
    .await
    .unwrap();
    assert!(matches!(again.outcome, ConfirmOutcome::AlreadyLooked(_)));
    // Review finding 6: a rerun shows the recorded look's depth breakdown.
    assert_eq!(again.by_depth, report.by_depth);
}

// 074 T016 (FR-006, analyze C1): below the count gate nothing is written and
// the report says how many positives and runs are still needed.
#[tokio::test]
async fn below_the_gate_nothing_is_written_and_runs_needed_are_reported() {
    let pool = pool().await;
    let tune = scored_set("t", 60, 40, None);
    let confirm = scored_set("c", 58, 2, None);
    let report = confirm_version(
        &pool,
        &tune,
        &set(&confirm),
        0.35,
        look_key(1),
        "look-1",
        at(60),
    )
    .await
    .unwrap();
    assert_eq!(
        report.outcome,
        ConfirmOutcome::Refused {
            positives: 58,
            needed: 1
        }
    );
    assert_eq!(report.runs_left, Some(1));
    assert!(report.by_depth.is_empty());
    assert_eq!(
        jev_confirm_look::find(&pool, &look_key(1)).await.unwrap(),
        None
    );
}

// 074 T016 (owner decision 2026-12-02): a version whose tune rule pins
// nothing gets a closing look, passed false with the tune numbers, without
// reading confirmation data, so the measuring window can close.
#[tokio::test]
async fn an_unpinned_version_records_a_closing_look() {
    let pool = pool().await;
    let tune: Vec<VersionItem> = (0..60)
        .map(|i| scored(&format!("t-{}", i / 10), true, true, None))
        .collect();
    let report = confirm_version(&pool, &tune, &set(&[]), 0.35, look_key(1), "look-1", at(60))
        .await
        .unwrap();
    assert!(matches!(report.tune, TuneResult::Unpinned { .. }));
    assert!(report.closing);
    let look = looked(&report.outcome).unwrap();
    assert!(!look.passed && !look.beats_baselines);
    assert_eq!(
        (
            look.confirm_runs,
            look.confirm_positives,
            look.misses,
            look.settled
        ),
        (0, 60, 60, 0)
    );
    assert!((look.wrong_settle_upper - 1.0).abs() < f64::EPSILON);
    assert!(look.recall_boot_lower.abs() < f64::EPSILON);
    assert!(look.skip_share_lower.abs() < f64::EPSILON);
    assert_eq!(look.tune_runs, 6);
    assert!(jev_confirm_look::find(&pool, &look_key(1))
        .await
        .unwrap()
        .is_some());
}

// 074 T016 review findings 1-2: the tune set is the mark's run list, so a run
// is on the same side for both versions even when one version lacks its
// latest claim, and a run stored after the mark is a confirmation run.
#[test]
fn both_versions_split_runs_by_the_marks_run_list() {
    let tune_runs = ["r1".to_string(), "r2".to_string()];
    let v1 = [
        run_items("r1", 0, 1, 1),
        run_items("r2", 5, 1, 0),
        run_items("r2", 15, 1, 0),
        run_items("r3", 1, 1, 1),
    ]
    .concat();
    let v2 = [
        run_items("r1", 0, 1, 1),
        run_items("r2", 5, 1, 0),
        run_items("r3", 1, 1, 1),
    ]
    .concat();
    let runs = |side: &[VersionItem]| side.iter().map(|v| v.item.run.clone()).collect::<Vec<_>>();
    let (t1, c1) = split_at_mark(&v1, &tune_runs);
    let (t2, c2) = split_at_mark(&v2, &tune_runs);
    assert_eq!(runs(&t1), ["r1", "r2", "r2"]);
    assert_eq!(runs(&t2), ["r1", "r2"]);
    assert_eq!(runs(&c1), ["r3"]);
    assert_eq!(runs(&c2), ["r3"]);
}

// 074 T016 review finding 2: 'closing' is read from the stored look, so a
// rerun with a pinned tune result still reports an earlier closing look.
#[tokio::test]
async fn closing_is_read_from_the_stored_look() {
    let pool = pool().await;
    let unpinned: Vec<VersionItem> = (0..60)
        .map(|i| scored(&format!("t-{}", i / 10), true, true, None))
        .collect();
    let first = confirm_version(
        &pool,
        &unpinned,
        &set(&[]),
        0.35,
        look_key(1),
        "look-1",
        at(60),
    )
    .await
    .unwrap();
    assert!(first.closing);
    let pinned = scored_set("t", 60, 40, None);
    let confirm = scored_set("c", 60, 140, None);
    let again = confirm_version(
        &pool,
        &pinned,
        &set(&confirm),
        0.35,
        look_key(1),
        "look-2",
        at(61),
    )
    .await
    .unwrap();
    assert!(matches!(again.outcome, ConfirmOutcome::AlreadyLooked(_)));
    assert!(again.closing);
    assert!(again.by_depth.is_empty(), "a closing look has no breakdown");
}

/// `items` marked as question version `version`.
fn as_version(items: Vec<VersionItem>, version: u32) -> Vec<VersionItem> {
    items
        .into_iter()
        .map(|v| VersionItem {
            question_version: version,
            ..v
        })
        .collect()
}

// 074 T016 review finding 4: only question versions 1 and 2 have items, each
// item records its version, and confirm_version refuses, before writing, a
// key whose label-pass version is not 1 or whose question version differs
// from its items' (a 1/2 swap included).
#[tokio::test]
async fn versions_and_keys_must_match_before_anything_is_written() {
    let rows = vec![answered_row("a", "run-1", 0.9, Some(0.4), label(2, 2))];
    let labeled = label_rows(&rows, JEV, ENSEMBLE);
    let depths: HashMap<String, Depth> = HashMap::new();
    assert!(version_items(&labeled, &rows, JEV, 3, &depths).is_err());
    let (v2, _) = version_items(&labeled, &rows, JEV, 2, &depths).unwrap();
    assert!(v2.iter().all(|v| v.question_version == 2));
    let pool = pool().await;
    let tune = scored_set("t", 60, 40, None);
    let confirm = scored_set("c", 60, 140, None);
    let swapped = confirm_version(
        &pool,
        &tune,
        &set(&confirm),
        0.35,
        look_key(2),
        "look-1",
        at(60),
    )
    .await;
    assert!(matches!(
        swapped,
        Err(crate::error::AppError::InvalidInput(_))
    ));
    let mut old_labels = look_key(1);
    old_labels.label_pass_version = 0;
    let wrong = confirm_version(
        &pool,
        &tune,
        &set(&confirm),
        0.35,
        old_labels.clone(),
        "look-2",
        at(61),
    )
    .await;
    assert!(matches!(
        wrong,
        Err(crate::error::AppError::InvalidInput(_))
    ));
    assert_eq!(
        jev_confirm_look::find(&pool, &look_key(2)).await.unwrap(),
        None
    );
    assert_eq!(
        jev_confirm_look::find(&pool, &old_labels).await.unwrap(),
        None
    );
}

/// A confirmation set counting exactly the runs its items come from.
fn set(items: &[VersionItem]) -> ConfirmSet<'_> {
    let runs: std::collections::BTreeSet<&str> =
        items.iter().map(|v| v.item.run.as_str()).collect();
    ConfirmSet {
        items,
        runs: u32::try_from(runs.len()).unwrap(),
    }
}

// 074 T016 review finding 5: runs where every claim was left out still count
// in the runs-left estimate, before the tune set is fixed and below the gate.
#[tokio::test]
async fn runs_with_only_left_out_claims_count_in_the_estimate() {
    let v = run_items("r1", 0, 40, 30);
    let runs = ["r1".to_string(), "r2".to_string()];
    let progress = Progress {
        positives: 30,
        needed: 29,
        runs_counted: 2,
        runs_left: Some(2),
    };
    assert_eq!(
        fix_tune_set(&v, &v, &runs),
        TuneSet::Short {
            progress: [progress, progress]
        }
    );
    let pool = pool().await;
    let tune = scored_set("t", 60, 40, None);
    let confirm = scored_set("c", 30, 0, None);
    let measured = confirm_version(
        &pool,
        &tune,
        &set(&confirm),
        0.35,
        look_key(1),
        "look-1",
        at(60),
    )
    .await
    .unwrap();
    assert_eq!(measured.runs_left, Some(3));
    let with_empty_runs = ConfirmSet {
        items: &confirm,
        runs: 6,
    };
    let counted = confirm_version(
        &pool,
        &tune,
        &with_empty_runs,
        0.35,
        look_key(1),
        "look-2",
        at(61),
    )
    .await
    .unwrap();
    assert_eq!(counted.runs_left, Some(6));
}

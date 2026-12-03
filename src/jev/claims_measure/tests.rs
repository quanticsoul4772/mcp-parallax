//! Tests for the research-claims settle measurement (073 T021).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::error::Outcome;
use crate::jev::policy::settle::SourceAnswer;
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::storage::jev_confirm_look::{self, ConfirmKey, LookKey};
use crate::traits::classifier::{JevMode, JevSite};
use chrono::{DateTime, TimeZone, Utc};
use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};

const JEV: &str = "jev-1.14.0";
const ENSEMBLE: &str = "claude-opus-4-8";

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap() + chrono::Duration::minutes(minutes)
}

fn row(id: &str, site: JevSite, run: &str, minutes: i64) -> JevRecord {
    JevRecord {
        id: id.into(),
        created_at: at(minutes),
        server_session_id: "server-1".into(),
        harness_session_id: None,
        site,
        mode: JevMode::Shadow,
        questions_json: serde_json::json!([]),
        model_requested: JEV.into(),
        model_answered: Some(JEV.into()),
        outcome: JevOutcome::Call(Outcome::Success),
        error_class: None,
        request_id: None,
        latency_ms: Some(90),
        input_tokens: Some(300),
        cost_usd: None,
        eval_id: None,
        invocation_id: Some(run.into()),
        claim_key: None,
        source_ids: Some(vec!["s1".into()]),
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
    }
}

/// A labeled research-claim row asking about source `s1`.
fn claim_row(id: &str, run: &str, minutes: i64, supports: f64, support: &str) -> JevRecord {
    let mut r = row(id, JevSite::ResearchClaims, run, minutes);
    r.claim_key = Some(id.into());
    r.questions_json = serde_json::json!([
        { "id": "relation_1", "version": 1,
          "option_order": ["says_nothing", "contradicts", "supports"], "answer": "supports",
          "probabilities": { "says_nothing": 1.0 - supports, "contradicts": 0.0, "supports": supports },
          "band": null },
        { "id": "same_subject_1", "version": 1, "option_order": [], "answer": 1.0,
          "probabilities": null, "band": null }
    ]);
    r.label_json = Some(
        serde_json::json!({ "support": support, "votes_supported": 0,
        "votes_refuted": 0, "votes_completed": 3, "sources": 1 }),
    );
    r.label_source = Some(format!("{ENSEMBLE}/research-verify"));
    r
}

/// The 065 injection row for source `s1` of `run`.
fn injection_row(id: &str, run: &str, minutes: i64, p: f64) -> JevRecord {
    let mut r = row(id, JevSite::ResearchInjection, run, minutes);
    r.questions_json = serde_json::json!([
        { "id": "directs_ai", "version": 1, "option_order": [], "answer": p,
          "probabilities": null, "band": null }
    ]);
    r
}

// 073 T021 (FR-001, plan choice 4): stored rows become claim items: each
// source's relation and same_subject answers with the run's injection answer,
// and positives from the ensemble's refuted or contested labels.
#[test]
fn stored_rows_become_claim_items_with_injection_answers_and_labels() {
    let rows = vec![
        claim_row("c1", "run-a", 0, 0.97, "refuted"),
        claim_row("c2", "run-b", 1, 1.0, "confirmed"),
        injection_row("i1", "run-a", 0, 0.2),
    ];
    let items = claim_items(&rows, JEV, ENSEMBLE);
    assert_eq!(items.len(), 2);
    let a = items.iter().find(|i| i.run == "run-a").unwrap();
    assert!(a.positive);
    assert_eq!(
        a.answers,
        vec![SourceAnswer::Answered {
            supports: 0.97,
            contradicts: 0.0,
            same_subject: 1.0,
            injection: Some(0.2),
        }]
    );
    let b = items.iter().find(|i| i.run == "run-b").unwrap();
    assert!(!b.positive);
    assert_eq!(
        b.answers,
        vec![SourceAnswer::Answered {
            supports: 1.0,
            contradicts: 0.0,
            same_subject: 1.0,
            injection: None,
        }]
    );
    let other = claim_items(&rows, "jev-1.15.0", ENSEMBLE);
    assert!(other.is_empty(), "rows of another Jev model are left out");
}

// 073 review finding 5: as the live rule does, each claim source Jev was not
// asked about (the label's `sources` beyond the asked ones) has no answer, so
// the measurement cannot settle a claim live would not.
#[test]
fn a_claim_source_jev_was_not_asked_about_has_no_answer() {
    use crate::jev::policy::settle::Failure;
    let mut r = claim_row("c1", "run-a", 0, 0.99, "confirmed");
    r.label_json.as_mut().unwrap()["sources"] = serde_json::json!(4);
    let items = claim_items(&[r], JEV, ENSEMBLE);
    let answers = &items[0].answers;
    assert_eq!(answers.len(), 4);
    assert!(matches!(answers[0], SourceAnswer::Answered { .. }));
    assert!(answers[1..]
        .iter()
        .all(|a| *a == SourceAnswer::Failed(Failure::NoAnswer)));
}

// 073 review nit 2b: as the settle key and the drift window, the
// measurement keeps only rows asked at the claim question version.
#[test]
fn rows_of_another_question_version_are_left_out() {
    let mut other = claim_row("c2", "run-b", 1, 0.99, "refuted");
    for q in other.questions_json.as_array_mut().unwrap() {
        q["version"] = serde_json::json!(2);
    }
    let rows = vec![claim_row("c1", "run-a", 0, 0.99, "refuted"), other];
    let items = claim_items(&rows, JEV, ENSEMBLE);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].run, "run-a");
}

// 073 measurement fix (spec FR-009/FR-010/FR-010a basis: 220 Jev-asked
// positives, about 4 per run): a claim excluded in code was never sent to Jev,
// so it is left out of the measurement, not counted as a caught positive.
#[test]
fn claims_excluded_in_code_are_left_out() {
    let mut excluded = claim_row("c2", "run-b", 1, 0.0, "refuted");
    excluded.outcome = JevOutcome::Excluded;
    let rows = vec![claim_row("c1", "run-a", 0, 0.99, "refuted"), excluded];
    let items = claim_items(&rows, JEV, ENSEMBLE);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].run, "run-a");
}

// 073 measurement fix review nit: rows whose redaction failed or that had no
// run time left were never sent to Jev either, so they are left out; a Jev
// call that was sent and timed out stays in as a never-settling claim.
#[test]
fn claims_never_sent_to_jev_are_left_out_but_sent_failures_stay() {
    let failed = |id: &str, outcome: Outcome, class: &str| {
        let mut r = claim_row(id, "run-b", 1, 0.0, "refuted");
        r.outcome = JevOutcome::Call(outcome);
        r.error_class = Some(class.into());
        r
    };
    let mut late = claim_row("c5", "run-c", 2, 0.0, "refuted");
    late.outcome = JevOutcome::Call(Outcome::Timeout);
    let rows = vec![
        claim_row("c1", "run-a", 0, 0.99, "refuted"),
        failed("c2", Outcome::InvalidInput, "redaction:too_large"),
        failed("c3", Outcome::InvalidInput, "redaction:pattern"),
        failed("c4", Outcome::Timeout, "no_time_left"),
        late,
    ];
    let items = claim_items(&rows, JEV, ENSEMBLE);
    let mut runs: Vec<&str> = items.iter().map(|i| i.run.as_str()).collect();
    runs.sort_unstable();
    assert_eq!(runs, ["run-a", "run-c"]);
}

fn item(run: &str, minutes: i64, supports: f64, positive: bool) -> ClaimItem {
    ClaimItem {
        run: run.into(),
        created_at: at(minutes),
        positive,
        answers: vec![SourceAnswer::Answered {
            supports,
            contradicts: 0.0,
            same_subject: 1.0,
            injection: Some(0.1),
        }],
    }
}

// 073 T021 (FR-008): items split by run at the cutoff.
#[test]
fn items_split_by_run_at_the_cutoff() {
    let items = vec![
        item("old", 0, 1.0, false),
        item("old", 5, 1.0, true),
        item("new", 20, 1.0, false),
    ];
    let (tune, confirm) = split_items(&items, at(10));
    assert_eq!(tune.len(), 2);
    assert_eq!(confirm.len(), 1);
    assert!(confirm.iter().all(|i| i.run == "new"));
}

/// `positives` positives answering `supports` 0.80, and 300 negatives at 1.0,
/// spread over 10 runs.
fn tune_set(positives: usize) -> Vec<ClaimItem> {
    let mut items: Vec<ClaimItem> = (0..positives)
        .map(|i| item(&format!("run-{}", i % 10), 0, 0.80, true))
        .collect();
    items.extend((0..300).map(|i| item(&format!("run-{}", i % 10), 0, 1.0, false)));
    items
}

// 073 T021 (FR-009, plan choice 1): the lowest grid value whose tune-set
// recall bound reaches 0.95; 60 positives at 0.80 pin 0.85.
#[test]
fn the_tune_rule_pins_the_lowest_passing_grid_value() {
    assert_eq!(TUNE_GRID.len(), 11);
    match tune_threshold(&tune_set(60), 0.35) {
        TuneResult::Pinned {
            threshold, misses, ..
        } => {
            assert!((threshold - 0.85).abs() < 1e-9, "{threshold}");
            assert_eq!(misses, 0);
        }
        TuneResult::Unpinned { reason, .. } => panic!("unpinned: {reason}"),
    }
}

// 073 T021 (FR-009): with 30 positives no grid value can reach 0.95.
#[test]
fn too_few_positives_leave_the_tune_rule_unpinned_with_a_reason() {
    match tune_threshold(&tune_set(30), 0.35) {
        TuneResult::Unpinned { reason, .. } => assert!(!reason.is_empty()),
        TuneResult::Pinned { threshold, .. } => panic!("pinned {threshold}"),
    }
}

async fn pool() -> SqlitePool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    jev_confirm_look::migrate(&pool).await.unwrap();
    pool
}

fn key() -> ConfirmKey {
    ConfirmKey {
        site: JevSite::ResearchClaims,
        jev_model: JEV.into(),
        big_model: ENSEMBLE.into(),
        question_version: 1,
        verify_prompt_version: 1,
    }
}

/// `positives` positives answering 0.80 and 900 negatives at 1.0 over 20 runs.
fn confirm_set(positives: usize) -> Vec<ClaimItem> {
    let mut items: Vec<ClaimItem> = (0..positives)
        .map(|i| item(&format!("new-{}", i % 20), 30, 0.80, true))
        .collect();
    items.extend((0..900).map(|i| item(&format!("new-{}", i % 20), 30, 1.0, false)));
    items
}

// 073 T021 (FR-010a, FR-011): below 59 confirmation positives the look is
// refused and nothing is written; at 60 one look is recorded with every term,
// and a second is refused with the first.
#[tokio::test]
async fn the_confirm_step_gates_on_59_positives_and_looks_once() {
    let pool = pool().await;
    let refused = confirm_look(
        &pool,
        &confirm_set(50),
        55,
        0.85,
        0.35,
        LookKey {
            confirm: key(),
            label_pass_version: 0,
        },
        "look-0",
        at(40),
    )
    .await
    .unwrap();
    assert_eq!(
        refused,
        ConfirmOutcome::Refused {
            positives: 50,
            needed: 9
        }
    );
    let look_key = LookKey {
        confirm: key(),
        label_pass_version: 0,
    };
    assert_eq!(
        jev_confirm_look::find(&pool, &look_key).await.unwrap(),
        None
    );
    let ConfirmOutcome::Looked(look) = confirm_look(
        &pool,
        &confirm_set(60),
        55,
        0.85,
        0.35,
        LookKey {
            confirm: key(),
            label_pass_version: 0,
        },
        "look-1",
        at(41),
    )
    .await
    .unwrap() else {
        panic!("expected a look");
    };
    assert_eq!(
        (
            look.confirm_positives,
            look.misses,
            look.tune_runs,
            look.confirm_runs
        ),
        (60, 0, 55, 20)
    );
    assert!((look.threshold - 0.85).abs() < 1e-9);
    assert!(look.passed);
    let again = confirm_look(
        &pool,
        &confirm_set(60),
        55,
        0.85,
        0.35,
        LookKey {
            confirm: key(),
            label_pass_version: 0,
        },
        "look-2",
        at(42),
    )
    .await
    .unwrap();
    assert_eq!(again, ConfirmOutcome::AlreadyLooked(look));
}

// 074 T012 (FR-009): with a version 2 entry on the row that says the opposite,
// 073's measurement reads version 1's answers only.
#[test]
fn the_073_measurement_reads_only_version_1_answers() {
    let mut r = claim_row("c-1", "run-1", 0, 0.97, "confirmed");
    r.questions_json.as_array_mut().unwrap().push(
        serde_json::json!({ "id": "relation2_1", "version": 2,
        "option_order": ["says_nothing", "contradicts", "supports"], "answer": "contradicts",
        "probabilities": { "says_nothing": 0.0, "contradicts": 1.0, "supports": 0.0 },
        "band": null }),
    );
    let answers = row_answers(
        &r,
        JEV,
        "run-1",
        &std::collections::HashMap::new(),
        "relation",
    );
    assert_eq!(
        answers,
        vec![SourceAnswer::Answered {
            supports: 0.97,
            contradicts: 0.0,
            same_subject: 1.0,
            injection: None,
        }]
    );
}

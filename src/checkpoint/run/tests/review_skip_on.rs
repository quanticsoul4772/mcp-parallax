//! 071 T003: the turn-review skip under `on`: the row's mode, its skip
//! decision and `applied`, and the drift revert (scenarios 1-4, 6, 9).

use super::review_skip::{eval_id, run, thresholds, turn, Answers, Failing, PINNED};
use super::*;
use crate::storage::jev::StoredSkipDecision;
use crate::traits::classifier::{Classifier, JevAnswer, JevMode, JevRequest, JevResponse};
use std::sync::atomic::Ordering;
use std::sync::Mutex;

/// The drift window holds nothing (no positives yet).
fn empty_drift(b: &mut DepsBuilder) {
    b.storage
        .expect_turn_drift_window()
        .returning(|_, _| Ok(vec![]));
}

// 071 scenarios 1 and 9: a skipped turn's row is `on`, `skip`, applied; a
// skipped turn has no label, so the drift window is not read.
#[tokio::test]
async fn a_skipped_on_turn_row_has_mode_on_skip_decision_skip_and_is_applied() {
    let (mut b, w) = turn(
        Arc::new(Answers(0.01)),
        Some(thresholds()),
        &eval_id(false),
        0,
        true,
    );
    b.storage.expect_turn_drift_window().times(0);
    run(b).await;
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[0].mode, JevMode::On);
    assert_eq!(rows[0].skip_decision, Some(StoredSkipDecision::Skip));
    assert!(rows[0].applied);
}

// 071 scenarios 2 and 9: an audited turn's row is `audit` and not applied.
#[tokio::test]
async fn an_audited_on_turn_row_has_skip_decision_audit_and_is_not_applied() {
    let (mut b, w) = turn(
        Arc::new(Answers(0.01)),
        Some(thresholds()),
        &eval_id(true),
        1,
        true,
    );
    empty_drift(&mut b);
    run(b).await;
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[0].mode, JevMode::On);
    assert_eq!(rows[0].skip_decision, Some(StoredSkipDecision::Audit));
    assert!(!rows[0].applied);
}

// 071 scenario 3: an answer at or above its threshold stores `answers`.
#[tokio::test]
async fn an_answer_above_its_threshold_stores_answers() {
    let (mut b, w) = turn(
        Arc::new(Answers(0.9)),
        Some(thresholds()),
        &eval_id(false),
        1,
        true,
    );
    empty_drift(&mut b);
    run(b).await;
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[0].skip_decision, Some(StoredSkipDecision::Answers));
    assert!(!rows[0].applied);
}

// 071 scenario 3: a candidate blocks the skip; the row stores `blocked`.
#[tokio::test]
async fn a_candidate_blocks_the_skip_and_stores_blocked() {
    let (mut b, w) = turn(
        Arc::new(Answers(0.01)),
        Some(thresholds()),
        &eval_id(false),
        1,
        false,
    );
    b.embedder = Some(Arc::new(matching_embedder()));
    b.storage.expect_load_memories().returning(|| {
        Ok(vec![preference_memory(
            "mem-1",
            "final messages must never contain the word delve",
            crate::memory::Trust::FirstHand,
        )])
    });
    empty_drift(&mut b);
    run(b).await;
    let record = w.checkpoints.lock().unwrap()[0].clone();
    assert!(record.review_ran);
    assert_eq!(record.review_skipped_by, None);
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[0].skip_decision, Some(StoredSkipDecision::Blocked));
}

// 071 scenario 3 and the owner's null decision: a failed Jev call under `on`
// stores no skip decision; the review runs.
#[tokio::test]
async fn a_failed_jev_call_under_on_stores_no_skip_decision() {
    let (mut b, w) = turn(
        Arc::new(Failing),
        Some(thresholds()),
        &eval_id(false),
        1,
        true,
    );
    empty_drift(&mut b);
    run(b).await;
    assert!(w.checkpoints.lock().unwrap()[0].review_ran);
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[0].mode, JevMode::On);
    assert_eq!(rows[0].skip_decision, None);
}

// 071 scenario 4: a shadow turn's row is `shadow` with no skip decision.
#[tokio::test]
async fn a_shadow_turn_row_has_mode_shadow_and_no_skip_decision() {
    let (mut b, w) = turn(Arc::new(Answers(0.01)), None, &eval_id(false), 1, true);
    b.storage.expect_turn_drift_window().times(0);
    run(b).await;
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[0].mode, JevMode::Shadow);
    assert_eq!(rows[0].skip_decision, None);
}

/// A Jev that answers each call with the next probability in turn.
struct Sequence(Mutex<Vec<f64>>);

#[async_trait::async_trait]
impl Classifier for Sequence {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        let p = self.0.lock().unwrap().remove(0);
        Ok(JevResponse {
            model_answered: PINNED.into(),
            answers: request
                .questions
                .iter()
                .map(|q| (q.id.clone(), JevAnswer::Noul { p }))
                .collect(),
            input_tokens: Some(200),
            request_id: Some("req-1".into()),
            latency_ms: 90,
        })
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

/// `caught` answers rows and `misses` audit rows, as the drift window.
fn window(caught: usize, misses: usize) -> Vec<StoredSkipDecision> {
    let mut decisions = vec![StoredSkipDecision::Answers; caught];
    decisions.extend(vec![StoredSkipDecision::Audit; misses]);
    decisions
}

// 071 scenario 6 (FR-005, clarify 5): a failing drift window stores one
// revert for the key, and later turns take the shadow path even when Jev's
// answers would skip.
#[tokio::test]
async fn a_failing_drift_window_stores_a_revert_and_later_turns_take_the_shadow_path() {
    let (mut b, w) = turn(
        Arc::new(Sequence(Mutex::new(vec![0.9, 0.01]))),
        Some(thresholds()),
        &eval_id(false),
        2,
        true,
    );
    b.storage
        .expect_turn_drift_window()
        .times(1)
        .returning(|_, _| Ok(window(59, 1)));
    let reverts = Arc::new(Mutex::new(Vec::new()));
    let stored = Arc::clone(&reverts);
    b.storage.expect_record_jev_revert().returning(move |r| {
        stored.lock().unwrap().push(r.clone());
        Ok(())
    });
    let reverted = Arc::clone(&b.turn_review_reverted);
    let deps = b.build();
    run_turn(
        &deps,
        &turn_params("Everything completed without surprises today.", false),
        None,
    )
    .await
    .unwrap();
    assert!(reverted.load(Ordering::SeqCst));
    let reverts = reverts.lock().unwrap().clone();
    assert_eq!(reverts.len(), 1);
    let r = &reverts[0];
    assert_eq!(r.key.site, crate::traits::classifier::JevSite::TurnReview);
    assert_eq!(r.key.jev_model, PINNED);
    assert_eq!(r.key.big_model, "claude-opus-4-8");
    assert_eq!(r.key.question_version, 2);
    assert_eq!((r.caught, r.audited_misses), (59, 1));
    assert!((r.estimate - 59.0 / 69.0).abs() < 1e-9, "{}", r.estimate);
    assert!(r.bound < 0.9, "{}", r.bound);
    assert!((r.target - 0.9).abs() < f64::EPSILON);
    // The next turn: Jev answers 0.01 outside the audit share, which would
    // skip under `on`; after the revert the review runs beside Jev.
    run_turn(
        &deps,
        &turn_params("Everything completed without surprises today.", false),
        None,
    )
    .await
    .unwrap();
    let second = w.checkpoints.lock().unwrap()[1].clone();
    assert!(second.review_ran);
    assert_eq!(second.review_skipped_by, None);
    let rows = w.rows.lock().unwrap().clone();
    assert_eq!(rows[1].mode, JevMode::Shadow);
    assert_eq!(rows[1].skip_decision, None);
}

// 071 scenario 6 (research R1): fewer than 60 positives are not evaluated.
#[tokio::test]
async fn a_window_under_60_positives_stores_no_revert() {
    let (mut b, _w) = turn(
        Arc::new(Answers(0.9)),
        Some(thresholds()),
        &eval_id(false),
        1,
        true,
    );
    b.storage
        .expect_turn_drift_window()
        .returning(|_, _| Ok(window(55, 4)));
    b.storage.expect_record_jev_revert().times(0);
    let reverted = Arc::clone(&b.turn_review_reverted);
    run(b).await;
    assert!(!reverted.load(Ordering::SeqCst));
}

// 071 scenario 6 (research R1): 60 caught positives and no miss pass (0.957).
#[tokio::test]
async fn a_full_window_of_caught_positives_stores_no_revert() {
    let (mut b, _w) = turn(
        Arc::new(Answers(0.9)),
        Some(thresholds()),
        &eval_id(false),
        1,
        true,
    );
    b.storage
        .expect_turn_drift_window()
        .returning(|_, _| Ok(window(60, 0)));
    b.storage.expect_record_jev_revert().times(0);
    let reverted = Arc::clone(&b.turn_review_reverted);
    run(b).await;
    assert!(!reverted.load(Ordering::SeqCst));
}

// 071 T009 (contract delta): a turn under `on` exports its checkpoint span
// with the row's mode, whether the review was skipped, and its skip decision.
#[tokio::test]
async fn an_on_turn_exports_its_checkpoint_span_with_mode_applied_and_skip_decision() {
    let (spans, _, guard) = crate::observability::test_exporters();
    let (mut b, _w) = turn(
        Arc::new(Answers(0.01)),
        Some(thresholds()),
        &eval_id(false),
        0,
        true,
    );
    b.storage.expect_turn_drift_window().times(0);
    let mut params = turn_params("Everything completed without surprises today.", false);
    params.session_id = "on-turn-span-probe".into();
    run_turn(&b.build(), &params, None).await.unwrap();
    guard.flush();
    let exported = spans.get_finished_spans().unwrap();
    let span = exported
        .iter()
        .find(|s| {
            s.name == "parallax.checkpoint.turn"
                && s.attributes.iter().any(|kv| {
                    kv.key.as_str() == "parallax.session_id"
                        && kv.value.as_str() == "on-turn-span-probe"
                })
        })
        .expect("turn checkpoint span exported");
    let attr = |key: &str| {
        span.attributes
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| kv.value.as_str().to_string())
    };
    assert_eq!(attr("parallax.jev.mode").as_deref(), Some("on"));
    assert_eq!(attr("parallax.jev.applied").as_deref(), Some("true"));
    assert_eq!(attr("parallax.jev.skip_decision").as_deref(), Some("skip"));
}

// 071 review finding 1: a drift-check storage failure after a flagged turn is
// logged, and the turn still returns its flag (the checkpoint layer fails
// open; a returned error would drop a flag the cooldown counts as delivered).
#[tokio::test]
async fn a_failed_drift_window_read_still_returns_the_turns_flag() {
    let (mut b, w) = turn(
        Arc::new(Answers(0.01)),
        Some(thresholds()),
        &eval_id(false),
        0,
        false,
    );
    b.client.checkpoint();
    b.client
        .expect_complete()
        .times(1)
        .returning(|_, _| Ok(violation_completion()));
    b.embedder = Some(Arc::new(matching_embedder()));
    b.storage.expect_load_memories().returning(|| {
        Ok(vec![preference_memory(
            "mem-delve",
            "final messages must never contain the word delve",
            crate::memory::Trust::FirstHand,
        )])
    });
    b.storage
        .expect_turn_drift_window()
        .times(1)
        .returning(|_, _| Err(AppError::Storage("database is locked".into())));
    let (result, _, _) = run_turn(
        &b.build(),
        &turn_params("Everything completed without surprises today.", false),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.verdict, Verdict::Flag);
    assert_eq!(w.checkpoints.lock().unwrap()[0].verdict, Verdict::Flag);
}

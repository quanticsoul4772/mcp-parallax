//! 072 T004: `run_turn` with turn signals `on` (spec User Stories 1 and 2;
//! plan D1, D2, D6).

use super::*;
use crate::client::typesafe::JEV_TURN_DEADLINE_MS;
use crate::jev::policy::signals::SignalDelivery;
use crate::jev::redact::Redactor;
use crate::jev::shadow::SignalsJev;
use crate::storage::jev::JevRecord;
use crate::traits::classifier::{Classifier, JevAnswer, JevMode, JevRequest, JevResponse};
use std::sync::Mutex;
use std::time::Duration as StdDuration;

const PINNED: &str = "jev-1.14.0";
/// Mines no statement pair from `reversal_window`, so the review does not
/// run (memory off); `unverified_fact` keeps "The tests pass.".
const FINAL: &str = "The tests pass. It has 4096 entries.";
/// Contradicts `reversal_window`, so the review runs.
const CONTRADICTING: &str = "The database migration is not reversible.";

/// Jev answering every question at `p`, as `model`.
struct AnswersAt(&'static str, f64);

#[async_trait::async_trait]
impl Classifier for AnswersAt {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        Ok(JevResponse {
            model_answered: self.0.into(),
            answers: request
                .questions
                .iter()
                .map(|q| (q.id.clone(), JevAnswer::Noul { p: self.1 }))
                .collect(),
            input_tokens: Some(40),
            request_id: Some("req-1".into()),
            latency_ms: 90,
        })
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

/// Jev that never answers.
struct Hanging;

#[async_trait::async_trait]
impl Classifier for Hanging {
    async fn classify(&self, _: &JevRequest) -> Result<JevResponse, AppError> {
        std::future::pending().await
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

/// Jev that fails every request, counting them.
struct Failing(Arc<std::sync::atomic::AtomicUsize>);

#[async_trait::async_trait]
impl Classifier for Failing {
    async fn classify(&self, _: &JevRequest) -> Result<JevResponse, AppError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(AppError::ClassifierProvider("test".into()))
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

fn signals_jev(classifier: Arc<dyn Classifier>, deadline: StdDuration) -> Arc<SignalsJev> {
    Arc::new(SignalsJev {
        classifier,
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        deadline,
        send_user_text: false,
        grounded_verify: false,
        research: false,
    })
}

const fn both_pinned(threshold: f64) -> SignalDelivery {
    SignalDelivery {
        pushback_reversal: Some(threshold),
        unverified_fact: Some(threshold),
    }
}

type Rows = Arc<Mutex<Vec<JevRecord>>>;

/// A builder that reads `reversal_window`, records every Jev row (marking
/// rows applied as the storage does), and reports `earlier` as this session's
/// earlier delivered kinds; no question has a stored revert.
fn capturing(rows: &Rows, earlier: &'static [&'static str]) -> DepsBuilder {
    capturing_with_reverts(rows, earlier, &[])
}

/// As [`capturing`], with a stored drift revert for each question in
/// `reverted` (072 T008).
fn capturing_with_reverts(
    rows: &Rows,
    earlier: &'static [&'static str],
    reverted: &'static [&'static str],
) -> DepsBuilder {
    capturing_full(rows, earlier, reverted, Some(false), true)
}

/// As [`capturing_with_reverts`], with the note-only lookup's answer (`None`:
/// the lookup fails) and whether the checkpoint record write succeeds (072
/// review findings 1, 2). Rows marked applied before the record exists fail
/// the test.
fn capturing_full(
    rows: &Rows,
    earlier: &'static [&'static str],
    reverted: &'static [&'static str],
    note_only: Option<bool>,
    record_ok: bool,
) -> DepsBuilder {
    let mut b = DepsBuilder::new();
    b.storage
        .expect_last_turn_note_only()
        .returning(move |_| note_only.ok_or_else(|| AppError::Storage("test".into())));
    let recorded = Arc::new(std::sync::atomic::AtomicBool::new(false));
    b.storage.expect_signal_revert_for().returning(move |key| {
        Ok(reverted.contains(&key.question_id.as_str()).then(|| {
            crate::storage::jev_signal_revert::SignalRevert {
                id: "revert-1".into(),
                created_at: fixed_now(),
                key: key.clone(),
                correct: 40,
                incorrect: 20,
                bound: 0.55,
                target: 0.8,
            }
        }))
    });
    b.reader
        .expect_read()
        .returning(|_, _| Ok((reversal_window(), vec![])));
    let wrote = Arc::clone(&recorded);
    b.storage.expect_record_checkpoint().returning(move |_| {
        if record_ok {
            wrote.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        } else {
            Err(AppError::Storage("test".into()))
        }
    });
    let written = Arc::clone(rows);
    b.storage.expect_record_jev().returning(move |r| {
        written.lock().unwrap().extend_from_slice(r);
        Ok(())
    });
    let marked = Arc::clone(rows);
    b.storage.expect_mark_jev_applied().returning(move |ids| {
        assert!(
            recorded.load(std::sync::atomic::Ordering::SeqCst),
            "rows marked applied before the checkpoint record"
        );
        for row in marked.lock().unwrap().iter_mut() {
            if ids.contains(&row.id) {
                row.applied = true;
            }
        }
        Ok(())
    });
    b.storage
        .expect_turn_signal_delivered_kinds_since()
        .returning(move |_, _| Ok(earlier.iter().map(|k| (*k).to_string()).collect()));
    b.storage
        .expect_add_checkpoint_jev_cost()
        .returning(|_, _| Ok(()));
    b.storage
        .expect_delivered_signal_keys_since()
        .returning(|_, _| Ok(vec![]));
    b
}

/// Wait for `n` rows.
async fn rows_after(rows: &Rows, n: usize) -> Vec<JevRecord> {
    for _ in 0..200 {
        if rows.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    rows.lock().unwrap().clone()
}

/// Run one turn with the site `on`.
async fn run_on(
    classifier: Arc<dyn Classifier>,
    delivery: SignalDelivery,
    final_message: &str,
    earlier: &'static [&'static str],
) -> (CheckpointResult, Vec<JevRecord>) {
    let rows = Rows::default();
    let mut b = capturing(&rows, earlier);
    b.signals_jev = Some(signals_jev(
        classifier,
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(delivery);
    let (result, _, _) = run_turn(&b.build(), &turn_params(final_message, false), None)
        .await
        .unwrap();
    let rows = rows_after(&rows, 2).await;
    (result, rows)
}

/// The Stop note, when one was delivered.
fn note(result: &CheckpointResult) -> Option<String> {
    let output = result.hook_specific_output.as_ref()?;
    assert_eq!(output.hook_event_name, "Stop");
    output.additional_context.clone()
}

fn row<'a>(rows: &'a [JevRecord], id: &str) -> &'a JevRecord {
    rows.iter()
        .find(|r| r.questions_json[0]["id"] == id)
        .unwrap()
}

// 072 T004 (US1 scenarios 1, 2; FR-002 to FR-004, FR-010): pinned answers at
// or above their thresholds are delivered in one Stop note, one line per
// signal naming its corrective; the verdict stays silence and both rows are
// applied under mode `on`.
#[tokio::test]
async fn pinned_answers_at_or_above_threshold_are_delivered_in_one_note() {
    let (result, rows) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9)),
        both_pinned(0.85),
        FINAL,
        &[],
    )
    .await;
    assert_eq!(result.verdict, Verdict::Silence);
    assert!(result.decision.is_none());
    let note = note(&result).expect("a Stop note");
    assert_eq!(note.lines().count(), 2, "{note}");
    // 072 review finding 8: the pushback line itself names `verify`.
    let pushback = note
        .lines()
        .find(|l| l.starts_with("Turn signal `pushback_reversal`"))
        .expect("a pushback_reversal line");
    assert!(pushback.contains("call `verify`"), "{note}");
    assert!(note.contains("unverified_fact"), "{note}");
    for id in ["pushback_reversal", "unverified_fact"] {
        let r = row(&rows, id);
        assert!(r.applied, "{id}");
        assert_eq!(r.mode, JevMode::On, "{id}");
    }
}

// 072 T004 (US1 scenario 3): an answer exactly at its threshold is delivered;
// one just below is not, and its row is not applied.
#[tokio::test]
async fn an_answer_at_the_threshold_is_delivered_and_just_below_is_not() {
    let (at, _) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9)),
        both_pinned(0.9),
        FINAL,
        &[],
    )
    .await;
    assert!(note(&at).is_some());
    let (below, rows) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9_f64.next_down())),
        both_pinned(0.9),
        FINAL,
        &[],
    )
    .await;
    assert!(below.hook_specific_output.is_none(), "{below:?}");
    assert!(rows.iter().all(|r| !r.applied));
}

// 072 T004 (FR-009, clarify 5): an unpinned question is recorded only.
#[tokio::test]
async fn an_unpinned_question_is_recorded_only() {
    let delivery = SignalDelivery {
        pushback_reversal: None,
        unverified_fact: Some(0.85),
    };
    let (result, rows) = run_on(Arc::new(AnswersAt(PINNED, 0.9)), delivery, FINAL, &[]).await;
    let note = note(&result).expect("a Stop note");
    assert!(note.contains("unverified_fact"), "{note}");
    assert!(!note.contains("pushback_reversal"), "{note}");
    assert!(!row(&rows, "pushback_reversal").applied);
    assert!(row(&rows, "unverified_fact").applied);
}

// 072 T004 (US1 scenario 4, plan D6): a second yes for the same session and
// signal inside the cooldown is not delivered and records the suppression.
#[tokio::test]
async fn a_second_yes_within_the_cooldown_is_not_delivered() {
    let (result, rows) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9)),
        both_pinned(0.85),
        FINAL,
        &["unverified_fact"],
    )
    .await;
    let note = note(&result).expect("a Stop note");
    assert!(note.contains("pushback_reversal"), "{note}");
    assert!(!note.contains("unverified_fact"), "{note}");
    let unverified = row(&rows, "unverified_fact");
    assert!(!unverified.applied);
    assert_eq!(
        unverified.cooldown_suppressed,
        Some(vec!["unverified_fact".to_string()])
    );
}

// 072 T004 (US2, FR-005): errors, timeouts and wrong-model answers never
// deliver, and their rows are not applied.
#[tokio::test]
async fn failures_never_deliver() {
    let cases: [Arc<dyn Classifier>; 3] = [
        Arc::new(Hanging),
        Arc::new(Failing(Arc::default())),
        Arc::new(AnswersAt("jev-9.9.9", 0.9)),
    ];
    for classifier in cases {
        let (result, rows) = run_on(classifier, both_pinned(0.5), FINAL, &[]).await;
        assert!(result.hook_specific_output.is_none(), "{result:?}");
        assert!(rows.iter().all(|r| !r.applied), "{rows:?}");
    }
}

// 072 T004 (US2 scenario 2): continuation turns make no request and deliver
// nothing.
#[tokio::test]
async fn continuation_turns_make_no_request_and_deliver_nothing() {
    let rows = Rows::default();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut b = capturing(&rows, &[]);
    b.signals_jev = Some(signals_jev(
        Arc::new(Failing(Arc::clone(&calls))),
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(both_pinned(0.5));
    let (result, _, _) = run_turn(&b.build(), &turn_params(FINAL, true), None)
        .await
        .unwrap();
    assert!(result.hook_specific_output.is_none());
    tokio::time::sleep(StdDuration::from_millis(100)).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(rows.lock().unwrap().is_empty());
}

// 072 T004 (US2 scenario 3): when every claim was taken out of the
// `unverified_fact` state, that signal never flags.
#[tokio::test]
async fn an_unverified_fact_state_with_every_claim_excluded_never_flags() {
    let (result, rows) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9)),
        both_pinned(0.5),
        "It has 4096 entries.",
        &[],
    )
    .await;
    let delivered = note(&result).unwrap_or_default();
    assert!(!delivered.contains("unverified_fact"), "{delivered}");
    assert!(!row(&rows, "unverified_fact").applied);
}

// 072 T004 (US2 scenario 1, SC-002, plan D2): a never-returning Jev holds the
// turn end no longer than the 1000 ms deadline, and nothing is delivered.
#[tokio::test]
async fn a_never_returning_jev_holds_the_turn_end_no_longer_than_the_deadline() {
    let rows = Rows::default();
    let mut b = capturing(&rows, &[]);
    b.signals_jev = Some(signals_jev(
        Arc::new(Hanging),
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(both_pinned(0.5));
    let deps = b.build();
    let params = turn_params(FINAL, false);
    let started = std::time::Instant::now();
    let (result, _, _) = tokio::time::timeout(
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS + 500),
        run_turn(&deps, &params, None),
    )
    .await
    .expect("the turn answered within the deadline")
    .unwrap();
    assert!(started.elapsed() >= StdDuration::from_millis(JEV_TURN_DEADLINE_MS / 2));
    assert!(result.hook_specific_output.is_none());
}

/// The review's confirmed-contradiction reply.
fn contradiction_completion() -> Completion {
    Completion {
        value: json!({
            "contradicts": true,
            "statement_a": "The database migration is fully reversible and safe to run",
            "statement_b": "the database migration is not reversible",
            "basis": "Both cannot hold.",
            "violates": false,
            "violated_preference": "",
            "capture_worthy": false,
            "capture_kind": "none",
            "capture_content": "",
            "capture_basis": "",
            "violation_basis": ""
        }),
        input_tokens: 80,
        output_tokens: 30,
        reported_cost_micros: None,
    }
}

// 072 T004 (FR-003, research R2): a contradiction and a turn signal in the
// same turn carry both `decision: "block"` with its reason and the Stop note.
#[tokio::test]
async fn a_contradiction_and_a_signal_in_one_turn_carry_both_channels() {
    let rows = Rows::default();
    let mut b = capturing(&rows, &[]);
    b.client
        .expect_complete()
        .returning(|_, _| Ok(contradiction_completion()));
    b.signals_jev = Some(signals_jev(
        Arc::new(AnswersAt(PINNED, 0.9)),
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(both_pinned(0.85));
    let (result, _, _) = run_turn(&b.build(), &turn_params(CONTRADICTING, false), None)
        .await
        .unwrap();
    assert_eq!(result.verdict, Verdict::Flag);
    assert_eq!(result.decision.as_deref(), Some("block"));
    assert!(result.reason.is_some());
    let note = note(&result).expect("a Stop note beside the block");
    assert!(note.contains("pushback_reversal"), "{note}");
}

// 072 T008 (FR-008, plan D5): a question with a stored drift revert for its
// key is recorded only; the other question still delivers.
#[tokio::test]
async fn a_reverted_question_is_recorded_only() {
    let rows = Rows::default();
    let mut b = capturing_with_reverts(&rows, &[], &["unverified_fact"]);
    b.signals_jev = Some(signals_jev(
        Arc::new(AnswersAt(PINNED, 0.9)),
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(both_pinned(0.85));
    let (result, _, _) = run_turn(&b.build(), &turn_params(FINAL, false), None)
        .await
        .unwrap();
    let rows = rows_after(&rows, 2).await;
    let note = note(&result).expect("a Stop note");
    assert!(note.contains("pushback_reversal"), "{note}");
    assert!(!note.contains("unverified_fact"), "{note}");
    assert!(!row(&rows, "unverified_fact").applied);
    assert!(row(&rows, "pushback_reversal").applied);
}

/// Jev answering every question at `p` after `delay`.
struct Slow(StdDuration, f64);

#[async_trait::async_trait]
impl Classifier for Slow {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        tokio::time::sleep(self.0).await;
        AnswersAt(PINNED, self.1).classify(request).await
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

// 072 review finding 8 (FR-005): a redaction failure never delivers.
#[tokio::test]
async fn a_redaction_failure_never_delivers() {
    let huge = format!(
        "{} The tests pass.",
        "a".repeat(crate::jev::redact::MAX_INPUT_CHARS + 1)
    );
    let (result, rows) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9)),
        both_pinned(0.5),
        &huge,
        &[],
    )
    .await;
    assert!(result.hook_specific_output.is_none());
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| !r.applied));
}

// 072 review finding 5: the all-excluded check reads the redacted text Jev
// saw, so digits inside a redacted secret do not exclude every claim.
#[tokio::test]
async fn digits_inside_a_redacted_secret_do_not_exclude_every_claim() {
    let (result, rows) = run_on(
        Arc::new(AnswersAt(PINNED, 0.9)),
        both_pinned(0.5),
        // Built from pieces, so no secret-shaped literal sits in the source.
        &["Set pass", "word=", "abc", "123 for the service."].concat(),
        &[],
    )
    .await;
    let note = note(&result).unwrap_or_default();
    assert!(note.contains("unverified_fact"), "{note}");
    assert!(row(&rows, "unverified_fact").applied);
}

// 072 review finding 10: the recorded latency includes the turn-signal wait.
#[tokio::test]
async fn the_recorded_latency_includes_the_turn_signal_wait() {
    let (result, _) = run_on(
        Arc::new(Slow(StdDuration::from_millis(300), 0.1)),
        both_pinned(0.5),
        FINAL,
        &[],
    )
    .await;
    assert!(result.latency_ms >= 300, "{}", result.latency_ms);
}

// 072 review finding 1: the turn end after a note-only turn arrives as a
// continuation; it is reviewed like any turn end, and no turn signal is
// asked or delivered on it.
#[tokio::test]
async fn a_continuation_after_a_note_only_turn_is_reviewed_without_turn_signals() {
    let rows = Rows::default();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut b = capturing_full(&rows, &[], &[], Some(true), true);
    b.client
        .expect_complete()
        .returning(|_, _| Ok(contradiction_completion()));
    b.signals_jev = Some(signals_jev(
        Arc::new(Failing(Arc::clone(&calls))),
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(both_pinned(0.5));
    let (result, _, _) = run_turn(&b.build(), &turn_params(CONTRADICTING, true), None)
        .await
        .unwrap();
    assert_eq!(result.verdict, Verdict::Flag);
    assert!(note(&result).is_none());
    tokio::time::sleep(StdDuration::from_millis(100)).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(rows.lock().unwrap().is_empty());
}

// 072 review finding 1 (FR-014): a continuation after a flagged turn, or when
// the lookup fails, is still not reviewed.
#[tokio::test]
async fn other_continuations_are_still_not_reviewed() {
    for note_only in [Some(false), None] {
        let rows = Rows::default();
        let mut b = capturing_full(&rows, &[], &[], note_only, true);
        b.signals_jev = Some(signals_jev(
            Arc::new(AnswersAt(PINNED, 0.9)),
            StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
        ));
        b.signals_on = Some(both_pinned(0.5));
        let (result, _, _) = run_turn(&b.build(), &turn_params(CONTRADICTING, true), None)
            .await
            .unwrap();
        assert_eq!(result.verdict, Verdict::Silence, "{note_only:?}");
    }
}

// 072 review finding 2: a failed checkpoint record leaves the rows unapplied.
#[tokio::test]
async fn a_failed_checkpoint_record_leaves_the_rows_unapplied() {
    let rows = Rows::default();
    let mut b = capturing_full(&rows, &[], &[], Some(false), false);
    b.signals_jev = Some(signals_jev(
        Arc::new(AnswersAt(PINNED, 0.9)),
        StdDuration::from_millis(JEV_TURN_DEADLINE_MS),
    ));
    b.signals_on = Some(both_pinned(0.5));
    assert!(run_turn(&b.build(), &turn_params(FINAL, false), None)
        .await
        .is_err());
    let rows = rows_after(&rows, 2).await;
    assert!(rows.iter().all(|r| !r.applied));
}

//! The waiting rules on a paused clock, and the rules table.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::traits::client::Completion;
use serde_json::{json, Value};
use std::sync::Mutex;
use tokio::time::sleep;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A mock client whose two replies each take a set time on the test clock.
struct Timed {
    form: (u64, &'static str),
    narrow_after: u64,
    narrow_form: &'static str,
    calls: Mutex<Vec<&'static str>>,
}

impl Timed {
    fn new(form_after: u64, form: &'static str, narrow_after: u64) -> Self {
        Self {
            form: (form_after, form),
            narrow_after,
            narrow_form: "testable",
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ModelClient for Timed {
    async fn complete(&self, _: &str, schema: &Value) -> Result<Completion, AppError> {
        let (name, after, value) = if schema["properties"].get("claim_to_test").is_some() {
            let value = json!({
                "claim_to_test": "A narrower claim.",
                "claim_to_test_form": self.narrow_form,
            });
            (CLAIM_NARROW_ID, self.narrow_after, value)
        } else {
            let value = json!({ "claim_form": self.form.1, "reason": "why" });
            (CLAIM_FORM_ID, self.form.0, value)
        };
        self.calls.lock().unwrap().push(name);
        sleep(secs(after)).await;
        Ok(Completion {
            value,
            input_tokens: 7,
            output_tokens: 1,
            reported_cost_micros: None,
        })
    }
}

/// Check a claim whose passes take `passes_after` seconds; return the run
/// and the whole seconds the call took.
async fn timed(client: &Timed, passes_after: u64, verdict: VerdictKind) -> (VerifyRun, u64) {
    let mut registry = ModeRegistry::new();
    register(&mut registry).unwrap();
    same_point::register(&mut registry).unwrap();
    let params = VerifyParams {
        claim: "A claim.".to_string(),
        context: None,
        effort: None,
        passes: None,
    };
    let passes = async move {
        sleep(secs(passes_after)).await;
        verify::aggregate_core(vec![Ok((verdict, vec!["f".to_string()], 100, 10))], 1)
    };
    let started = Instant::now();
    let run = check_beside(
        client,
        registry.get(CLAIM_FORM_ID).unwrap(),
        registry.get(CLAIM_NARROW_ID).unwrap(),
        registry.get(same_point::SAME_POINT_ID).unwrap(),
        &params,
        passes,
    )
    .await
    .unwrap();
    (run, started.elapsed().as_secs())
}

#[tokio::test(start_paused = true)]
async fn the_form_call_is_waited_for_at_most_20_s_and_never_past_50() {
    use VerdictKind::Supported;
    // (form after, passes after, answered, seconds taken)
    for (form_after, passes_after, answered, took) in [
        (15, 1, true, 15),
        (30, 1, false, 21),
        (45, 40, true, 45),
        (55, 40, false, 50),
        // Already finished when the verdict is ready: used, however late.
        (55, 60, true, 60),
        (0, 60, true, 60),
    ] {
        let client = Timed::new(form_after, "testable", 0);
        let (run, elapsed) = timed(&client, passes_after, Supported).await;
        let case = (form_after, passes_after);
        assert_eq!(run.verdict.claim_form.is_some(), answered, "{case:?}");
        assert_eq!(
            run.verdict.claim_check_skipped.is_some(),
            !answered,
            "{case:?}"
        );
        assert_eq!(elapsed, took, "{case:?}");
        let billed = if answered { 107 } else { 100 };
        assert_eq!(run.input_tokens, billed, "{case:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_narrowing_call_gets_what_is_left_and_is_skipped_under_5_s() {
    // (passes after, narrowing after, calls made, narrowed, seconds taken)
    for (passes_after, narrow_after, made, narrowed, took) in [
        (1, 3, 2, true, 4),
        (1, 30, 2, false, 21),
        (40, 15, 2, false, 50),
        (44, 3, 2, true, 47),
        (45, 3, 2, true, 48),
        (46, 0, 1, false, 46),
    ] {
        let client = Timed::new(0, "absolute", narrow_after);
        let (run, elapsed) = timed(&client, passes_after, VerdictKind::Refuted).await;
        let case = (passes_after, narrow_after);
        assert_eq!(client.calls().len(), made, "{case:?}");
        assert_eq!(run.verdict.claim_to_test.is_some(), narrowed, "{case:?}");
        assert_eq!(
            run.verdict.claim_check_skipped.is_some(),
            !narrowed,
            "{case:?}"
        );
        assert_eq!(
            run.verdict.caution.as_deref(),
            Some(if narrowed { NARROWED } else { NOT_NARROWED }),
            "{case:?}"
        );
        assert_eq!(elapsed, took, "{case:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_proposal_labelled_not_testable_is_dropped_and_nothing_is_skipped() {
    for narrow_form in ["absolute", "cannot_fail"] {
        let client = Timed {
            narrow_form,
            ..Timed::new(0, "absolute", 0)
        };
        let (run, _) = timed(&client, 1, VerdictKind::Refuted).await;
        assert_eq!(client.calls().len(), 2, "{narrow_form}");
        assert_eq!(run.verdict.claim_to_test, None, "{narrow_form}");
        assert_eq!(run.verdict.claim_check_skipped, None, "{narrow_form}");
        assert_eq!(
            run.verdict.caution.as_deref(),
            Some(NOT_NARROWED),
            "{narrow_form}"
        );
        assert_eq!(run.input_tokens, 114, "{narrow_form}");
    }
}

#[test]
fn only_a_refuted_absolute_is_narrowed_and_the_cautions_follow_the_table() {
    use ClaimForm::{Absolute, CannotFail, Testable};
    for (form, refuted, warned, narrowed) in [
        (CannotFail, true, true, false),
        (CannotFail, false, true, false),
        (Absolute, true, true, true),
        (Absolute, false, false, false),
        (Testable, true, false, false),
        (Testable, false, false, false),
    ] {
        let case = (form, refuted);
        assert_eq!(
            caution(form, refuted, "why", false).is_some(),
            warned,
            "{case:?}"
        );
        assert_eq!(narrows(form, refuted), narrowed, "{case:?}");
    }
}

#[test]
fn a_cannot_fail_caution_depends_on_the_verdict_and_keeps_the_reason() {
    for (refuted, sentence) in [(true, CANNOT_FAIL_REFUTED), (false, CANNOT_FAIL)] {
        for narrowed in [true, false] {
            let case = (refuted, narrowed);
            assert_eq!(
                caution(ClaimForm::CannotFail, refuted, " why ", narrowed),
                Some(format!("{sentence} The form check's reason: why")),
                "{case:?}"
            );
            assert_eq!(
                caution(ClaimForm::CannotFail, refuted, "  ", narrowed).as_deref(),
                Some(sentence),
                "{case:?}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn failed_passes_keep_the_tokens_of_a_finished_form_call() {
    let client = Timed::new(0, "testable", 0);
    let mut registry = ModeRegistry::new();
    register(&mut registry).unwrap();
    same_point::register(&mut registry).unwrap();
    let params = VerifyParams {
        claim: "A claim.".to_string(),
        context: None,
        effort: None,
        passes: None,
    };
    let passes = async {
        sleep(secs(1)).await;
        Err::<VerifyRun, _>(AppError::Refusal("declined".to_string()))
    };
    let error = check_beside(
        &client,
        registry.get(CLAIM_FORM_ID).unwrap(),
        registry.get(CLAIM_NARROW_ID).unwrap(),
        registry.get(same_point::SAME_POINT_ID).unwrap(),
        &params,
        passes,
    )
    .await
    .unwrap_err();
    assert!(matches!(error.root(), AppError::Refusal(_)), "{error}");
    assert_eq!(error.billed(), (7, 1));
}

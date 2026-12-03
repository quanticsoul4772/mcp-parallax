//! 074: label-only verify passes bring each claim to four votes while the
//! run measures, without changing the live result (FR-001, FR-008).

use super::*;
use crate::jev::redact::Redactor;
use crate::jev::shadow::ClaimJev;
use crate::storage::jev::JevRecord;
use crate::telemetry::{JevShadow, NonModelUsage, PageCounts, SearchCost};
use crate::traits::classifier::{JevAnswer, JevResponse, JevSite, MockClassifier, QuestionKind};
use std::time::Duration as StdDuration;

const CLAIMS: [&str; 2] = ["the shared claim holds", "a solo claim"];

/// Refuted answers given, by prompt (074 review finding 4).
type Refuted = Arc<std::sync::Mutex<Vec<String>>>;

/// How a run's verifier behaves.
#[derive(Clone, Copy, Default)]
struct Case {
    /// The run measures (label passes run).
    measuring: bool,
    /// A claim's first verify call is an invalid refutation, so that live
    /// pass fails (review finding 5).
    fail_first: bool,
    /// Every label pass is an invalid refutation, so the label run fails
    /// (T007).
    fail_labels: bool,
    /// Jev's call fails for the claim whose text contains this (review
    /// finding 3).
    jev_fails_on: Option<&'static str>,
}

/// What a run left: the result without its elapsed time, the client that saw
/// every prompt, the refuted answers given, and the Jev rows.
struct Ran {
    value: Value,
    client: Arc<ScriptedClient>,
    refuted: Refuted,
    rows: Vec<JevRecord>,
}

/// A claim's first `live` verify calls (the live passes) answer supported and
/// any later call refuted, so a label pass leaking into the live result would
/// change it. Refuted answers go to `refuted_log`.
fn label_client(live: usize, case: Case, refuted_log: &Refuted) -> Arc<ScriptedClient> {
    let refuted_log = Arc::clone(refuted_log);
    scripted(
        scope_value(),
        |prompt| {
            if prompt.contains("example.com/a") {
                json!({ "claims": ["the shared claim holds"] })
            } else {
                json!({ "claims": ["the shared claim holds", "a solo claim"] })
            }
        },
        move |prompt, nth| {
            let invalid = json!({ "verdict": "refuted", "findings": [] });
            if case.fail_first && nth == 0 {
                invalid
            } else if nth < live {
                supported()
            } else if case.fail_labels {
                invalid
            } else {
                refuted_log.lock().unwrap().push(prompt.to_string());
                refuted("label pass")
            }
        },
        |_| json!({ "answer": "Shared holds [s1][s2]; solo noted [s2].", "gaps": [], "gap_targets": [] }),
    )
}

/// A shadow claim Jev answering every question (the rows need one).
fn claim_jev() -> ClaimJev {
    claim_jev_with(None)
}

/// [`claim_jev`], failing the call for the claim containing `fails_on`.
fn claim_jev_with(fails_on: Option<&'static str>) -> ClaimJev {
    let mut mock = MockClassifier::new();
    mock.expect_model_id()
        .return_const("jev-1.14.0".to_string());
    mock.expect_classify().returning(move |request| {
        let state = request
            .state
            .as_json()
            .map(Value::to_string)
            .unwrap_or_default();
        if fails_on.is_some_and(|text| state.contains(text)) {
            return Err(AppError::ClassifierProvider("jev down".into()));
        }
        Ok(JevResponse {
            model_answered: "jev-1.14.0".into(),
            answers: request
                .questions
                .iter()
                .map(|q| {
                    let answer = match q.kind {
                        QuestionKind::Noul => JevAnswer::Noul { p: 1.0 },
                        QuestionKind::Choice => JevAnswer::Choice {
                            choice: "supports".into(),
                            probabilities: vec![
                                ("says_nothing".into(), 0.0),
                                ("contradicts".into(), 0.0),
                                ("supports".into(), 1.0),
                            ],
                        },
                    };
                    (q.id.clone(), answer)
                })
                .collect(),
            input_tokens: Some(300),
            request_id: Some("req-l".into()),
            latency_ms: 90,
        })
    });
    ClaimJev {
        classifier: Arc::new(mock),
        redactor: Redactor::new(vec![]),
        model: "jev-1.14.0".into(),
        server_session_id: "server-1".into(),
        deadline: StdDuration::from_millis(2000),
    }
}

/// One run at `depth`, measuring or not.
async fn run_depth(depth: Depth, measuring: bool) -> Ran {
    run_with(
        depth,
        Case {
            measuring,
            ..Case::default()
        },
    )
    .await
}

async fn run_with(depth: Depth, case: Case) -> Ran {
    let refuted: Refuted = Arc::default();
    let client = label_client(usize::from(depth.tier().verify_k), case, &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(claim_jev_with(case.jev_fails_on));
    let rows = JevShadow::with_run_id("run-label-1");
    if case.measuring {
        rows.set_claims_measuring();
    }
    let (result, _) = run_at(
        &deps,
        &params("does it hold?", Some(depth)),
        deps.concurrency,
        &SearchCost::default(),
        &PageCounts::default(),
        &NonModelUsage::default(),
        &rows,
    )
    .await
    .unwrap();
    let mut value = serde_json::to_value(&result).unwrap();
    value["stats"].as_object_mut().unwrap().remove("elapsed_ms");
    Ran {
        value,
        client,
        refuted,
        rows: rows.take(),
    }
}

/// `claim`'s research-claims rows.
fn rows_of<'a>(rows: &'a [JevRecord], claim: &str) -> Vec<&'a JevRecord> {
    rows.iter()
        .filter(|r| {
            r.site == JevSite::ResearchClaims
                && r.claim_key.as_deref() == Some(claim_key(claim).as_str())
        })
        .collect()
}

/// The label of `claim`'s one research-claims row (T007 review finding 3:
/// a duplicated row fails).
fn label_of(rows: &[JevRecord], claim: &str) -> Value {
    let found = rows_of(rows, claim);
    assert_eq!(found.len(), 1, "{claim}: one row");
    found[0]
        .label_json
        .clone()
        .unwrap_or_else(|| panic!("no label on the row for {claim}"))
}

/// A model client whose calls never answer, counting calls and calls
/// dropped unanswered (an abandoned label pass).
#[derive(Default)]
struct HangingClient {
    calls: std::sync::atomic::AtomicUsize,
    dropped: Arc<std::sync::atomic::AtomicUsize>,
}

/// Counts a call dropped before it answered.
struct DropCount(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for DropCount {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl crate::traits::client::ModelClient for HangingClient {
    async fn complete(&self, _prompt: &str, _schema: &Value) -> Result<Completion, AppError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _count = DropCount(Arc::clone(&self.dropped));
        std::future::pending().await
    }
}

/// Verify calls made for `claim`.
fn verify_calls(client: &ScriptedClient, claim: &str) -> usize {
    client
        .prompts
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("adversarial fact-checker") && p.contains(claim))
        .count()
}

const DEPTHS: [Depth; 3] = [Depth::Quick, Depth::Standard, Depth::Deep];

// 074 T005 (FR-001): while measuring, each claim gets 4 - verify_k label
// passes beside its live passes: four verify calls at every depth.
#[tokio::test]
async fn each_depth_adds_label_passes_to_four_votes_per_claim() {
    for depth in DEPTHS {
        let ran = run_depth(depth, true).await;
        for claim in CLAIMS {
            assert_eq!(verify_calls(&ran.client, claim), 4, "{depth:?}: {claim}");
        }
    }
}

// 074 T005 (FR-008, SC-003): the live verdicts, supports, confidences,
// refutation rate and token totals are the same with and without label
// passes, although every label pass refutes.
#[tokio::test]
async fn label_passes_leave_the_live_result_unchanged() {
    for depth in DEPTHS {
        let measured = run_depth(depth, true).await;
        let plain = run_depth(depth, false).await;
        assert_eq!(measured.value, plain.value, "{depth:?}");
        // Review finding 4: every label pass did refute, so the comparison
        // above is not vacuous.
        let refuted_log = measured.refuted.lock().unwrap();
        for claim in CLAIMS {
            let refutes = refuted_log.iter().filter(|p| p.contains(claim)).count();
            assert_eq!(
                refutes,
                usize::from(4 - depth.tier().verify_k),
                "{depth:?}: {claim}"
            );
        }
    }
}

// 074 T005 (FR-001a): outside the measuring window no label pass runs.
#[tokio::test]
async fn outside_the_window_no_label_pass_runs() {
    for depth in DEPTHS {
        let ran = run_depth(depth, false).await;
        for claim in CLAIMS {
            assert_eq!(
                verify_calls(&ran.client, claim),
                usize::from(depth.tier().verify_k),
                "{depth:?}: {claim}"
            );
        }
    }
}

// 074 review finding 3: the research verify template has no lens slot, so a
// claim's label passes send the same prompt as its live passes; adding one
// would make label passes repeat the live passes' lenses.
#[test]
fn the_research_verify_template_has_no_lens_slot() {
    let mut registry = ModeRegistry::new();
    crate::modes::verify::register(&mut registry, 3).unwrap();
    let mode = research_verify_mode(registry.get(crate::modes::verify::VERIFY_ID).unwrap());
    assert!(!mode.prompt_template.contains("<<lens>>"));
}

// 074 review finding 5: label passes are sized from the live passes that
// completed, so a deep claim whose first live pass failed (2 of 3 completed)
// gets two label passes and still reaches four votes.
#[tokio::test]
async fn a_failed_live_pass_is_made_up_by_label_passes() {
    let case = Case {
        measuring: true,
        fail_first: true,
        ..Case::default()
    };
    let ran = run_with(Depth::Deep, case).await;
    for claim in CLAIMS {
        assert_eq!(verify_calls(&ran.client, claim), 5, "{claim}");
        let refutes = ran
            .refuted
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.contains(claim))
            .count();
        assert_eq!(refutes, 2, "{claim}");
    }
}

// 074 T007 (FR-001, data-model §1): a measuring run's claim rows carry the
// label-pass version and four-vote counts (live plus label votes), beside
// the unchanged live counts.
#[tokio::test]
async fn measuring_rows_carry_four_vote_counts() {
    for depth in DEPTHS {
        let live = u64::from(depth.tier().verify_k);
        let ran = run_depth(depth, true).await;
        for claim in CLAIMS {
            let label = label_of(&ran.rows, claim);
            assert_eq!(label["label_pass_version"], 1, "{depth:?}: {claim}");
            assert_eq!(label["label_votes_supported"], live, "{depth:?}: {claim}");
            assert_eq!(label["label_votes_refuted"], 4 - live, "{depth:?}: {claim}");
            assert_eq!(label["label_votes_completed"], 4, "{depth:?}: {claim}");
            assert_eq!(label["votes_completed"], live, "{depth:?}: {claim}");
            assert_eq!(label["votes_refuted"], 0, "{depth:?}: {claim}");
        }
    }
}

// 074 T007 (FR-003): label passes that fail leave the claim with only its
// live votes completed, so the measurement leaves it out.
#[tokio::test]
async fn failed_label_passes_leave_fewer_than_four_votes() {
    let case = Case {
        measuring: true,
        fail_labels: true,
        ..Case::default()
    };
    let ran = run_with(Depth::Quick, case).await;
    for claim in CLAIMS {
        let label = label_of(&ran.rows, claim);
        assert_eq!(label["label_pass_version"], 1, "{claim}");
        assert_eq!(label["label_votes_completed"], 1, "{claim}");
        assert_eq!(label["label_votes_supported"], 1, "{claim}");
    }
}

// 074 T007 (FR-001a): outside the measuring window the rows are 073's, with
// no label-vote fields.
#[tokio::test]
async fn rows_outside_the_window_have_no_label_vote_fields() {
    let ran = run_depth(Depth::Standard, false).await;
    for claim in CLAIMS {
        let label = label_of(&ran.rows, claim);
        for field in [
            "label_pass_version",
            "label_votes_supported",
            "label_votes_refuted",
            "label_votes_completed",
        ] {
            assert!(label.get(field).is_none(), "{claim}: {field}");
        }
    }
}

// 074 T007 review finding 1: a measuring run cancelled while it waits on its
// label passes still leaves exactly one row per verified claim in the run's
// accumulator (without label-vote fields), as before T007.
#[tokio::test]
async fn a_cancelled_measuring_run_keeps_its_claim_rows() {
    let refuted: Refuted = Arc::default();
    let client = label_client(1, Case::default(), &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(claim_jev());
    let hanging = Arc::new(HangingClient::default());
    deps.label_verify_client = hanging.clone();
    let rows = JevShadow::with_run_id("run-label-cancel");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    {
        let run = run_at(
            &deps,
            &query,
            deps.concurrency,
            &search_cost,
            &pages,
            &non_model,
            &rows,
        );
        tokio::pin!(run);
        let mut waiting = false;
        for _ in 0..10_000 {
            tokio::select! {
                biased;
                _ = &mut run => panic!("the run should wait on its label passes"),
                () = tokio::task::yield_now() => {}
            }
            let label_calls = hanging.calls.load(std::sync::atomic::Ordering::SeqCst);
            if label_calls >= 1 && client.count_containing("executive synthesis") > 0 {
                waiting = true;
                break;
            }
        }
        assert!(waiting, "the run never reached its label wait");
        for _ in 0..50 {
            tokio::select! {
                biased;
                _ = &mut run => panic!("the run should wait on its label passes"),
                () = tokio::task::yield_now() => {}
            }
        }
    }
    let kept = rows.take();
    for claim in CLAIMS {
        let label = label_of(&kept, claim);
        assert!(label.get("label_pass_version").is_none(), "{claim}");
    }
}

// 074 T008 (plan D1): label passes still running 120 s after the live result
// is ready are abandoned and aborted; the run returns, and each claim's row
// records only its live votes (fewer than four).
#[tokio::test(start_paused = true)]
async fn label_passes_past_the_wait_limit_are_abandoned() {
    let refuted: Refuted = Arc::default();
    let client = label_client(1, Case::default(), &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(claim_jev());
    let hanging = Arc::new(HangingClient::default());
    deps.label_verify_client = hanging.clone();
    let rows = JevShadow::with_run_id("run-label-wait");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    let started = tokio::time::Instant::now();
    let run = run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    );
    let returned = tokio::time::timeout(StdDuration::from_secs(600), run).await;
    assert!(returned.is_ok(), "the run waited past its label-pass limit");
    assert!(returned.unwrap().is_ok());
    let waited = started.elapsed();
    assert!(
        waited >= StdDuration::from_secs(120) && waited < StdDuration::from_secs(130),
        "{waited:?}"
    );
    tokio::task::yield_now().await;
    // Review finding 2: up to LABEL_CALLS_WAIT label calls once the live
    // result is ready; every one started is aborted at the limit.
    let started_calls = crate::research::label_pass::LABEL_CALLS_WAIT;
    assert_eq!(
        hanging.calls.load(std::sync::atomic::Ordering::SeqCst),
        started_calls
    );
    assert_eq!(
        hanging.dropped.load(std::sync::atomic::Ordering::SeqCst),
        started_calls
    );
    let kept = rows.take();
    for claim in CLAIMS {
        let label = label_of(&kept, claim);
        assert_eq!(label["label_pass_version"], 1, "{claim}");
        assert_eq!(label["label_votes_completed"], 1, "{claim}");
    }
}

// 074 T009 (SC-003): label passes that fail leave the result identical to a
// run without label passes, at every depth.
#[tokio::test]
async fn failing_label_passes_leave_the_result_unchanged() {
    for depth in DEPTHS {
        let case = Case {
            measuring: true,
            fail_labels: true,
            ..Case::default()
        };
        let measured = run_with(depth, case).await;
        let plain = run_depth(depth, false).await;
        assert_eq!(measured.value, plain.value, "{depth:?}");
    }
}

// 074 T009 (SC-003): label passes abandoned at the 120 s wait leave the
// result identical to a run without label passes.
#[tokio::test(start_paused = true)]
async fn timed_out_label_passes_leave_the_result_unchanged() {
    let refuted: Refuted = Arc::default();
    let client = label_client(1, Case::default(), &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(claim_jev());
    deps.label_verify_client = Arc::new(HangingClient::default());
    let rows = JevShadow::with_run_id("run-label-1");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    let (result, _) = run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    )
    .await
    .unwrap();
    let mut measured = serde_json::to_value(&result).unwrap();
    measured["stats"]
        .as_object_mut()
        .unwrap()
        .remove("elapsed_ms");
    let plain = run_depth(Depth::Quick, false).await;
    assert_eq!(measured, plain.value);
}

/// `(id, version, answered)` for each question on a row, in request order.
fn asked(row: &JevRecord) -> Vec<(String, u64, bool)> {
    row.questions_json
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            (
                q["id"].as_str().unwrap().to_string(),
                q["version"].as_u64().unwrap(),
                !q["answer"].is_null(),
            )
        })
        .collect()
}

// 074 T011 (FR-004, plan D3): while measuring, one Jev request per claim asks
// version 1 (relation_n, same_subject_n) and version 2 (relation2_n), each
// answer recorded with its version; outside the window the questions are
// 073's; the redacted state is the same either way.
#[tokio::test]
async fn measuring_requests_ask_both_question_versions() {
    let measured = run_depth(Depth::Standard, true).await;
    let plain = run_depth(Depth::Standard, false).await;
    for claim in CLAIMS {
        let m = rows_of(&measured.rows, claim)[0];
        let p = rows_of(&plain.rows, claim)[0];
        let sources = m.source_ids.as_ref().unwrap().len();
        let mut v1: Vec<(String, u64, bool)> = Vec::new();
        for n in 1..=sources {
            v1.push((format!("relation_{n}"), 1, true));
            v1.push((format!("same_subject_{n}"), 1, true));
        }
        let mut both = v1.clone();
        for n in 1..=sources {
            both.push((format!("relation2_{n}"), 2, true));
        }
        assert_eq!(asked(p), v1, "{claim}: outside the window");
        assert_eq!(asked(m), both, "{claim}: measuring");
        assert_eq!(m.state_json, p.state_json, "{claim}: state");
        assert_eq!(m.redaction_count, p.redaction_count, "{claim}: redaction");
    }
}

// 074 review finding 3: label passes start only for claims whose Jev row is
// an answered call; a claim whose Jev call failed keeps its live votes only.
#[tokio::test]
async fn claims_without_an_answered_jev_row_get_no_label_passes() {
    let case = Case {
        measuring: true,
        jev_fails_on: Some("a solo claim"),
        ..Case::default()
    };
    let ran = run_with(Depth::Quick, case).await;
    assert_eq!(verify_calls(&ran.client, "the shared claim holds"), 4);
    assert_eq!(verify_calls(&ran.client, "a solo claim"), 1);
    let solo = label_of(&ran.rows, "a solo claim");
    assert!(solo.get("label_pass_version").is_none());
}

/// Every Jev request's `(state, [(question id, version)])`, in arrival order.
type RequestLog = Arc<std::sync::Mutex<Vec<(String, Vec<(String, u32)>)>>>;

/// A claim Jev answering every question and logging each request.
fn logging_claim_jev(log: &RequestLog) -> ClaimJev {
    let log = Arc::clone(log);
    let mut jev = claim_jev();
    let mut mock = MockClassifier::new();
    mock.expect_model_id()
        .return_const("jev-1.14.0".to_string());
    let answering = Arc::clone(&jev.classifier);
    mock.expect_classify().returning(move |request| {
        let state = request
            .state
            .as_json()
            .map(Value::to_string)
            .unwrap_or_default();
        let asked = request
            .questions
            .iter()
            .map(|q| (q.id.clone(), q.version))
            .collect();
        log.lock().unwrap().push((state, asked));
        futures::executor::block_on(answering.classify(request))
    });
    jev.classifier = Arc::new(mock);
    jev
}

/// One quick run's Jev request log, measuring or not.
async fn quick_requests(measuring: bool) -> (Vec<(String, Vec<(String, u32)>)>, Vec<JevRecord>) {
    let refuted: Refuted = Arc::default();
    let client = label_client(1, Case::default(), &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    let log: RequestLog = Arc::default();
    deps.jev = Some(logging_claim_jev(&log));
    let rows = JevShadow::with_run_id("run-label-1");
    if measuring {
        rows.set_claims_measuring();
    }
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    )
    .await
    .unwrap();
    let requests = log.lock().unwrap().clone();
    (requests, rows.take())
}

// 074 review finding 10: while measuring, version 2 goes in its own Jev
// request; version 1's request is exactly the one a non-measuring run sends,
// and the row's input tokens cover both requests.
#[tokio::test]
async fn version_2_is_asked_in_its_own_request() {
    let (measured, measured_rows) = quick_requests(true).await;
    let (plain, plain_rows) = quick_requests(false).await;
    for claim in CLAIMS {
        let claim_json = format!("\"claim\":\"{claim}\"");
        let of = |log: &[(String, Vec<(String, u32)>)]| -> Vec<(String, Vec<(String, u32)>)> {
            log.iter()
                .filter(|(s, _)| s.contains(&claim_json))
                .cloned()
                .collect()
        };
        let (m, p) = (of(&measured), of(&plain));
        assert_eq!(p.len(), 1, "{claim}: one request outside the window");
        assert_eq!(m.len(), 2, "{claim}: two requests while measuring");
        let v1 = m
            .iter()
            .find(|(_, qs)| qs.iter().all(|(_, v)| *v == 1))
            .unwrap();
        let v2 = m
            .iter()
            .find(|(_, qs)| qs.iter().all(|(_, v)| *v == 2))
            .unwrap();
        assert_eq!(v1, &p[0], "{claim}: version 1's request is 073's");
        assert!(
            v2.1.iter().all(|(id, _)| id.starts_with("relation2_")),
            "{claim}"
        );
        assert_eq!(v2.0, p[0].0, "{claim}: same redacted state");
        let tokens = |rows: &[JevRecord]| rows_of(rows, claim)[0].input_tokens;
        assert_eq!(tokens(&plain_rows), Some(300), "{claim}");
        assert_eq!(tokens(&measured_rows), Some(600), "{claim}");
    }
}

/// A model client whose every call fails (the synthesis call, here), once
/// the hanging label client has started a call, so a label call is in flight
/// when the run fails.
struct FailingClient {
    label: Arc<HangingClient>,
}

#[async_trait::async_trait]
impl crate::traits::client::ModelClient for FailingClient {
    async fn complete(&self, _prompt: &str, _schema: &Value) -> Result<Completion, AppError> {
        for _ in 0..10_000 {
            if self.label.calls.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        Err(AppError::Client("synthesis down".into()))
    }
}

// 074 review finding 4: a measuring run that fails returns its error at once,
// aborting its label passes instead of waiting for them; its claim rows keep
// their label fields with only the live votes.
#[tokio::test(start_paused = true)]
async fn a_failed_run_returns_without_waiting_on_label_passes() {
    let refuted: Refuted = Arc::default();
    let client = label_client(1, Case::default(), &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(claim_jev());
    let hanging = Arc::new(HangingClient::default());
    deps.label_verify_client = hanging.clone();
    deps.synth_client = Arc::new(FailingClient {
        label: hanging.clone(),
    });
    let rows = JevShadow::with_run_id("run-label-fail");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    let started = tokio::time::Instant::now();
    let run = run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    );
    let returned = tokio::time::timeout(StdDuration::from_secs(600), run).await;
    assert!(returned.is_ok(), "the failed run never returned");
    assert!(
        returned.unwrap().is_err(),
        "the synthesis failure is the run's error"
    );
    let waited = started.elapsed();
    assert!(waited < StdDuration::from_secs(120), "{waited:?}");
    tokio::task::yield_now().await;
    let calls = hanging.calls.load(std::sync::atomic::Ordering::SeqCst);
    assert!(calls >= 1);
    assert_eq!(
        hanging.dropped.load(std::sync::atomic::Ordering::SeqCst),
        calls
    );
    let kept = rows.take();
    for claim in CLAIMS {
        let label = label_of(&kept, claim);
        assert_eq!(label["label_pass_version"], 1, "{claim}");
        assert_eq!(label["label_votes_completed"], 1, "{claim}");
    }
}

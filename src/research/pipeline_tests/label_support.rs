//! 074: shared helpers for the label-pass and label-row tests.

use super::*;
use crate::jev::redact::Redactor;
use crate::jev::shadow::ClaimJev;
use crate::storage::jev::JevRecord;
use crate::telemetry::{JevShadow, NonModelUsage, PageCounts, SearchCost};
use crate::traits::classifier::{JevAnswer, JevResponse, JevSite, MockClassifier, QuestionKind};
use std::time::Duration as StdDuration;

pub(super) const CLAIMS: [&str; 2] = ["the shared claim holds", "a solo claim"];

/// Refuted answers given, by prompt (074 review finding 4).
pub(super) type Refuted = Arc<std::sync::Mutex<Vec<String>>>;

/// How a run's verifier behaves.
#[derive(Clone, Copy, Default)]
pub(super) struct Case {
    /// The run measures (label passes run).
    pub(super) measuring: bool,
    /// A claim's first verify call is an invalid refutation, so that live
    /// pass fails (review finding 5).
    pub(super) fail_first: bool,
    /// Every label pass is an invalid refutation, so the label run fails
    /// (T007).
    pub(super) fail_labels: bool,
    /// Jev's call fails for the claim whose text contains this (review
    /// finding 3).
    pub(super) jev_fails_on: Option<&'static str>,
    /// Live verify calls answer after this delay, outlasting both Jev calls
    /// as verify does in production (074 review finding 2).
    pub(super) verify_delay: Option<StdDuration>,
}

/// What a run left: the result without its elapsed time, the client that saw
/// every prompt, the refuted answers given, and the Jev rows.
pub(super) struct Ran {
    pub(super) value: Value,
    pub(super) client: Arc<ScriptedClient>,
    pub(super) refuted: Refuted,
    pub(super) rows: Vec<JevRecord>,
    /// The run's label-pass usage (T020).
    pub(super) label_usage: Option<crate::telemetry::LabelUsage>,
}

/// A claim's first `live` verify calls (the live passes) answer supported and
/// any later call refuted, so a label pass leaking into the live result would
/// change it. Refuted answers go to `refuted_log`.
pub(super) fn label_client(live: usize, case: Case, refuted_log: &Refuted) -> Arc<ScriptedClient> {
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
pub(super) fn claim_jev() -> ClaimJev {
    claim_jev_with(None)
}

/// [`claim_jev`], failing the call for the claim containing `fails_on`.
pub(super) fn claim_jev_with(fails_on: Option<&'static str>) -> ClaimJev {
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
pub(super) async fn run_depth(depth: Depth, measuring: bool) -> Ran {
    run_with(
        depth,
        Case {
            measuring,
            ..Case::default()
        },
    )
    .await
}

pub(super) async fn run_with(depth: Depth, case: Case) -> Ran {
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
    if let Some(delay) = case.verify_delay {
        deps.verify_client = Arc::new(SlowVerify(Arc::clone(&client), delay));
    }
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
        label_usage: rows.label_usage(),
        rows: rows.take(),
    }
}

/// `claim`'s research-claims rows.
pub(super) fn rows_of<'a>(rows: &'a [JevRecord], claim: &str) -> Vec<&'a JevRecord> {
    rows.iter()
        .filter(|r| {
            r.site == JevSite::ResearchClaims
                && r.claim_key.as_deref() == Some(claim_key(claim).as_str())
        })
        .collect()
}

/// The label of `claim`'s one research-claims row (T007 review finding 3:
/// a duplicated row fails).
pub(super) fn label_of(rows: &[JevRecord], claim: &str) -> Value {
    let found = rows_of(rows, claim);
    assert_eq!(found.len(), 1, "{claim}: one row");
    found[0]
        .label_json
        .clone()
        .unwrap_or_else(|| panic!("no label on the row for {claim}"))
}

/// A verify client answering like `inner` after a delay (074 review
/// finding 2).
pub(super) struct SlowVerify(pub(super) Arc<ScriptedClient>, pub(super) StdDuration);

#[async_trait::async_trait]
impl crate::traits::client::ModelClient for SlowVerify {
    async fn complete(&self, prompt: &str, schema: &Value) -> Result<Completion, AppError> {
        tokio::time::sleep(self.1).await;
        self.0.complete(prompt, schema).await
    }
}

/// A model client whose calls never answer, counting calls and calls
/// dropped unanswered (an abandoned label pass).
#[derive(Default)]
pub(super) struct HangingClient {
    pub(super) calls: std::sync::atomic::AtomicUsize,
    pub(super) dropped: Arc<std::sync::atomic::AtomicUsize>,
}

/// Counts a call dropped before it answered.
pub(super) struct DropCount(Arc<std::sync::atomic::AtomicUsize>);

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
pub(super) fn verify_calls(client: &ScriptedClient, claim: &str) -> usize {
    client
        .prompts
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("adversarial fact-checker") && p.contains(claim))
        .count()
}

pub(super) const DEPTHS: [Depth; 3] = [Depth::Quick, Depth::Standard, Depth::Deep];

/// `(id, version, answered)` for each question on a row, in request order.
pub(super) fn asked(row: &JevRecord) -> Vec<(String, u64, bool)> {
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

/// Every Jev request's `(state, [(question id, version)])`, in arrival order.
pub(super) type RequestLog = Arc<std::sync::Mutex<Vec<(String, Vec<(String, u32)>)>>>;

/// A claim Jev answering every question and logging each request.
pub(super) fn logging_claim_jev(log: &RequestLog) -> ClaimJev {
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
pub(super) async fn quick_requests(
    measuring: bool,
) -> (Vec<(String, Vec<(String, u32)>)>, Vec<JevRecord>) {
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
    deps.verify_client = Arc::new(SlowVerify(
        Arc::clone(&client),
        StdDuration::from_millis(20),
    ));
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

/// A model client whose every call fails (the synthesis call, here), once
/// the hanging label client has started a call, so a label call is in flight
/// when the run fails.
pub(super) struct FailingClient {
    pub(super) label: Arc<HangingClient>,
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

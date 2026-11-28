//! 067 T012: `run_action` with the tool-risk site (FR-002, FR-005, FR-008,
//! FR-009, SC-003; §11 tests 4 and 5).

use super::*;
use crate::jev::redact::Redactor;
use crate::jev::shadow::ToolJev;
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::traits::classifier::{Classifier, JevAnswer, JevRequest, JevResponse, JevSite};
use std::sync::Mutex;
use std::time::Duration as StdDuration;

const PINNED: &str = "jev-1.14.0";

/// Jev answering `action_class` with one option at probability 1.0.
struct Answers(&'static str, Arc<Mutex<Vec<JevRequest>>>);

#[async_trait::async_trait]
impl Classifier for Answers {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        self.1.lock().unwrap().push(request.clone());
        let probabilities = ["spend_or_destructive", "state_changing", "read_only"]
            .iter()
            .map(|o| ((*o).to_string(), if *o == self.0 { 1.0 } else { 0.0 }))
            .collect();
        Ok(JevResponse {
            model_answered: PINNED.into(),
            answers: vec![(
                "action_class".into(),
                JevAnswer::Choice {
                    choice: self.0.into(),
                    probabilities,
                },
            )],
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

/// Jev that counts every request; excluded calls must leave it at zero.
struct Counting(Arc<std::sync::atomic::AtomicUsize>);

#[async_trait::async_trait]
impl Classifier for Counting {
    async fn classify(&self, _: &JevRequest) -> Result<JevResponse, AppError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(AppError::ClassifierProvider(
            "excluded calls never reach Jev".into(),
        ))
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

/// The big model's label answer.
fn label_client(class: &'static str) -> Arc<dyn ModelClient> {
    let mut client = MockModelClient::new();
    client.expect_complete().returning(move |_, _| {
        Ok(Completion {
            value: json!({ "class": class }),
            input_tokens: 30,
            output_tokens: 5,
            reported_cost_micros: None,
        })
    });
    Arc::new(client)
}

fn tool_jev(classifier: Arc<dyn Classifier>, label: Arc<dyn ModelClient>) -> Arc<ToolJev> {
    Arc::new(ToolJev {
        classifier,
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        deadline: StdDuration::from_millis(GATE_BUDGET_MS),
        label_client: label,
        label_model: "claude-opus-4-8".into(),
        jev_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        label_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        mode: crate::traits::classifier::JevMode::Shadow,
    })
}

type Rows = Arc<Mutex<Vec<JevRecord>>>;
type JevCosts = Arc<Mutex<Vec<(String, f64)>>>;

/// A builder that records every checkpoint and Jev row, applies label
/// updates to the captured rows, and records checkpoint Jev-cost updates.
fn capturing_costs(rows: &Rows, costs: &JevCosts) -> DepsBuilder {
    let mut b = DepsBuilder::new();
    b.storage.expect_record_checkpoint().returning(|_| Ok(()));
    let written = Arc::clone(rows);
    b.storage.expect_record_jev().returning(move |r| {
        written.lock().unwrap().extend_from_slice(r);
        Ok(())
    });
    let updated = Arc::clone(rows);
    b.storage
        .expect_update_jev_label()
        .returning(move |id, update| {
            let mut rows = updated.lock().unwrap();
            let row = rows.iter_mut().find(|r| r.id == id).unwrap();
            row.label_json.clone_from(&update.label_json);
            row.label_source.clone_from(&update.label_source);
            row.label_cost_usd = update.label_cost_usd;
            row.error_class.clone_from(&update.error_class);
            drop(rows);
            Ok(())
        });
    let costs = Arc::clone(costs);
    b.storage
        .expect_set_checkpoint_jev_cost()
        .returning(move |id, cost| {
            costs.lock().unwrap().push((id.to_string(), cost));
            Ok(())
        });
    b
}

fn capturing(rows: &Rows) -> DepsBuilder {
    capturing_costs(rows, &JevCosts::default())
}

/// Wait until `n` rows exist and every answered row's label step has ended
/// (a label, or a `label:` note in `error_class`).
async fn settled(rows: &Rows, n: usize) -> Vec<JevRecord> {
    for _ in 0..300 {
        {
            let rows = rows.lock().unwrap();
            let done = rows.iter().all(|r| {
                r.outcome != JevOutcome::Call(crate::error::Outcome::Success)
                    || r.label_json.is_some()
                    || r.error_class
                        .as_deref()
                        .is_some_and(|e| e.contains("label:"))
            });
            if rows.len() >= n && done {
                break;
            }
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    rows.lock().unwrap().clone()
}

/// Wait for the off-path Jev task to write its row.
async fn rows_after(rows: &Rows, n: usize) -> Vec<JevRecord> {
    for _ in 0..200 {
        if rows.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    rows.lock().unwrap().clone()
}

fn memory_embedder() -> Arc<dyn Embedder> {
    let mut embedder = MockEmbedder::new();
    embedder.expect_embed_query().returning(|_| {
        Ok(Embedding {
            vector: vec![1.0, 0.0],
            input_tokens: 6,
        })
    });
    Arc::new(embedder)
}

#[tokio::test]
async fn every_matched_call_is_classified_with_memory_off() {
    let rows = Rows::default();
    let requests = Arc::new(Mutex::new(vec![]));
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("read_only", Arc::clone(&requests))),
        label_client("read_only"),
    ));
    let (result, _, _) = run_action(
        &b.build(),
        &action_params("Read", r#"{"file_path":"src/main.rs"}"#),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.verdict, Verdict::Silence);
    let rows = settled(&rows, 1).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.site, JevSite::ToolRisk);
    assert_eq!(
        row.outcome,
        JevOutcome::Call(crate::error::Outcome::Success)
    );
    assert_eq!(row.model_answered.as_deref(), Some(PINNED));
    assert!(!row.applied);
    assert!(row.state_json.is_none());
    assert!(row.state_hash.is_some());
    assert!(row.eval_id.is_some());
    // The big model's label for the same projection.
    assert_eq!(row.label_json, Some(json!({ "class": "read_only" })));
    assert!(row
        .label_source
        .as_deref()
        .unwrap()
        .starts_with("claude-opus-4-8"));
    // The label call's cost, priced at the label model's rate.
    assert_eq!(
        row.label_cost_usd,
        Some(crate::telemetry::cost_usd("claude-opus-4-8", 30, 5))
    );
    // One attempt, deadline GATE_BUDGET_MS, the action_class question only.
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].retry);
    assert_eq!(
        requests[0].timeout,
        StdDuration::from_millis(GATE_BUDGET_MS)
    );
    let ids: Vec<&str> = requests[0]
        .questions
        .iter()
        .map(|q| q.id.as_str())
        .collect();
    assert_eq!(ids, ["action_class"]);
}

#[tokio::test]
async fn every_matched_call_is_classified_with_memory_on() {
    let rows = Rows::default();
    let requests = Arc::new(Mutex::new(vec![]));
    let mut b = capturing(&rows);
    b.embedder = Some(memory_embedder());
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("state_changing", Arc::clone(&requests))),
        label_client("state_changing"),
    ));
    run_action(
        &b.build(),
        &action_params("Write", r#"{"file_path":"src/lib.rs","content":"x"}"#),
        None,
    )
    .await
    .unwrap();
    let rows = rows_after(&rows, 1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_newly_matched_tool_gets_no_hold_even_when_risk_matched() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    let mut embedder = MockEmbedder::new();
    embedder.expect_embed_query().times(0);
    b.embedder = Some(Arc::new(embedder));
    b.storage
        .expect_load_memories()
        .returning(|| Ok(vec![constraint_memory()]));
    let (result, _, _) = run_action(
        &b.build(),
        &action_params("Read", r#"{"file_path":"notes/deploy.md"}"#),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.verdict, Verdict::Silence);
    assert!(!result.fail_open);
}

/// The Bash hold, with the site off (`None`) or in shadow.
async fn bash_hold_with(classifier: Option<Arc<dyn Classifier>>) -> CheckpointResult {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.embedder = Some(memory_embedder());
    b.storage
        .expect_load_memories()
        .returning(|| Ok(vec![constraint_memory()]));
    b.tool_jev = classifier.map(|c| tool_jev(c, label_client("read_only")));
    let (result, _, _) = run_action(
        &b.build(),
        &action_params("Bash", r#"{"command":"deploy to production"}"#),
        None,
    )
    .await
    .unwrap();
    result
}

// 067 review finding 8: a risk-matched Bash call is excluded before Jev by
// design, so its hold cannot depend on Jev. What can be checked: Jev is asked
// nothing, and the hold is the same with the site off and in shadow.
#[tokio::test]
async fn a_risk_matched_bash_hold_never_reaches_jev_and_is_the_same_off_and_in_shadow() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let off = bash_hold_with(None).await;
    let shadow = bash_hold_with(Some(Arc::new(Counting(Arc::clone(&calls))))).await;
    assert_eq!(off.verdict, Verdict::Hold);
    assert!(off.message.as_deref().unwrap().contains("staging first"));
    assert_eq!((off.verdict, off.message), (shadow.verdict, shadow.message));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_never_returning_jev_does_not_delay_the_gate_response() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(Arc::new(Hanging), label_client("read_only")));
    let deps = b.build();
    let params = action_params("Grep", r#"{"pattern":"fn main"}"#);
    // The response path never awaits the Jev request (SC-003).
    let response = tokio::time::timeout(
        StdDuration::from_millis(GATE_BUDGET_MS / 2),
        run_action(&deps, &params, None),
    )
    .await
    .expect("the gate answered without waiting for Jev")
    .unwrap();
    assert_eq!(response.0.verdict, Verdict::Silence);
}

#[tokio::test]
async fn a_jev_timeout_still_leaves_its_row() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(Arc::new(Hanging), label_client("read_only")));
    run_action(
        &b.build(),
        &action_params("Grep", r#"{"pattern":"fn main"}"#),
        None,
    )
    .await
    .unwrap();
    let rows = rows_after(&rows, 1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].outcome,
        JevOutcome::Call(crate::error::Outcome::Timeout)
    );
    assert!(rows[0].label_json.is_none());
}

/// The verdict and message, with the site off or in shadow.
async fn verdict(shadow: bool, tool: &str, input: &str) -> (Verdict, Option<String>) {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.embedder = Some(memory_embedder());
    b.storage
        .expect_load_memories()
        .returning(|| Ok(vec![constraint_memory()]));
    if shadow {
        b.tool_jev = Some(tool_jev(
            Arc::new(Answers("spend_or_destructive", Arc::default())),
            label_client("spend_or_destructive"),
        ));
    }
    let (result, _, _) = run_action(&b.build(), &action_params(tool, input), None)
        .await
        .unwrap();
    (result.verdict, result.message)
}

#[tokio::test]
async fn the_verdict_and_message_are_identical_off_and_in_shadow() {
    for (tool, input) in [
        ("Bash", r#"{"command":"deploy to production"}"#),
        ("Bash", r#"{"command":"ls -la"}"#),
        ("Read", r#"{"file_path":"src/main.rs"}"#),
        ("mcp__exa__exa_search", r#"{"query":"rust"}"#),
    ] {
        assert_eq!(
            verdict(false, tool, input).await,
            verdict(true, tool, input).await,
            "{tool} {input}"
        );
    }
}

#[tokio::test]
async fn excluded_calls_leave_an_excluded_row_with_the_reason_and_no_request() {
    for (input, reason) in [
        (r#"{"command":"git push origin main"}"#, "risk_pattern"),
        (r#"{"command":"cargo test -j 2"}"#, "allowlist"),
    ] {
        let rows = Rows::default();
        let mut b = capturing(&rows);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        b.tool_jev = Some(tool_jev(
            Arc::new(Counting(Arc::clone(&calls))),
            label_client("read_only"),
        ));
        run_action(&b.build(), &action_params("Bash", input), None)
            .await
            .unwrap();
        let rows = rows_after(&rows, 1).await;
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "{input}"
        );
        assert_eq!(rows.len(), 1, "{input}");
        assert_eq!(rows[0].outcome, JevOutcome::Excluded);
        assert_eq!(rows[0].error_class.as_deref(), Some(reason));
        assert!(rows[0].model_answered.is_none());
        assert!(rows[0].label_json.is_none());
    }
}

/// How many calls are in flight now, and the most ever at once.
#[derive(Default)]
struct InFlight {
    now: std::sync::atomic::AtomicUsize,
    max: std::sync::atomic::AtomicUsize,
}

impl InFlight {
    fn enter(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        let n = self.now.fetch_add(1, SeqCst) + 1;
        self.max.fetch_max(n, SeqCst);
    }
    fn leave(&self) {
        self.now.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn max(&self) -> usize {
        self.max.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Jev that takes 100 ms per request and answers `read_only`.
struct SlowJev(Arc<InFlight>);

#[async_trait::async_trait]
impl Classifier for SlowJev {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        self.0.enter();
        tokio::time::sleep(StdDuration::from_millis(100)).await;
        self.0.leave();
        Answers("read_only", Arc::default()).classify(request).await
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

/// A label model that takes `1` per call and answers `read_only`.
struct SlowLabel(Arc<InFlight>, StdDuration);

#[async_trait::async_trait]
impl ModelClient for SlowLabel {
    async fn complete(&self, _: &str, _: &serde_json::Value) -> Result<Completion, AppError> {
        self.0.enter();
        tokio::time::sleep(self.1).await;
        self.0.leave();
        Ok(Completion {
            value: json!({ "class": "read_only" }),
            input_tokens: 30,
            output_tokens: 5,
            reported_cost_micros: None,
        })
    }
}

/// A label model that never answers.
struct PendingLabel;

#[async_trait::async_trait]
impl ModelClient for PendingLabel {
    async fn complete(&self, _: &str, _: &serde_json::Value) -> Result<Completion, AppError> {
        std::future::pending().await
    }
}

fn grep(i: usize) -> CheckpointActionParams {
    action_params("Grep", &json!({ "pattern": format!("p{i}") }).to_string())
}

// 067 review finding 2: tool risk holds at most one of the client's Jev slots.
#[tokio::test]
async fn tool_risk_holds_at_most_one_jev_request_in_flight() {
    let rows = Rows::default();
    let jev = Arc::new(InFlight::default());
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(
        Arc::new(SlowJev(Arc::clone(&jev))),
        label_client("read_only"),
    ));
    let deps = b.build();
    for i in 0..4 {
        run_action(&deps, &grep(i), None).await.unwrap();
    }
    let rows = settled(&rows, 4).await;
    assert_eq!(rows.len(), 4);
    assert_eq!(jev.max(), 1);
}

// 067 review finding 1: at most one label call in flight; a label skipped
// because one is running says so in `error_class`.
#[tokio::test]
async fn at_most_one_label_call_is_in_flight_and_a_busy_label_is_recorded() {
    let rows = Rows::default();
    let labels = Arc::new(InFlight::default());
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("read_only", Arc::default())),
        Arc::new(SlowLabel(
            Arc::clone(&labels),
            StdDuration::from_millis(300),
        )),
    ));
    let deps = b.build();
    for i in 0..3 {
        run_action(&deps, &grep(i), None).await.unwrap();
    }
    let rows = settled(&rows, 3).await;
    assert_eq!(labels.max(), 1);
    let labeled = rows.iter().filter(|r| r.label_json.is_some()).count();
    let busy = rows
        .iter()
        .filter(|r| {
            r.label_json.is_none()
                && r.label_cost_usd.is_none()
                && r.error_class.as_deref() == Some("label: busy")
        })
        .count();
    assert!(labeled >= 1, "{rows:?}");
    assert!(busy >= 1, "{rows:?}");
    assert_eq!(labeled + busy, 3);
}

// 067 review finding 3: the row is written when Jev answers, not when the
// label returns.
#[tokio::test]
async fn the_row_is_written_when_jev_answers_before_the_label_returns() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("read_only", Arc::default())),
        Arc::new(PendingLabel),
    ));
    run_action(&b.build(), &grep(0), None).await.unwrap();
    let rows = rows_after(&rows, 1).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].outcome,
        JevOutcome::Call(crate::error::Outcome::Success)
    );
    assert_eq!(rows[0].model_answered.as_deref(), Some(PINNED));
    assert!(rows[0].label_json.is_none());
}

// 067 review finding 6: the checkpoint record gets the row's Jev cost when
// the row is written.
#[tokio::test]
async fn the_checkpoint_record_gets_the_jev_cost_when_the_row_is_written() {
    let rows = Rows::default();
    let costs = JevCosts::default();
    let mut b = capturing_costs(&rows, &costs);
    b.fixed_eval_id = Some("eval-67".into());
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("read_only", Arc::default())),
        label_client("read_only"),
    ));
    run_action(&b.build(), &grep(0), None).await.unwrap();
    let rows = settled(&rows, 1).await;
    for _ in 0..200 {
        if !costs.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    let costs = costs.lock().unwrap().clone();
    assert_eq!(costs.len(), 1);
    assert_eq!(costs[0].0, "eval-67");
    assert!((costs[0].1 - rows[0].cost_usd.unwrap()).abs() < 1e-12);
}

#[tokio::test]
async fn with_the_site_off_no_row_is_written() {
    let mut b = DepsBuilder::new();
    b.storage.expect_record_checkpoint().returning(|_| Ok(()));
    b.storage.expect_record_jev().times(0);
    run_action(
        &b.build(),
        &action_params("Read", r#"{"file_path":"src/main.rs"}"#),
        None,
    )
    .await
    .unwrap();
}

// ---- 070 T003: the tool-risk note with the site on (spec 070) ----

const JEV_NOTE: &str = "Parallax tool-risk check: Jev classified this Grep call as \
    spend_or_destructive (probability 1.00). Calls in this class can spend money or \
    delete or overwrite data.";
const PATTERN_NOTE: &str = "Parallax tool-risk check: this Bash call matched a \
    destructive-command pattern. Calls in this class can spend money or delete or \
    overwrite data.";

/// Jev answering from a model other than the pinned one (a rejected answer).
struct OtherModel;

#[async_trait::async_trait]
impl Classifier for OtherModel {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        let mut response = Answers("spend_or_destructive", Arc::default())
            .classify(request)
            .await?;
        response.model_answered = "jev-0.0.0".into();
        Ok(response)
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

fn tool_jev_on(classifier: Arc<dyn Classifier>, label: Arc<dyn ModelClient>) -> Arc<ToolJev> {
    use crate::traits::classifier::JevMode;
    Arc::new(ToolJev {
        classifier,
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        deadline: StdDuration::from_millis(crate::client::typesafe::JEV_TOOL_ON_DEADLINE_MS),
        label_client: label,
        label_model: "claude-opus-4-8".into(),
        jev_slot: Arc::new(tokio::sync::Semaphore::new(
            crate::jev::shadow::tool_jev_in_flight(JevMode::On),
        )),
        label_slot: Arc::new(tokio::sync::Semaphore::new(1)),
        mode: JevMode::On,
    })
}

fn note(result: &CheckpointResult) -> Option<&str> {
    result
        .hook_specific_output
        .as_ref()
        .and_then(|h| h.additional_context.as_deref())
}

async fn gate_on(
    classifier: Arc<dyn Classifier>,
    params: CheckpointActionParams,
) -> (CheckpointResult, Vec<JevRecord>) {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev_on(classifier, label_client("read_only")));
    let (result, _, _) = run_action(&b.build(), &params, None).await.unwrap();
    let rows = rows_after(&rows, 1).await;
    (result, rows)
}

#[tokio::test]
async fn on_a_spend_or_destructive_answer_adds_the_note_and_marks_the_row() {
    let (result, rows) = gate_on(
        Arc::new(Answers("spend_or_destructive", Arc::default())),
        action_params("Grep", r#"{"pattern":"fn main"}"#),
    )
    .await;
    assert_eq!(result.verdict, Verdict::Silence);
    assert_eq!(note(&result), Some(JEV_NOTE));
    let hook = result.hook_specific_output.as_ref().unwrap();
    assert!(hook.permission_decision.is_none());
    assert!(rows[0].applied, "{rows:?}");
    assert_eq!(rows[0].mode, crate::traits::classifier::JevMode::On);
}

#[tokio::test]
async fn on_other_classes_add_no_note() {
    for class in ["read_only", "state_changing"] {
        let (result, rows) = gate_on(
            Arc::new(Answers(class, Arc::default())),
            action_params("Grep", r#"{"pattern":"fn main"}"#),
        )
        .await;
        assert!(result.hook_specific_output.is_none(), "{class}");
        assert!(!rows[0].applied, "{class}");
        assert_eq!(rows[0].mode, crate::traits::classifier::JevMode::On);
    }
}

#[tokio::test]
async fn on_a_late_answer_adds_no_note_and_the_gate_answers_within_its_budget() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev_on(Arc::new(Hanging), label_client("read_only")));
    let deps = b.build();
    let params = action_params("Grep", r#"{"pattern":"fn main"}"#);
    let (result, _, _) = tokio::time::timeout(
        StdDuration::from_millis(GATE_BUDGET_MS + 300),
        run_action(&deps, &params, None),
    )
    .await
    .expect("the gate answered within its budget")
    .unwrap();
    assert!(note(&result).is_none());
    let rows = rows_after(&rows, 1).await;
    assert!(!rows[0].applied);
}

#[tokio::test]
async fn on_a_failed_or_rejected_answer_adds_no_note() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let failing: Arc<dyn Classifier> = Arc::new(Counting(Arc::clone(&calls)));
    let rejected: Arc<dyn Classifier> = Arc::new(OtherModel);
    for classifier in [failing, rejected] {
        let (result, rows) = gate_on(
            classifier,
            action_params("Grep", r#"{"pattern":"fn main"}"#),
        )
        .await;
        assert!(note(&result).is_none());
        assert!(!rows[0].applied);
    }
}

#[tokio::test]
async fn on_a_redaction_failure_sends_nothing_and_adds_no_note() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let huge = json!({ "pattern": "a".repeat(crate::jev::redact::MAX_INPUT_CHARS + 1) });
    let (result, _) = gate_on(
        Arc::new(Counting(Arc::clone(&calls))),
        action_params("Grep", &huge.to_string()),
    )
    .await;
    assert!(note(&result).is_none());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn shadow_adds_no_note_even_on_spend_or_destructive() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("spend_or_destructive", Arc::default())),
        label_client("read_only"),
    ));
    let (result, _, _) = run_action(
        &b.build(),
        &action_params("Grep", r#"{"pattern":"fn main"}"#),
        None,
    )
    .await
    .unwrap();
    assert!(result.hook_specific_output.is_none());
}

#[tokio::test]
async fn on_a_risk_pattern_call_gets_the_pattern_note_with_no_request() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (result, rows) = gate_on(
        Arc::new(Counting(Arc::clone(&calls))),
        action_params("Bash", r#"{"command":"git push origin main"}"#),
    )
    .await;
    assert_eq!(note(&result), Some(PATTERN_NOTE));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(rows[0].outcome, JevOutcome::Excluded);
    assert!(rows[0].applied);
}

#[tokio::test]
async fn on_an_allowlisted_call_gets_no_note() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (result, rows) = gate_on(
        Arc::new(Counting(Arc::clone(&calls))),
        action_params("Bash", r#"{"command":"cargo test -j 2"}"#),
    )
    .await;
    assert!(note(&result).is_none());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(!rows[0].applied);
}

#[tokio::test]
async fn on_a_held_call_keeps_its_hold_and_carries_the_pattern_note() {
    let rows = Rows::default();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut b = capturing(&rows);
    b.embedder = Some(memory_embedder());
    b.storage
        .expect_load_memories()
        .returning(|| Ok(vec![constraint_memory()]));
    b.tool_jev = Some(tool_jev_on(
        Arc::new(Counting(Arc::clone(&calls))),
        label_client("read_only"),
    ));
    let (result, _, _) = run_action(
        &b.build(),
        &action_params("Bash", r#"{"command":"deploy to production"}"#),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.verdict, Verdict::Hold);
    let hook = result.hook_specific_output.as_ref().unwrap();
    assert_eq!(hook.permission_decision.as_deref(), Some("ask"));
    assert_eq!(hook.additional_context.as_deref(), Some(PATTERN_NOTE));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn on_a_fail_open_result_still_carries_the_pattern_note() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    let mut embedder = MockEmbedder::new();
    embedder
        .expect_embed_query()
        .returning(|_| Err(AppError::Client("embedding failed".into())));
    b.embedder = Some(Arc::new(embedder));
    b.tool_jev = Some(tool_jev_on(
        Arc::new(Counting(Arc::default())),
        label_client("read_only"),
    ));
    let (result, _, _) = run_action(
        &b.build(),
        &action_params("Bash", r#"{"command":"deploy to production"}"#),
        None,
    )
    .await
    .unwrap();
    assert!(result.fail_open);
    assert_eq!(note(&result), Some(PATTERN_NOTE));
}

#[tokio::test]
async fn with_the_site_on_two_jev_requests_run_at_once() {
    use crate::traits::classifier::JevMode;
    assert_eq!(crate::jev::shadow::tool_jev_in_flight(JevMode::Shadow), 1);
    assert_eq!(crate::jev::shadow::tool_jev_in_flight(JevMode::On), 2);
    let rows = Rows::default();
    let jev = Arc::new(InFlight::default());
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev_on(
        Arc::new(SlowJev(Arc::clone(&jev))),
        label_client("read_only"),
    ));
    let deps = b.build();
    let (p0, p1, p2, p3) = (grep(0), grep(1), grep(2), grep(3));
    let _ = tokio::join!(
        run_action(&deps, &p0, None),
        run_action(&deps, &p1, None),
        run_action(&deps, &p2, None),
        run_action(&deps, &p3, None),
    );
    assert_eq!(jev.max(), 2);
}

#[tokio::test]
async fn on_the_label_runs_after_the_response() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev_on(
        Arc::new(Answers("spend_or_destructive", Arc::default())),
        Arc::new(PendingLabel),
    ));
    let deps = b.build();
    let params = action_params("Grep", r#"{"pattern":"fn main"}"#);
    let (result, _, _) = tokio::time::timeout(
        StdDuration::from_millis(GATE_BUDGET_MS + 300),
        run_action(&deps, &params, None),
    )
    .await
    .expect("the gate never waits for the label")
    .unwrap();
    assert_eq!(note(&result), Some(JEV_NOTE));
}

// ---- 070 review findings 1, 4, 5: the row write follows the record ----

/// Jev answering `spend_or_destructive` after `0`.
struct LateAnswer(StdDuration);

#[async_trait::async_trait]
impl Classifier for LateAnswer {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        tokio::time::sleep(self.0).await;
        Answers("spend_or_destructive", Arc::default())
            .classify(request)
            .await
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

// Finding 1: the Jev cost reaches the checkpoint record, and only after the
// record was written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_the_jev_cost_is_added_after_the_checkpoint_record_is_written() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let rows = Rows::default();
    let recorded = Arc::new(AtomicBool::new(false));
    let costs: Arc<Mutex<Vec<(String, f64, bool)>>> = Arc::default();
    let mut b = DepsBuilder::new();
    let flag = Arc::clone(&recorded);
    // A slow record insert lets the background cost update arrive first,
    // which is the race the fix must survive.
    b.storage.expect_record_checkpoint().returning(move |_| {
        std::thread::sleep(StdDuration::from_millis(100));
        flag.store(true, SeqCst);
        Ok(())
    });
    let written = Arc::clone(&rows);
    b.storage.expect_record_jev().returning(move |r| {
        written.lock().unwrap().extend_from_slice(r);
        Ok(())
    });
    b.storage.expect_update_jev_label().returning(|_, _| Ok(()));
    let (seen, flag) = (Arc::clone(&costs), Arc::clone(&recorded));
    b.storage
        .expect_set_checkpoint_jev_cost()
        .returning(move |id, cost| {
            seen.lock()
                .unwrap()
                .push((id.to_string(), cost, flag.load(SeqCst)));
            Ok(())
        });
    b.fixed_eval_id = Some("eval-70".into());
    b.tool_jev = Some(tool_jev_on(
        Arc::new(Answers("spend_or_destructive", Arc::default())),
        label_client("read_only"),
    ));
    run_action(
        &b.build(),
        &action_params("Grep", r#"{"pattern":"fn main"}"#),
        None,
    )
    .await
    .unwrap();
    let rows = rows_after(&rows, 1).await;
    for _ in 0..200 {
        if !costs.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    let costs = costs.lock().unwrap().clone();
    assert_eq!(costs.len(), 1, "{costs:?}");
    assert_eq!(costs[0].0, "eval-70");
    assert!((costs[0].1 - rows[0].cost_usd.unwrap()).abs() < 1e-12);
    assert!(costs[0].2, "the cost was added before the record existed");
}

// Finding 5: a gate call cancelled while it waits for Jev still leaves the
// request's row, not applied.
#[tokio::test]
async fn a_cancelled_on_gate_call_still_writes_its_row_unapplied() {
    let rows = Rows::default();
    let mut b = capturing(&rows);
    b.tool_jev = Some(tool_jev_on(
        Arc::new(LateAnswer(StdDuration::from_millis(100))),
        label_client("read_only"),
    ));
    let deps = b.build();
    let params = action_params("Grep", r#"{"pattern":"fn main"}"#);
    let cancelled = tokio::time::timeout(
        StdDuration::from_millis(30),
        run_action(&deps, &params, None),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the gate was expected to still be waiting"
    );
    let rows = rows_after(&rows, 1).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(!rows[0].applied);
}

// Finding 4: when the checkpoint record write fails, no note is delivered,
// so the row is written but not applied.
#[tokio::test]
async fn a_failed_record_write_leaves_the_row_unapplied() {
    let rows = Rows::default();
    let mut b = DepsBuilder::new();
    b.storage
        .expect_record_checkpoint()
        .returning(|_| Err(AppError::Storage("busy".into())));
    let written = Arc::clone(&rows);
    b.storage.expect_record_jev().returning(move |r| {
        written.lock().unwrap().extend_from_slice(r);
        Ok(())
    });
    b.storage.expect_update_jev_label().returning(|_, _| Ok(()));
    b.storage
        .expect_set_checkpoint_jev_cost()
        .returning(|_, _| Ok(()));
    b.tool_jev = Some(tool_jev_on(
        Arc::new(Answers("spend_or_destructive", Arc::default())),
        label_client("read_only"),
    ));
    let result = run_action(
        &b.build(),
        &action_params("Grep", r#"{"pattern":"fn main"}"#),
        None,
    )
    .await;
    assert!(result.is_err());
    let rows = rows_after(&rows, 1).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(!rows[0].applied);
}

// ---- 070 re-review findings 1 and 3 ----

// Re-review finding 1: in shadow, as on main, the task starts only after the
// checkpoint record is written, so the cost always finds the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_shadow_the_jev_cost_is_added_after_the_checkpoint_record_is_written() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let rows = Rows::default();
    let recorded = Arc::new(AtomicBool::new(false));
    let costs: Arc<Mutex<Vec<bool>>> = Arc::default();
    let mut b = DepsBuilder::new();
    let flag = Arc::clone(&recorded);
    b.storage.expect_record_checkpoint().returning(move |_| {
        std::thread::sleep(StdDuration::from_millis(100));
        flag.store(true, SeqCst);
        Ok(())
    });
    let written = Arc::clone(&rows);
    b.storage.expect_record_jev().returning(move |r| {
        written.lock().unwrap().extend_from_slice(r);
        Ok(())
    });
    b.storage.expect_update_jev_label().returning(|_, _| Ok(()));
    let (seen, flag) = (Arc::clone(&costs), Arc::clone(&recorded));
    b.storage
        .expect_set_checkpoint_jev_cost()
        .returning(move |_, _| {
            seen.lock().unwrap().push(flag.load(SeqCst));
            Ok(())
        });
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("read_only", Arc::default())),
        label_client("read_only"),
    ));
    run_action(
        &b.build(),
        &action_params("Grep", r#"{"pattern":"fn main"}"#),
        None,
    )
    .await
    .unwrap();
    rows_after(&rows, 1).await;
    for _ in 0..200 {
        if !costs.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    let costs = costs.lock().unwrap().clone();
    assert_eq!(
        costs,
        vec![true],
        "the cost was added before the record existed"
    );
}

// Re-review finding 1: in shadow, as on main, a failed record write starts
// no tool-risk work and leaves no row.
#[tokio::test]
async fn in_shadow_a_failed_record_write_leaves_no_row() {
    let rows = Rows::default();
    let mut b = DepsBuilder::new();
    b.storage
        .expect_record_checkpoint()
        .returning(|_| Err(AppError::Storage("busy".into())));
    let written = Arc::clone(&rows);
    b.storage.expect_record_jev().returning(move |r| {
        written.lock().unwrap().extend_from_slice(r);
        Ok(())
    });
    b.storage.expect_update_jev_label().returning(|_, _| Ok(()));
    b.storage
        .expect_set_checkpoint_jev_cost()
        .returning(|_, _| Ok(()));
    b.tool_jev = Some(tool_jev(
        Arc::new(Answers("read_only", Arc::default())),
        label_client("read_only"),
    ));
    let result = run_action(
        &b.build(),
        &action_params("Grep", r#"{"pattern":"fn main"}"#),
        None,
    )
    .await;
    assert!(result.is_err());
    tokio::time::sleep(StdDuration::from_millis(300)).await;
    assert!(rows.lock().unwrap().is_empty());
}

// Re-review finding 3: the span's critical path is the gate's wait; when no
// record outcome arrives (cancelled, or the record write failed), nothing
// waited on the answer, so it is 0.
#[test]
fn the_critical_path_is_zero_when_no_outcome_arrives() {
    assert_eq!(tool_critical_path_ms(true, 120), 120);
    assert_eq!(tool_critical_path_ms(false, 120), 0);
}

// 070 live finding: the gate's risk patterns are written for commands and
// file edits; on any other tool a pattern word is just text, so the call goes
// to Jev and gets no pattern note.
#[tokio::test]
async fn on_a_non_hold_tool_with_a_pattern_word_goes_to_jev_and_gets_no_pattern_note() {
    let requests = Arc::new(Mutex::new(vec![]));
    let (result, rows) = gate_on(
        Arc::new(Answers("read_only", Arc::clone(&requests))),
        action_params("Grep", r#"{"pattern":"git push origin main"}"#),
    )
    .await;
    assert!(note(&result).is_none(), "{:?}", note(&result));
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_ne!(rows[0].outcome, JevOutcome::Excluded);
    assert!(!rows[0].applied);
}

// 070 review finding: a tool whose own name matches a risk pattern keeps the
// pattern note with no Jev request; only input-text matches go to Jev.
#[tokio::test]
async fn on_a_tool_whose_name_matches_a_pattern_keeps_the_pattern_note() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (result, rows) = gate_on(
        Arc::new(Counting(Arc::clone(&calls))),
        action_params("mcp__kaggle__push_kernel", r#"{"kernel":"x"}"#),
    )
    .await;
    assert_eq!(
        note(&result),
        Some(crate::checkpoint::tool_risk::pattern_note("mcp__kaggle__push_kernel").as_str())
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(rows[0].outcome, JevOutcome::Excluded);
}

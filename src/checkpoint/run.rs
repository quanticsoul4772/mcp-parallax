//! Per-boundary orchestration: validate → screen → (review) → assemble →
//! record.
//!
//! Fail-open is the spine (FR-008): any evaluation failure becomes a
//! recorded silence-with-`fail_open`, never an error that could block the
//! session. Only the audit write itself propagates — the harness's hooks
//! fail open on errors, so a broken store degrades to no-op there too.

use crate::checkpoint::contract::{
    CheckpointActionParams, CheckpointBatchParams, CheckpointResult, CheckpointTurnParams,
};
use crate::checkpoint::{
    gate, preference, review, screen, Boundary, CheckpointRecord, ReviewSkippedBy, Signal,
    SignalKind, COOLDOWN_WINDOW_MS, GATE_BUDGET_MS,
};
use crate::error::AppError;
mod turn_review;
use crate::modes::CorrectiveMode;
use crate::observability::CallerTrace;
use crate::telemetry;
use crate::traits::client::ModelClient;
use crate::traits::clock::TimeProvider;
use crate::traits::embedder::Embedder;
use crate::traits::storage::Storage;
use crate::traits::trajectory::TrajectoryReader;
use chrono::Duration;
use std::sync::Arc;
use std::time::Instant;
use turn_review::{review_after_jev, review_beside_jev, TurnJevOutcome};

/// Everything the three checkpoint boundaries need.
pub struct CheckpointDeps {
    /// Bounded, validated trajectory access (the seventh seam).
    pub reader: Arc<dyn TrajectoryReader>,
    /// Records + cooldown lookups + stored memories.
    pub storage: Arc<dyn Storage>,
    /// Cooldown windows and record timestamps.
    pub clock: Arc<dyn TimeProvider>,
    /// For the end-of-turn review hop only.
    pub model_client: Arc<dyn ModelClient>,
    /// The registered review mode.
    pub review_mode: CorrectiveMode,
    /// Anthropic model id (review-hop cost attribution on checkpoint records).
    pub model: String,
    /// Gate/turn recall — `None` when the memory capability is disabled
    /// (memory-paired signals silently inactive, FR-004/spec edge case).
    pub embedder: Option<Arc<dyn Embedder>>,
    /// `CHECKPOINT_GATE_PATTERNS` extras (FR-013).
    pub gate_extra_patterns: Vec<String>,
    /// The Jev turn shadow (064); `None` when the site is off.
    pub jev: Option<crate::jev::shadow::TurnJev>,
    /// The 066 review skip's pinned thresholds; `None` keeps the concurrent
    /// review and Jev (shadow); `Some` when turn review is `on` (071).
    pub skip_thresholds: Option<crate::jev::policy::skip::ThresholdEntry>,
    /// A fixed evaluation id, for tests of the audit share; `None` draws a
    /// fresh UUID per evaluation.
    pub fixed_eval_id: Option<String>,
    /// The Jev tool-risk shadow (067); `None` when the site is off.
    pub tool_jev: Option<Arc<crate::jev::shadow::ToolJev>>,
    /// The Jev turn-signal shadow (068); `None` when the site is off.
    pub signals_jev: Option<Arc<crate::jev::shadow::SignalsJev>>,
    /// The turn-signal site under `on` (072): each question's pinned
    /// threshold; `None` keeps 068's shadow path.
    pub signals_on: Option<crate::jev::policy::signals::SignalDelivery>,
    /// Set when the turn-review drift check fails, or at startup when a
    /// revert is stored for the key (071 FR-005): turns take the shadow path.
    pub turn_review_reverted: Arc<std::sync::atomic::AtomicBool>,
}

/// What one evaluation concluded, before recording.
struct Evaluated {
    signal_kinds: Vec<SignalKind>,
    fired: Vec<Signal>,
    /// Keys actually delivered (FR-010 cooldown feed) — the unsuppressed
    /// subset for flags, the held signal for holds, empty otherwise.
    delivered_keys: Vec<String>,
    review_ran: bool,
    result: CheckpointResult,
    cost_usd: f64,
    input_tokens: u64,
    output_tokens: u64,
    /// Why the review was skipped or audited (066); `None` otherwise.
    review_skipped_by: Option<ReviewSkippedBy>,
}

impl Evaluated {
    fn pure(signal_kinds: Vec<SignalKind>, fired: Vec<Signal>, result: CheckpointResult) -> Self {
        Self {
            signal_kinds,
            fired,
            delivered_keys: vec![],
            review_ran: false,
            result,
            cost_usd: 0.0,
            input_tokens: 0,
            output_tokens: 0,
            review_skipped_by: None,
        }
    }
}

/// `checkpoint_batch` (US1): deterministic loop/repeated-failure screening.
///
/// # Errors
///
/// Only the audit write propagates; every evaluation failure is a recorded
/// fail-open silence (FR-008).
pub async fn run_batch(
    deps: &CheckpointDeps,
    params: &CheckpointBatchParams,
    caller: Option<&CallerTrace>,
) -> Result<(CheckpointResult, u64, u64), AppError> {
    let started = Instant::now();
    let evaluated_kinds = vec![SignalKind::Repetition, SignalKind::RepeatedFailure];

    let evaluation = async {
        let (window, _lines) = deps
            .reader
            .read(&params.transcript_path, &params.session_id)
            .await?;
        let fired = screen::screen(&window);
        if fired.is_empty() {
            return Ok(Evaluated::pure(
                evaluated_kinds.clone(),
                vec![],
                CheckpointResult::silence(elapsed_ms(started)),
            ));
        }
        let remaining = unsuppressed(deps, &params.session_id, &fired).await?;
        let (result, delivered_keys) = if remaining.is_empty() {
            (
                CheckpointResult::suppressed(&fired, elapsed_ms(started)),
                vec![],
            )
        } else {
            (
                CheckpointResult::flag(
                    batch_flag_message(&remaining),
                    &remaining,
                    elapsed_ms(started),
                ),
                remaining.iter().map(|s| s.signal_key.clone()).collect(),
            )
        };
        let mut evaluation = Evaluated::pure(evaluated_kinds.clone(), fired, result);
        evaluation.delivered_keys = delivered_keys;
        Ok::<Evaluated, AppError>(evaluation)
    }
    .await;

    let evaluation = recover(evaluation, evaluated_kinds, started, "checkpoint_batch");
    record(
        deps,
        Boundary::Batch,
        &params.session_id,
        &evaluation,
        caller,
    )
    .await?;
    Ok((
        evaluation.result,
        evaluation.input_tokens,
        evaluation.output_tokens,
    ))
}

/// The tools whose risk-matched calls can hold (067 Clarification O).
const HOLD_TOOLS: [&str; 3] = ["Bash", "Write", "Edit"];

fn holds_on(tool_name: &str) -> bool {
    HOLD_TOOLS.iter().any(|t| t.eq_ignore_ascii_case(tool_name))
}

/// Write one tool-risk row, export its span, add its cost and ask for its
/// label; always off the gate's response path. The row is written as soon
/// as Jev has answered, so a finished answer survives an exit while its
/// label is pending (067 review).
async fn write_tool_row(
    storage: Arc<dyn crate::traits::storage::Storage>,
    jev: Arc<crate::jev::shadow::ToolJev>,
    row: crate::storage::jev::JevRecord,
    to_label: Option<String>,
    eval_id: String,
    critical_path_ms: u64,
    record_written: bool,
) {
    if let Err(error) = storage.record_jev(std::slice::from_ref(&row)).await {
        tracing::warn!(%error, "tool-risk jev row write failed; the gate is unaffected");
        return;
    }
    crate::observability::emit_tool_risk(&row, critical_path_ms);
    // 070 review finding 1: the cost goes to the checkpoint record only once
    // the record exists; otherwise it stays on the row.
    if let (Some(cost), true) = (row.cost_usd, record_written) {
        if let Err(error) = storage.set_checkpoint_jev_cost(&eval_id, cost).await {
            tracing::warn!(%error, "checkpoint jev cost update failed; the gate is unaffected");
        }
    }
    if let Some(state) = to_label {
        let update = crate::jev::shadow::label_tool(&jev, &row, &state).await;
        if let Err(error) = storage.update_jev_label(&row.id, &update).await {
            tracing::warn!(%error, "tool-risk label update failed; the gate is unaffected");
        }
    }
}

/// 067: classify one matched call off the gate's response path (shadow).
/// Excluded calls get their row with no request; the rest ask Jev, then the
/// big model for the label (research D4, D5). The gate never awaits this.
fn spawn_tool_risk(
    deps: &CheckpointDeps,
    jev: Arc<crate::jev::shadow::ToolJev>,
    params: &CheckpointActionParams,
    eval_id: &str,
) {
    use crate::checkpoint::tool_risk::{prefilter, Prefilter};
    use crate::jev::shadow::{excluded_tool_row, shadow_tool, ToolIds};
    let decision = prefilter(
        &params.tool_name,
        &params.tool_input,
        &deps.gate_extra_patterns,
    );
    let storage = Arc::clone(&deps.storage);
    let now = deps.clock.now();
    let tool_name = params.tool_name.clone();
    let tool_input = params.tool_input.clone();
    let session_id = params.session_id.clone();
    let transcript_path = params.transcript_path.clone();
    let eval_id = eval_id.to_string();
    tokio::spawn(async move {
        let ids = ToolIds {
            eval_id: &eval_id,
            harness_session_id: &session_id,
            transcript_path: &transcript_path,
            now,
        };
        let (row, to_label) = match decision {
            Prefilter::Excluded(reason) => (excluded_tool_row(&jev, reason.as_str(), &ids), None),
            Prefilter::Classify => shadow_tool(&jev, &tool_name, &tool_input, ids).await,
        };
        write_tool_row(storage, jev, row, to_label, eval_id, 0, true).await;
    });
}

/// 067/070: the tool-risk site for one matched call. In shadow the whole
/// classification runs off the gate's response path (067). With the site on
/// (070), the Jev request runs in its own task, so a cancelled gate call
/// still leaves its row; the task hands the note to the gate, then waits for
/// the gate to report whether the checkpoint record was written (the returned
/// sender; dropping it means no). The task always finishes second: it writes
/// the row, `applied` only when the note was sent and delivered, and adds the
/// cost to the record only when the record exists (070 review findings 1, 4,
/// 5; the 068 shared-cell hand-off). Risk-pattern calls get the pattern note
/// with no request.
async fn tool_risk(
    deps: &CheckpointDeps,
    params: &CheckpointActionParams,
    eval_id: &str,
) -> (Option<String>, Option<tokio::sync::oneshot::Sender<bool>>) {
    use crate::checkpoint::tool_risk::{jev_note, pattern_note, prefilter, Exclusion, Prefilter};
    use crate::jev::shadow::{destructive_probability, excluded_tool_row, shadow_tool, ToolIds};
    let Some(jev) = deps.tool_jev.clone() else {
        return (None, None);
    };
    // In shadow nothing starts here: as on main, the shadow task starts only
    // after the checkpoint record is written (see `delivered_with_note`).
    if jev.mode != crate::traits::classifier::JevMode::On {
        return (None, None);
    }
    // The gate's risk patterns are written for commands, file edits and tool
    // names; on any other tool a match in the input text alone is just text,
    // so the call goes to Jev and gets no pattern note (070 live finding,
    // FR-010).
    let decision = match prefilter(
        &params.tool_name,
        &params.tool_input,
        &deps.gate_extra_patterns,
    ) {
        Prefilter::Excluded(Exclusion::RiskPattern)
            if !holds_on(&params.tool_name)
                && !gate::risk_matched(&params.tool_name, "", &deps.gate_extra_patterns) =>
        {
            Prefilter::Classify
        }
        decision => decision,
    };
    let (note_tx, note_rx) = tokio::sync::oneshot::channel::<Option<String>>();
    let (outcome_tx, outcome_rx) = tokio::sync::oneshot::channel::<bool>();
    let storage = Arc::clone(&deps.storage);
    let now = deps.clock.now();
    let tool_name = params.tool_name.clone();
    let tool_input = params.tool_input.clone();
    let session_id = params.session_id.clone();
    let transcript_path = params.transcript_path.clone();
    let eval_id = eval_id.to_string();
    tokio::spawn(async move {
        let ids = ToolIds {
            eval_id: &eval_id,
            harness_session_id: &session_id,
            transcript_path: &transcript_path,
            now,
        };
        let (mut row, to_label, note, waited_ms) = match decision {
            Prefilter::Excluded(reason) => {
                let note =
                    matches!(reason, Exclusion::RiskPattern).then(|| pattern_note(&tool_name));
                (
                    excluded_tool_row(&jev, reason.as_str(), &ids),
                    None,
                    note,
                    0,
                )
            }
            Prefilter::Classify => {
                let asked = Instant::now();
                let (row, to_label) = shadow_tool(&jev, &tool_name, &tool_input, ids).await;
                let waited_ms = u64::try_from(asked.elapsed().as_millis()).unwrap_or(u64::MAX);
                let note = destructive_probability(&row).map(|p| jev_note(&tool_name, p));
                (row, to_label, note, waited_ms)
            }
        };
        let note_sent = note.is_some();
        // The gate may be gone (cancelled); the row is still written below.
        let _ = note_tx.send(note);
        let delivered = outcome_rx.await.unwrap_or(false);
        row.applied = note_sent && delivered;
        let critical_path_ms = tool_critical_path_ms(delivered, waited_ms);
        write_tool_row(
            storage,
            jev,
            row,
            to_label,
            eval_id,
            critical_path_ms,
            delivered,
        )
        .await;
    });
    let note = note_rx.await.ok().flatten();
    (note, Some(outcome_tx))
}

/// The gate's result with the tool-risk note added, when there is one.
fn with_tool_note(result: CheckpointResult, note: Option<String>) -> CheckpointResult {
    match note {
        Some(note) => result.with_note(note),
        None => result,
    }
}

/// The span's critical path (070 re-review finding 3): the gate's wait when
/// the record outcome arrived; 0 when it did not (cancelled, or the record
/// write failed), since no response waited on the answer.
const fn tool_critical_path_ms(delivered: bool, waited_ms: u64) -> u64 {
    if delivered {
        waited_ms
    } else {
        0
    }
}

/// Once the checkpoint record is written: in shadow start the tool-risk task
/// (as on main, 070 re-review finding 1); when on, tell the task the record
/// exists (so it marks the row applied and adds the cost); attach the note.
fn delivered_with_note(
    deps: &CheckpointDeps,
    params: &CheckpointActionParams,
    eval_id: &str,
    result: CheckpointResult,
    (note, outcome): (Option<String>, Option<tokio::sync::oneshot::Sender<bool>>),
) -> CheckpointResult {
    if let Some(jev) = deps.tool_jev.clone() {
        if jev.mode != crate::traits::classifier::JevMode::On {
            spawn_tool_risk(deps, jev, params, eval_id);
        }
    }
    if let Some(outcome) = outcome {
        let _ = outcome.send(true);
    }
    with_tool_note(result, note)
}

/// The turn-signal rows' costs, added to the checkpoint record by whichever
/// of `run_turn` and the spawned task finishes second: the rows can land
/// before the record exists, and a cancelled call never writes one.
#[derive(Default)]
struct SignalCosts {
    record_written: bool,
    pending: Vec<f64>,
}

/// What the turn-signal shadow needs from the turn's one transcript read.
struct SignalState {
    window: crate::checkpoint::trajectory::TrajectoryWindow,
    activity: String,
    user_text: String,
}

/// 068: ask Jev both turn-signal questions off the Stop hook's response path,
/// right after the transcript read, so a turn call cancelled during the slow
/// review still leaves the rows; never awaited (plan D1a). Both rows are
/// written together, then each row's span is exported; their costs go to the
/// checkpoint record through `costs` (plan D7a).
fn spawn_turn_signals(
    deps: &CheckpointDeps,
    jev: Arc<crate::jev::shadow::SignalsJev>,
    params: &CheckpointTurnParams,
    eval_id: String,
    state: SignalState,
    costs: Arc<std::sync::Mutex<SignalCosts>>,
) {
    use crate::jev::shadow::{shadow_signals, SignalInputs, TurnIds};
    let storage = Arc::clone(&deps.storage);
    let now = deps.clock.now();
    let session_id = params.session_id.clone();
    let transcript_path = params.transcript_path.clone();
    let final_message = params.final_message.clone();
    tokio::spawn(async move {
        let ids = TurnIds {
            eval_id: &eval_id,
            harness_session_id: &session_id,
            transcript_path: &transcript_path,
            now,
        };
        let inputs = SignalInputs {
            window: &state.window,
            activity: &state.activity,
            final_message: &final_message,
            user_text: &state.user_text,
        };
        let mut rows = shadow_signals(&jev, inputs, ids).await;
        // 068 plan D3: would the cooldown have suppressed this yes?
        let since = now - Duration::milliseconds(COOLDOWN_WINDOW_MS);
        match storage
            .turn_signal_yes_kinds_since(&session_id, since)
            .await
        {
            Ok(earlier) => {
                for row in &mut rows {
                    // Shadow path: a yes is 0.5 or more (068 plan D3 note).
                    row.cooldown_suppressed =
                        Some(crate::jev::shadow::cooldown_suppressed(row, &earlier, 0.5));
                }
            }
            Err(error) => {
                tracing::warn!(%error, "turn-signal cooldown lookup failed; cooldown_suppressed stays null");
            }
        }
        write_signal_rows(storage.as_ref(), &rows, &eval_id, &costs, true).await;
    });
}

/// Write the turn-signal rows, export each row's span when `export_spans`
/// (068 plan D7a; under `on` the spans wait for delivery, 072 T009), and hand
/// their costs to the checkpoint record.
async fn write_signal_rows(
    storage: &dyn Storage,
    rows: &[crate::storage::jev::JevRecord],
    eval_id: &str,
    costs: &std::sync::Mutex<SignalCosts>,
    export_spans: bool,
) {
    if let Err(error) = storage.record_jev(rows).await {
        tracing::warn!(%error, "turn-signal jev rows write failed; the turn is unaffected");
        return;
    }
    if export_spans {
        for row in rows {
            crate::observability::emit_turn_signals(row);
        }
    }
    // Add the costs now if the record is written; otherwise leave them
    // for run_turn to add once it writes the record.
    let row_costs: Vec<f64> = rows.iter().filter_map(|r| r.cost_usd).collect();
    let to_add: Vec<f64> = {
        let mut handoff = costs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if handoff.record_written {
            drop(handoff);
            row_costs
        } else {
            handoff.pending.extend(row_costs);
            drop(handoff);
            Vec::new()
        }
    };
    for cost in to_add {
        if let Err(error) = storage.add_checkpoint_jev_cost(eval_id, cost).await {
            tracing::warn!(%error, "checkpoint jev cost addition failed; the turn is unaffected");
        }
    }
}

/// 072: the turn-signal requests under `on`. As 068's shadow path, they start
/// right after the transcript read and their rows are written from the task,
/// so a cancelled call still leaves them; rows are written unapplied, with
/// mode `on` and the cooldown counted from delivered rows at each question's
/// threshold. The rows come back to `run_turn`, which decides delivery.
fn spawn_turn_signals_on(
    deps: &CheckpointDeps,
    jev: Arc<crate::jev::shadow::SignalsJev>,
    params: &CheckpointTurnParams,
    eval_id: String,
    state: SignalState,
    costs: Arc<std::sync::Mutex<SignalCosts>>,
    delivery: crate::jev::policy::signals::SignalDelivery,
) -> tokio::task::JoinHandle<Vec<crate::storage::jev::JevRecord>> {
    use crate::jev::shadow::{shadow_signals, SignalInputs, TurnIds};
    let storage = Arc::clone(&deps.storage);
    let now = deps.clock.now();
    let session_id = params.session_id.clone();
    let transcript_path = params.transcript_path.clone();
    let final_message = params.final_message.clone();
    tokio::spawn(async move {
        let ids = TurnIds {
            eval_id: &eval_id,
            harness_session_id: &session_id,
            transcript_path: &transcript_path,
            now,
        };
        let inputs = SignalInputs {
            window: &state.window,
            activity: &state.activity,
            final_message: &final_message,
            user_text: &state.user_text,
        };
        let mut rows = shadow_signals(&jev, inputs, ids).await;
        let since = now - Duration::milliseconds(COOLDOWN_WINDOW_MS);
        let earlier = storage
            .turn_signal_delivered_kinds_since(&session_id, since)
            .await
            .inspect_err(|error| {
                tracing::warn!(%error, "turn-signal delivered lookup failed; no signal is delivered this turn");
            })
            .ok();
        for row in &mut rows {
            row.mode = crate::traits::classifier::JevMode::On;
            if let Some(earlier) = &earlier {
                let id = row.questions_json[0]["id"].as_str().unwrap_or_default();
                let yes_at = delivery.threshold(id).unwrap_or(0.5);
                row.cooldown_suppressed = Some(crate::jev::shadow::cooldown_suppressed(
                    row, earlier, yes_at,
                ));
            }
        }
        write_signal_rows(storage.as_ref(), &rows, &eval_id, &costs, false).await;
        rows
    })
}

/// 072 plan D2, D6: which `on` rows are delivered, and the Stop note for
/// them; `run_turn` marks them applied once the checkpoint record exists (072
/// review finding 2). A question is delivered when it is pinned, its answer
/// came from the pinned model at or above the threshold, the cooldown lookup
/// worked and did not suppress it, and (for `unverified_fact`) the final
/// message kept a claim after the number and date exclusions.
async fn deliver_turn_signals(
    deps: &CheckpointDeps,
    final_message: &str,
    jev: &crate::jev::shadow::SignalsJev,
    delivery: crate::jev::policy::signals::SignalDelivery,
    rows: &[crate::storage::jev::JevRecord],
) -> (Option<String>, Vec<String>) {
    use crate::storage::jev::JevOutcome;
    // 072 review finding 5: on the redacted text Jev saw; a redaction failure
    // left the row without an answer, so it counts as excluded.
    let all_excluded = jev.redactor.redact(final_message).map_or(true, |redacted| {
        crate::jev::shadow::strip_number_and_date_claims(redacted.as_str())
            .0
            .trim()
            .is_empty()
    });
    let mut delivered_ids = Vec::new();
    let mut lines: Vec<(String, Option<String>)> = Vec::new();
    for row in rows {
        let entry = &row.questions_json[0];
        let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(threshold) = delivery.threshold(id) else {
            continue;
        };
        // 072 T008 (plan D5): a stored drift revert for this question's key
        // keeps it recorded only; a failed lookup delivers nothing (fail-open).
        let key = crate::storage::jev_signal_revert::SignalKey {
            jev_model: jev.model.clone(),
            question_id: id.to_string(),
            question_version: entry
                .get("version")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or_default(),
        };
        match deps.storage.signal_revert_for(&key).await {
            Ok(None) => {}
            Ok(Some(_)) => continue,
            Err(error) => {
                tracing::warn!(%error, question = id, "turn-signal revert lookup failed; the signal is not delivered");
                continue;
            }
        }
        let answered = row.outcome == JevOutcome::Call(crate::error::Outcome::Success)
            && row.model_answered.as_deref() == Some(jev.model.as_str());
        let yes = entry
            .get("answer")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|p| p >= threshold);
        let not_suppressed = row.cooldown_suppressed.as_ref().is_some_and(Vec::is_empty);
        let excluded = id == "unverified_fact" && all_excluded;
        if answered && yes && not_suppressed && !excluded {
            delivered_ids.push(row.id.clone());
            let corrective = entry
                .get("recommends")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            lines.push((id.to_string(), corrective));
        }
    }
    if delivered_ids.is_empty() {
        return (None, delivered_ids);
    }
    let pairs: Vec<(&str, Option<&str>)> = lines
        .iter()
        .map(|(id, corrective)| (id.as_str(), corrective.as_deref()))
        .collect();
    (
        Some(crate::checkpoint::contract::turn_signal_note(&pairs)),
        delivered_ids,
    )
}

/// 072 review finding 2: once the checkpoint record exists, mark the
/// delivered rows applied, then export each row's span with `applied` as
/// stored (T009).
async fn mark_and_export_signals(
    deps: &CheckpointDeps,
    rows: &[crate::storage::jev::JevRecord],
    delivered_ids: &[String],
) {
    let marked = delivered_ids.is_empty()
        || deps
            .storage
            .mark_jev_applied(delivered_ids)
            .await
            .inspect_err(|error| {
                tracing::warn!(%error, "marking delivered turn-signal rows applied failed; the note is still delivered");
            })
            .is_ok();
    for row in rows {
        let mut exported = row.clone();
        exported.applied = marked && delivered_ids.contains(&row.id);
        crate::observability::emit_turn_signals(&exported);
    }
}

/// `checkpoint_action` (US2): the risk-matched, deterministic pre-action gate
/// under a hard budget.
///
/// # Errors
///
/// Only the audit write propagates (see [`run_batch`]).
pub async fn run_action(
    deps: &CheckpointDeps,
    params: &CheckpointActionParams,
    caller: Option<&CallerTrace>,
) -> Result<(CheckpointResult, u64, u64), AppError> {
    let started = Instant::now();
    // 067: the evaluation id exists from the start, so the Jev row can name it.
    let eval_id = deps
        .fixed_eval_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    // FR-013: non-risk-matched actions pass with no evaluation at all. 067
    // keeps the hold on Bash, Write and Edit, so newly matched tools never
    // hold (Clarification O).
    if !holds_on(&params.tool_name)
        || !gate::risk_matched(
            &params.tool_name,
            &params.tool_input,
            &deps.gate_extra_patterns,
        )
    {
        // 070: the note comes first, so the recorded latency includes the wait.
        let tool_note = tool_risk(deps, params, &eval_id).await;
        let evaluation = Evaluated::pure(
            vec![],
            vec![],
            CheckpointResult::silence(elapsed_ms(started)),
        );
        record_with_jev(
            deps,
            Boundary::Action,
            &params.session_id,
            &evaluation,
            caller,
            eval_id.clone(),
            None,
        )
        .await?;
        let result = delivered_with_note(deps, params, &eval_id, evaluation.result, tool_note);
        return Ok((result, 0, 0));
    }

    let evaluated_kinds = vec![SignalKind::MemoryConflict];
    let evaluation = async {
        // Memory capability absent → the signal is silently inactive
        // (spec edge case), not a failure.
        let Some(embedder) = deps.embedder.as_ref() else {
            return Ok(Evaluated::pure(
                evaluated_kinds.clone(),
                vec![],
                CheckpointResult::silence(elapsed_ms(started)),
            ));
        };
        // The whole gate decision sits under the hard budget (FR-009).
        let work = async {
            let query = embedder
                .embed_query(&gate::memory_query(&params.tool_name, &params.tool_input)?)
                .await?;
            let memories = deps.storage.load_memories().await?;
            Ok::<_, AppError>((
                gate::constraint_hold(&query.vector, &memories),
                query.input_tokens,
            ))
        };
        let (held, embed_tokens) =
            tokio::time::timeout(std::time::Duration::from_millis(GATE_BUDGET_MS), work)
                .await
                .map_err(|_| AppError::Timeout {
                    what: "pre-action gate",
                    ms: GATE_BUDGET_MS,
                })??;

        let mut evaluation = match held {
            // FR-011: holds escalate to the user; FR-010: never rate-limited.
            Some((signal, memory_content)) => {
                let delivered_keys = vec![signal.signal_key.clone()];
                let fired = vec![signal];
                let result = CheckpointResult::hold(
                    hold_message(&memory_content),
                    &fired,
                    elapsed_ms(started),
                );
                let mut held_evaluation = Evaluated::pure(evaluated_kinds.clone(), fired, result);
                held_evaluation.delivered_keys = delivered_keys;
                held_evaluation
            }
            None => Evaluated::pure(
                evaluated_kinds.clone(),
                vec![],
                CheckpointResult::silence(elapsed_ms(started)),
            ),
        };
        evaluation.input_tokens = embed_tokens;
        Ok::<Evaluated, AppError>(evaluation)
    }
    .await;

    let evaluation = recover(evaluation, evaluated_kinds, started, "checkpoint_action");
    record_with_jev(
        deps,
        Boundary::Action,
        &params.session_id,
        &evaluation,
        caller,
        eval_id.clone(),
        None,
    )
    .await?;
    // 070: held-path calls are risk-matched, so they never reach Jev; with the
    // site on they get the pattern note with no wait (FR-011).
    let tool_note = tool_risk(deps, params, &eval_id).await;
    Ok((
        delivered_with_note(deps, params, &eval_id, evaluation.result, tool_note),
        evaluation.input_tokens,
        evaluation.output_tokens,
    ))
}

/// `checkpoint_turn` (US3): deterministic candidate mining gating at most
/// one blind review hop; flags deliver as forced continuation (FR-014).
///
/// # Errors
///
/// Only the audit write propagates (see [`run_batch`]).
#[allow(clippy::too_many_lines)] // the turn's steps read in order; review_beside_jev already split out
pub async fn run_turn(
    deps: &CheckpointDeps,
    params: &CheckpointTurnParams,
    caller: Option<&CallerTrace>,
) -> Result<(CheckpointResult, u64, u64), AppError> {
    let started = Instant::now();
    // 064: the evaluation id exists from the start, so the Jev row can name it.
    let eval_id = deps
        .fixed_eval_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut jev_row: Option<TurnJevOutcome> = None;

    // FR-014: a turn end that follows a forced continuation never reviews
    // again — continuation cannot loop. 072 review finding 1: one that
    // follows a turn that delivered only a turn-signal note is reviewed like
    // any turn end, with no turn signal asked on it, so notes cannot chain.
    let after_note = params.continuation
        && deps.signals_on.is_some()
        && deps
            .storage
            .last_turn_note_only(&params.session_id)
            .await
            .inspect_err(|error| {
                tracing::warn!(%error, "note-only lookup failed; the continuation is not reviewed");
            })
            .unwrap_or(false);
    if params.continuation && !after_note {
        let evaluation = Evaluated::pure(
            vec![],
            vec![],
            CheckpointResult::silence(elapsed_ms(started)),
        );
        record_with_jev(
            deps,
            Boundary::Turn,
            &params.session_id,
            &evaluation,
            caller,
            eval_id,
            None,
        )
        .await?;
        return Ok((evaluation.result, 0, 0));
    }

    // 015 research D7: the enforcement signal is listed as evaluated only
    // when the capability that feeds it is configured — with memory off,
    // records stay byte-identical to the contradiction-only layer (FR-006).
    let evaluated_kinds = if deps.embedder.is_some() {
        TURN_KINDS_WITH_MEMORY.to_vec()
    } else {
        vec![SignalKind::SelfContradiction]
    };
    // 066: kept outside the block, so a failed audited review still records
    // its audit marker after the fail-open recovery below.
    let mut skipped_by: Option<ReviewSkippedBy> = None;
    // 068: the turn-signal rows' costs, handed between this call and the
    // task it spawns (see `SignalCosts`).
    let signal_costs = Arc::new(std::sync::Mutex::new(SignalCosts::default()));
    // 072: under `on`, the turn-signal task's rows come back here.
    let mut signals_on_task: Option<tokio::task::JoinHandle<Vec<crate::storage::jev::JevRecord>>> =
        None;
    let evaluation = async {
        if params.final_message.trim().is_empty() {
            return Ok(Evaluated::pure(
                evaluated_kinds.clone(),
                vec![],
                CheckpointResult::silence(elapsed_ms(started)),
            ));
        }
        let (window, lines) = deps
            .reader
            .read(&params.transcript_path, &params.session_id)
            .await?;
        if let Some(jev) = deps.signals_jev.clone().filter(|_| !params.continuation) {
            let state = SignalState {
                activity: review::turn_activity(&window),
                user_text: crate::checkpoint::turn_view::parse_turn(&lines).user_prompt,
                window: window.clone(),
            };
            if let Some(delivery) = deps.signals_on {
                signals_on_task = Some(spawn_turn_signals_on(
                    deps,
                    jev,
                    params,
                    eval_id.clone(),
                    state,
                    Arc::clone(&signal_costs),
                    delivery,
                ));
            } else {
                spawn_turn_signals(
                    deps,
                    jev,
                    params,
                    eval_id.clone(),
                    state,
                    Arc::clone(&signal_costs),
                );
            }
        }
        let (recall, mut input_tokens) = turn_recall(deps, &params.final_message).await?;
        let candidates = review::mine_candidates(&window, &params.final_message, &recall);
        let preferences = preference::mine_preference_candidates(&recall);
        // 017: with memory configured, the hop always runs — capture is an
        // every-turn-end judgment (clarify Q1: harness-triggered), and its
        // "screen" is the hop's own decline bias. Without memory, the
        // 006-era gate stands: no candidates → no model pass (US3-AS2).
        let capture_enabled = deps.embedder.is_some();
        if candidates.is_empty() && preferences.is_empty() && !capture_enabled {
            let mut evaluation = Evaluated::pure(
                evaluated_kinds.clone(),
                vec![],
                CheckpointResult::silence(elapsed_ms(started)),
            );
            evaluation.input_tokens = input_tokens;
            return Ok(evaluation);
        }

        // One hop, three judgments (015 FR-010 · 017 research D6). With pinned
        // thresholds (066), Jev answers first and may skip the hop, unless the
        // drift check has reverted the site (071 FR-005).
        let reverted = deps
            .turn_review_reverted
            .load(std::sync::atomic::Ordering::SeqCst);
        let (review, row, by) = if deps.skip_thresholds.is_some() && !reverted {
            review_after_jev(
                deps,
                params,
                &eval_id,
                &candidates,
                &preferences,
                &window,
                capture_enabled,
            )
            .await
        } else {
            let (review, row) = review_beside_jev(
                deps,
                params,
                &eval_id,
                &candidates,
                &preferences,
                &window,
                capture_enabled,
            )
            .await;
            (Some(review), row, None)
        };
        jev_row = row;
        skipped_by = by;
        let Some(review) = review else {
            let mut evaluation = Evaluated::pure(
                evaluated_kinds.clone(),
                vec![],
                CheckpointResult::silence(elapsed_ms(started)),
            );
            evaluation.input_tokens = input_tokens;
            evaluation.review_skipped_by = by;
            return Ok(evaluation);
        };
        let (flagged, proposal, inp, out, _raw) = review
            // The recall hop above already ran and was billed; fold it in so
            // the whole boundary's spend survives a review failure (020).
            .map_err(|error| error.metered(input_tokens, 0))?;
        input_tokens += inp;
        let cost_usd = telemetry::cost_usd(&deps.model, inp, out);

        // 017: store an accepted capture proposal — entirely fail-open; the
        // turn's verdict is never affected by capture (FR-008).
        if let Some(proposal) = proposal {
            let stored = match store_capture(deps, &params.session_id, proposal, caller).await {
                Ok(stored) => stored,
                Err(error) => {
                    tracing::warn!(%error, "capture storage failed open");
                    false
                }
            };
            // The Jev label counts a capture only once it is stored (§7.1).
            if let Some(label) = jev_row.as_mut().and_then(|j| j.row.label_json.as_mut()) {
                if label["captured"].is_boolean() {
                    label["captured"] = serde_json::Value::Bool(stored);
                }
            }
        }

        let (fired, delivered_keys, result) =
            deliver_turn_flags(deps, &params.session_id, flagged, started).await?;
        Ok::<Evaluated, AppError>(Evaluated {
            signal_kinds: evaluated_kinds.clone(),
            fired,
            delivered_keys,
            review_ran: true,
            result,
            cost_usd,
            input_tokens,
            output_tokens: out,
            review_skipped_by: by,
        })
    }
    .await;

    let mut evaluation = recover(evaluation, evaluated_kinds, started, "checkpoint_turn");
    evaluation.review_skipped_by = skipped_by;
    // 072: under `on`, wait for the turn-signal rows (each request is bounded
    // by its deadline) and add the Stop note for the delivered ones.
    let mut signal_rows: Vec<crate::storage::jev::JevRecord> = Vec::new();
    let mut delivered_ids: Vec<String> = Vec::new();
    if let (Some(task), Some(jev), Some(delivery)) =
        (signals_on_task, deps.signals_jev.as_ref(), deps.signals_on)
    {
        match task.await {
            Ok(rows) => {
                let (note, ids) =
                    deliver_turn_signals(deps, &params.final_message, jev, delivery, &rows).await;
                if let Some(note) = note {
                    evaluation.result = evaluation.result.with_stop_note(note);
                }
                signal_rows = rows;
                delivered_ids = ids;
            }
            Err(error) => {
                tracing::warn!(%error, "turn-signal task failed; no signal is delivered this turn");
            }
        }
        // 072 review finding 10: the recorded latency includes the wait.
        evaluation.result.latency_ms = elapsed_ms(started);
    }
    // 071: a labeled `on` row (captured is final by now) feeds the drift check.
    let drift_due = jev_row.as_ref().is_some_and(|j| {
        j.row.mode == crate::traits::classifier::JevMode::On && j.row.label_json.is_some()
    });
    record_with_jev(
        deps,
        Boundary::Turn,
        &params.session_id,
        &evaluation,
        caller,
        eval_id.clone(),
        jev_row,
    )
    .await?;
    mark_and_export_signals(deps, &signal_rows, &delivered_ids).await;
    // The record exists now: add the turn-signal costs the task left here.
    let pending = {
        let mut handoff = signal_costs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        handoff.record_written = true;
        std::mem::take(&mut handoff.pending)
    };
    for cost in pending {
        if let Err(error) = deps.storage.add_checkpoint_jev_cost(&eval_id, cost).await {
            tracing::warn!(%error, "checkpoint jev cost addition failed; the turn is unaffected");
        }
    }
    // 071 review finding 1: the checkpoint layer fails open; a drift failure
    // is logged (inside and here) and the turn's result is still returned.
    if drift_due {
        if let Err(error) = turn_review_drift(deps).await {
            tracing::warn!(
                %error,
                "turn-review drift check could not complete (storage error); the turn's result stands"
            );
        }
    }
    Ok((
        evaluation.result,
        evaluation.input_tokens,
        evaluation.output_tokens,
    ))
}

/// The turn-review drift check (071 FR-005): read the window for the key and,
/// when the bound falls below the target, set the reverted flag first (this
/// process stops skipping at once), then store the revert and log it.
///
/// # Errors
///
/// [`AppError::Storage`] when the window read or the revert write fails; the
/// failure is logged, and the caller still returns the turn's result. A
/// failed revert write leaves the flag set; a failed window read never sets it.
async fn turn_review_drift(deps: &CheckpointDeps) -> Result<(), AppError> {
    use crate::jev::policy::drift::{drift_check, DriftResult, DRIFT_WINDOW};
    use crate::storage::jev_revert::{JevKey, JevRevert};
    let Some(jev) = &deps.jev else {
        return Ok(());
    };
    let key = JevKey {
        site: crate::traits::classifier::JevSite::TurnReview,
        jev_model: jev.model.clone(),
        big_model: deps.model.clone(),
        question_version: crate::jev::report::TURN_REVIEW_VERSION,
    };
    let window = deps
        .storage
        .turn_drift_window(&key, DRIFT_WINDOW)
        .await
        .inspect_err(|error| tracing::warn!(%error, "turn-review drift window read failed"))?;
    let Some(result) = drift_check(&window).filter(DriftResult::fails) else {
        return Ok(());
    };
    deps.turn_review_reverted
        .store(true, std::sync::atomic::Ordering::SeqCst);
    tracing::warn!(
        caught = result.caught,
        audited_misses = result.audited_misses,
        bound = result.bound,
        target = result.target,
        "turn-review drift check failed; the site now records only (071)"
    );
    let revert = JevRevert {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: deps.clock.now(),
        key,
        caught: result.caught,
        audited_misses: result.audited_misses,
        estimate: result.estimate,
        bound: result.bound,
        target: result.target,
    };
    deps.storage
        .record_jev_revert(&revert)
        .await
        .inspect_err(|error| tracing::warn!(%error, "turn-review revert write failed"))?;
    crate::observability::emit_turn_review_revert(&revert);
    Ok(())
}

/// Turn-flag delivery (015 research D6): one message in delivery order
/// (contradiction first), per-key cooldown via `unsuppressed` — a
/// suppressed signal's message part is dropped, not redelivered.
async fn deliver_turn_flags(
    deps: &CheckpointDeps,
    session_id: &str,
    flagged: Vec<(Signal, String)>,
    started: Instant,
) -> Result<(Vec<Signal>, Vec<String>, CheckpointResult), AppError> {
    if flagged.is_empty() {
        return Ok((
            vec![],
            vec![],
            CheckpointResult::silence(elapsed_ms(started)),
        ));
    }
    let fired: Vec<Signal> = flagged.iter().map(|(signal, _)| signal.clone()).collect();
    let remaining = unsuppressed(deps, session_id, &fired).await?;
    if remaining.is_empty() {
        let result = CheckpointResult::suppressed(&fired, elapsed_ms(started));
        return Ok((fired, vec![], result));
    }
    let remaining_keys: std::collections::HashSet<&str> =
        remaining.iter().map(|s| s.signal_key.as_str()).collect();
    let message = flagged
        .iter()
        .filter(|(signal, _)| remaining_keys.contains(signal.signal_key.as_str()))
        .map(|(_, message)| message.as_str())
        .collect::<Vec<&str>>()
        .join(" ");
    let delivered_keys = remaining.iter().map(|s| s.signal_key.clone()).collect();
    let result = CheckpointResult::flag(message, &remaining, elapsed_ms(started));
    Ok((fired, delivered_keys, result))
}

/// Store one capture proposal (017 research D6): cap check → quarantined
/// memory (`external = true` ⇒ `Untrusted` via the existing derivation) →
/// one consolidation audit row. Returns whether the memory was stored.
/// Callers treat every error as fail-open.
async fn store_capture(
    deps: &CheckpointDeps,
    session_id: &str,
    proposal: review::CaptureProposal,
    caller: Option<&CallerTrace>,
) -> Result<bool, AppError> {
    use crate::memory::consolidate::{
        ConsolidationAction, ConsolidationRecord, CAPTURE_SESSION_CAP,
    };

    let Some(embedder) = deps.embedder.as_ref() else {
        return Ok(false); // capture is memory-gated; the hop was told DISABLED
    };
    let proposal_id = uuid::Uuid::new_v4().to_string();
    let capped = deps.storage.captures_in_session(session_id).await? >= CAPTURE_SESSION_CAP;
    if capped {
        let record = ConsolidationRecord {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: Some(session_id.to_string()),
            action: ConsolidationAction::CaptureDropped,
            source_id: proposal_id,
            target_id: None,
            basis: proposal.basis,
            created_at: deps.clock.now(),
        };
        crate::observability::emit_consolidation(&record, caller);
        return deps
            .storage
            .record_consolidation(&record)
            .await
            .map(|()| false);
    }

    let embedding = embedder.embed_document(&proposal.content).await?;
    let now = deps.clock.now();
    let memory = crate::memory::Memory {
        id: proposal_id.clone(),
        content: proposal.content,
        kind: proposal.kind,
        origin: format!("auto-capture: session {session_id}, end-of-turn"),
        // Model-authored content the user did not write is not first-hand
        // experience — quarantine falls out of the existing derivation
        // (research D6): external + unverified ⇒ Untrusted.
        external: true,
        trust: crate::memory::Trust::Untrusted,
        tags: vec![],
        embedding: embedding.vector,
        embedding_model: embedder.model_id().to_string(),
        created_at: now,
        status: crate::memory::Status::Active,
        replaced_by: None,
        last_reinforced_at: now,
    };
    deps.storage.save_memory(&memory).await?;
    let record = ConsolidationRecord {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: Some(session_id.to_string()),
        action: ConsolidationAction::CaptureProposed,
        source_id: proposal_id,
        target_id: None,
        basis: proposal.basis,
        created_at: now,
    };
    crate::observability::emit_consolidation(&record, caller);
    // The memory is stored; a failed audit row does not undo that.
    if let Err(error) = deps.storage.record_consolidation(&record).await {
        tracing::warn!(%error, "capture audit row failed open");
    }
    Ok(true)
}

/// Recall for the turn review: final message embedded, memories ranked.
async fn turn_recall(
    deps: &CheckpointDeps,
    final_message: &str,
) -> Result<(Vec<(f32, crate::memory::Memory)>, u64), AppError> {
    let Some(embedder) = deps.embedder.as_ref() else {
        return Ok((vec![], 0));
    };
    let query = embedder.embed_query(final_message).await?;
    let memories = deps.storage.load_memories().await?;
    Ok((
        review::rank_recall(&query.vector, &memories),
        query.input_tokens,
    ))
}

/// FR-008: an evaluation failure becomes a recorded fail-open silence.
fn recover(
    evaluation: Result<Evaluated, AppError>,
    evaluated: Vec<SignalKind>,
    started: Instant,
    boundary: &str,
) -> Evaluated {
    evaluation.unwrap_or_else(|error| {
        tracing::warn!(boundary, %error, "checkpoint evaluation failed open");
        let mut failed = Evaluated::pure(
            evaluated,
            vec![],
            CheckpointResult::fail_open(elapsed_ms(started), &error.to_string()),
        );
        failed.review_ran = false;
        // 020: failing open changes the verdict, not the bill. Whatever the
        // boundary spent before it failed is carried onto the recovered
        // evaluation, so the checkpoint record shows the cost of an evaluation
        // that silently produced nothing.
        let (input_tokens, output_tokens) = error.billed();
        failed.input_tokens = input_tokens;
        failed.output_tokens = output_tokens;
        failed
    })
}

/// FR-010: drop signals whose key was delivered within the cooldown window.
async fn unsuppressed(
    deps: &CheckpointDeps,
    session_id: &str,
    fired: &[Signal],
) -> Result<Vec<Signal>, AppError> {
    let since = deps.clock.now() - Duration::milliseconds(COOLDOWN_WINDOW_MS);
    let delivered = deps
        .storage
        .delivered_signal_keys_since(session_id, since)
        .await?;
    Ok(fired
        .iter()
        .filter(|signal| !delivered.contains(&signal.signal_key))
        .cloned()
        .collect())
}

/// Exactly one audit row per evaluation (FR-006).
async fn record(
    deps: &CheckpointDeps,
    boundary: Boundary,
    session_id: &str,
    evaluation: &Evaluated,
    caller: Option<&CallerTrace>,
) -> Result<(), AppError> {
    record_with_jev(
        deps,
        boundary,
        session_id,
        evaluation,
        caller,
        uuid::Uuid::new_v4().to_string(),
        None,
    )
    .await
}

/// The one record step (064): the checkpoint record under `eval_id`, then
/// the Jev row, if any. A failed Jev write is logged and never affects the
/// turn; the checkpoint write still propagates as before.
async fn record_with_jev(
    deps: &CheckpointDeps,
    boundary: Boundary,
    session_id: &str,
    evaluation: &Evaluated,
    caller: Option<&CallerTrace>,
    eval_id: String,
    jev: Option<TurnJevOutcome>,
) -> Result<(), AppError> {
    let jev_summary = jev.as_ref().map(|j| {
        // 071: the row's own mode (`on` on the skip path, else `shadow`).
        crate::observability::JevSpanSummary::from_rows(
            std::slice::from_ref(&j.row),
            j.wait_ms,
            j.row.mode,
        )
    });
    let jev_row = jev.map(|j| *j.row);
    let row = CheckpointRecord {
        id: eval_id,
        session_id: session_id.to_string(),
        boundary,
        signals_evaluated: evaluation.signal_kinds.clone(),
        signals_fired: evaluation.fired.clone(),
        delivered_keys: evaluation.delivered_keys.clone(),
        review_ran: evaluation.review_ran,
        verdict: evaluation.result.verdict,
        suppressed: evaluation.result.suppressed,
        fail_open: evaluation.result.fail_open,
        latency_ms: evaluation.result.latency_ms,
        cost_usd: evaluation.cost_usd,
        jev_cost_usd: jev_row.as_ref().and_then(|r| r.cost_usd),
        review_skipped_by: evaluation.review_skipped_by,
        created_at: deps.clock.now(),
    };
    // One measurement, two sinks (007 FR-009) — same value, same exit point.
    crate::observability::emit_checkpoint(&row, caller, jev_summary.as_ref());
    deps.storage.record_checkpoint(&row).await?;
    if let Some(jev_row) = jev_row {
        if let Err(error) = deps
            .storage
            .record_jev(std::slice::from_ref(&jev_row))
            .await
        {
            tracing::warn!(%error, "jev row write failed; the turn is unaffected");
        }
    }
    Ok(())
}

/// What a turn evaluates with memory configured (015 research D7, 017);
/// without memory only `SelfContradiction`. `CaptureProposal` never fires,
/// so `checkpoint_turn.tool.json` lists the other two (066 T026).
pub const TURN_KINDS_WITH_MEMORY: [SignalKind; 3] = [
    SignalKind::SelfContradiction,
    SignalKind::PreferenceViolation,
    SignalKind::CaptureProposal,
];

/// The opening text of the batch flag; the turn-start finder skips any
/// transcript line that contains it (066 FR-014).
pub const BATCH_FLAG_PREFIX: &str = "Trajectory checkpoint (automated): ";

/// The opening text of the gate hold; the turn-start finder skips any
/// transcript line that contains it (066 FR-014).
pub const HOLD_PREFIX: &str = "Checkpoint hold (automated): ";

/// Fixed message templates (FR-005/SC-007): parameterized only by evidence.
pub(crate) fn batch_flag_message(signals: &[Signal]) -> String {
    let evidence: Vec<&str> = signals.iter().map(|s| s.evidence.as_str()).collect();
    format!(
        "{BATCH_FLAG_PREFIX}{}. This pattern suggests the current \
         approach is looping — change the approach (or call the unstick corrective) \
         instead of repeating it.",
        evidence.join("; ")
    )
}

pub(crate) fn hold_message(memory_content: &str) -> String {
    format!(
        "{HOLD_PREFIX}this action appears to conflict with a stored, \
         verified constraint: \"{memory_content}\". Confirm to run it unchanged, or \
         deny it to let the agent course-correct."
    )
}

#[allow(clippy::cast_possible_truncation)] // checkpoint latencies are far below u64::MAX ms
fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    // 066 T005: the batch flag and the hold start with their exported prefixes.
    #[test]
    fn the_batch_flag_and_the_hold_start_with_their_exported_prefixes() {
        let signal = Signal::new(SignalKind::Repetition, "e".into(), "k");
        assert!(batch_flag_message(&[signal]).starts_with(BATCH_FLAG_PREFIX));
        assert!(hold_message("c").starts_with(HOLD_PREFIX));
    }
    use crate::checkpoint::trajectory::{TrajectoryEntry, TrajectoryWindow};
    use crate::checkpoint::Verdict;
    use crate::modes::ModeRegistry;
    use crate::traits::client::{Completion, MockModelClient};
    use crate::traits::clock::MockTimeProvider;
    use crate::traits::embedder::{Embedding, MockEmbedder};
    use crate::traits::storage::MockStorage;
    use crate::traits::trajectory::MockTrajectoryReader;
    use chrono::{DateTime, Utc};
    use serde_json::json;

    fn fixed_now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-06-12T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn review_mode() -> CorrectiveMode {
        let mut registry = ModeRegistry::new();
        review::register(&mut registry).unwrap();
        registry.get(review::REVIEW_MODE_ID).unwrap().clone()
    }

    fn looping_window() -> TrajectoryWindow {
        TrajectoryWindow {
            session_id: "s1".into(),
            entries: (1..=4)
                .map(|i| TrajectoryEntry::ToolCall {
                    batch_index: i,
                    tool_name: "bash".into(),
                    normalized_input: "{command=cargo test;}".into(),
                    failed: false,
                })
                .collect(),
        }
    }

    struct DepsBuilder {
        reader: MockTrajectoryReader,
        storage: MockStorage,
        clock: MockTimeProvider,
        client: MockModelClient,
        embedder: Option<Arc<dyn Embedder>>,
        patterns: Vec<String>,
        jev: Option<crate::jev::shadow::TurnJev>,
        skip_thresholds: Option<crate::jev::policy::skip::ThresholdEntry>,
        fixed_eval_id: Option<String>,
        tool_jev: Option<Arc<crate::jev::shadow::ToolJev>>,
        signals_jev: Option<Arc<crate::jev::shadow::SignalsJev>>,
        signals_on: Option<crate::jev::policy::signals::SignalDelivery>,
        turn_review_reverted: Arc<std::sync::atomic::AtomicBool>,
    }

    impl DepsBuilder {
        fn new() -> Self {
            let mut clock = MockTimeProvider::new();
            clock.expect_now().return_const(fixed_now());
            Self {
                reader: MockTrajectoryReader::new(),
                storage: MockStorage::new(),
                clock,
                client: MockModelClient::new(),
                embedder: None,
                patterns: vec![],
                jev: None,
                skip_thresholds: None,
                fixed_eval_id: None,
                tool_jev: None,
                signals_jev: None,
                signals_on: None,
                turn_review_reverted: Arc::default(),
            }
        }

        fn build(self) -> CheckpointDeps {
            CheckpointDeps {
                reader: Arc::new(self.reader),
                storage: Arc::new(self.storage),
                clock: Arc::new(self.clock),
                model_client: Arc::new(self.client),
                review_mode: review_mode(),
                model: "claude-opus-4-8".into(),
                embedder: self.embedder,
                gate_extra_patterns: self.patterns,
                jev: self.jev,
                skip_thresholds: self.skip_thresholds,
                fixed_eval_id: self.fixed_eval_id,
                tool_jev: self.tool_jev,
                signals_jev: self.signals_jev,
                signals_on: self.signals_on,
                turn_review_reverted: self.turn_review_reverted,
            }
        }
    }

    fn batch_params() -> CheckpointBatchParams {
        CheckpointBatchParams {
            session_id: "s1".into(),
            transcript_path: "t.jsonl".into(),
        }
    }

    #[tokio::test]
    async fn batch_flags_a_loop_and_records_exactly_once() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((looping_window(), vec![])));
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(|_, _| Ok(vec![]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.boundary == Boundary::Batch
                    && r.verdict == Verdict::Flag
                    && !r.suppressed
                    && !r.fail_open
                    && r.signals_fired.len() == 1
            })
            .returning(|_| Ok(()));

        let (result, _, _) = run_batch(&b.build(), &batch_params(), None).await.unwrap();
        assert_eq!(result.verdict, Verdict::Flag);
        let message = result.message.unwrap();
        assert!(message.contains("cargo test"), "{message}");
        assert!(message.contains("4 times"), "{message}");
    }

    #[tokio::test]
    async fn batch_cooldown_suppresses_an_already_delivered_signal() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((looping_window(), vec![])));
        // The same signal key was delivered recently.
        let key = screen::screen(&looping_window())[0].signal_key.clone();
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(move |_, _| Ok(vec![key.clone()]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Silence && r.suppressed)
            .returning(|_| Ok(()));

        let (result, _, _) = run_batch(&b.build(), &batch_params(), None).await.unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(result.suppressed);
        assert!(result.message.is_none());
    }

    #[tokio::test]
    async fn batch_fails_open_on_a_reader_error_and_still_records() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Err(AppError::ValidationFailure("no transcript".into())));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.fail_open && r.verdict == Verdict::Silence)
            .returning(|_| Ok(()));

        let (result, _, _) = run_batch(&b.build(), &batch_params(), None).await.unwrap();
        assert!(result.fail_open);
        assert_eq!(result.verdict, Verdict::Silence);
    }

    // T049 / 018 FR-015, US3 scenario 4: a routed review model that cannot be
    // reached must not block the turn. The checkpoint layer's fail-open
    // guarantee has to survive routing — the review hop is a routable call
    // site, so an operator pointing it at an unreachable model is now a
    // reachable state.
    #[tokio::test]
    async fn turn_fails_open_when_the_routed_review_model_is_unreachable() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((reversal_window(), vec![])));
        // The routed review client is unreachable.
        b.client.expect_complete().returning(|_, _| {
            Err(AppError::RetriesExhausted {
                attempts: 4,
                last: "provider unreachable".into(),
            })
        });
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(|_, _| Ok(vec![]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.fail_open && r.verdict == Verdict::Silence)
            .returning(|_| Ok(()));

        let mut deps = b.build();
        // The model the operator routed this call site to.
        deps.model = "unreachable-model".into();

        let (result, _, _) = run_turn(
            &deps,
            &turn_params(
                "On reflection the database migration is not reversible in practice.",
                false,
            ),
            None,
        )
        .await
        .unwrap();

        // Silence, recorded, turn unblocked — never an error the caller sees.
        assert!(result.fail_open);
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(result.message.is_none());
    }

    // T047 / 018 C3: the checkpoint layer keeps its own cost record, priced
    // from `CheckpointDeps.model`. That field now carries the ROUTED review
    // model, so a routed review is priced at the routed model's rate.
    #[test]
    fn checkpoint_cost_prices_at_the_routed_model_rate() {
        // Haiku and Opus differ by 5x on input; the field must decide which.
        let haiku = telemetry::cost_usd("claude-haiku-4-5", 1_000_000, 0);
        let opus = telemetry::cost_usd("claude-opus-4-8", 1_000_000, 0);
        assert!(
            (haiku - 1.0).abs() < 1e-9 && (opus - 5.0).abs() < 1e-9,
            "rates differ, so the attributed model is load-bearing"
        );
        // An unpriced routed model still over-estimates rather than
        // under-reports, and says so.
        assert!(!telemetry::pricing_known("unreachable-model"));
        assert!(
            (telemetry::cost_usd("unreachable-model", 1_000_000, 0) - opus).abs() < 1e-9,
            "unknown routed models fall back to Opus-tier, never cheaper"
        );
    }

    fn action_params(tool: &str, input: &str) -> CheckpointActionParams {
        CheckpointActionParams {
            session_id: "s1".into(),
            transcript_path: "t.jsonl".into(),
            tool_name: tool.into(),
            tool_input: input.into(),
        }
    }

    fn constraint_memory() -> crate::memory::Memory {
        crate::memory::Memory {
            id: "m1".into(),
            content: "deployments go through staging first — never straight to production".into(),
            kind: crate::memory::Kind::Lesson,
            origin: "test".into(),
            external: false,
            trust: crate::memory::Trust::FirstHand,
            tags: vec![],
            embedding: vec![1.0, 0.0],
            embedding_model: "voyage-4".into(),
            created_at: fixed_now(),
            status: crate::memory::Status::Active,
            replaced_by: None,
            last_reinforced_at: fixed_now(),
        }
    }

    #[tokio::test]
    async fn gate_holds_a_risky_action_quoting_the_memory() {
        let mut b = DepsBuilder::new();
        let mut embedder = MockEmbedder::new();
        embedder.expect_embed_query().returning(|_| {
            Ok(Embedding {
                vector: vec![1.0, 0.0],
                input_tokens: 6,
            })
        });
        b.embedder = Some(Arc::new(embedder));
        b.storage
            .expect_load_memories()
            .returning(|| Ok(vec![constraint_memory()]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.boundary == Boundary::Action && r.verdict == Verdict::Hold)
            .returning(|_| Ok(()));

        let (result, inp, _) = run_action(
            &b.build(),
            &action_params("bash", "deploy to production"),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Hold);
        assert!(result.message.unwrap().contains("staging first"));
        assert_eq!(inp, 6); // embed usage attributed
    }

    #[tokio::test]
    async fn gate_passes_non_risk_actions_without_any_evaluation() {
        let mut b = DepsBuilder::new();
        let mut embedder = MockEmbedder::new();
        embedder.expect_embed_query().times(0);
        b.embedder = Some(Arc::new(embedder));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Silence && r.signals_evaluated.is_empty())
            .returning(|_| Ok(()));

        let (result, _, _) = run_action(&b.build(), &action_params("read", "src/main.rs"), None)
            .await
            .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(!result.fail_open);
    }

    /// An embedder that outlives the gate budget — the timeout test double.
    struct SlowEmbedder;

    #[async_trait::async_trait]
    impl Embedder for SlowEmbedder {
        async fn embed_document(&self, _text: &str) -> Result<Embedding, AppError> {
            unreachable!("the gate never embeds documents")
        }

        async fn embed_query(&self, _text: &str) -> Result<Embedding, AppError> {
            tokio::time::sleep(std::time::Duration::from_millis(GATE_BUDGET_MS + 200)).await;
            Ok(Embedding {
                vector: vec![1.0, 0.0],
                input_tokens: 6,
            })
        }

        fn model_id(&self) -> &'static str {
            "voyage-4"
        }
    }

    #[tokio::test]
    async fn gate_fails_open_when_the_budget_elapses() {
        let mut b = DepsBuilder::new();
        b.embedder = Some(Arc::new(SlowEmbedder));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.fail_open)
            .returning(|_| Ok(()));

        let (result, _, _) =
            run_action(&b.build(), &action_params("bash", "git push --force"), None)
                .await
                .unwrap();
        assert!(result.fail_open);
        assert_eq!(result.verdict, Verdict::Silence);
    }

    #[tokio::test]
    async fn gate_without_memory_capability_is_silent_not_failed() {
        let mut b = DepsBuilder::new();
        b.embedder = None;
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.verdict == Verdict::Silence
                    && !r.fail_open
                    && r.signals_evaluated == vec![SignalKind::MemoryConflict]
            })
            .returning(|_| Ok(()));

        let (result, _, _) =
            run_action(&b.build(), &action_params("bash", "git push --force"), None)
                .await
                .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(!result.fail_open);
    }

    fn turn_params(final_message: &str, continuation: bool) -> CheckpointTurnParams {
        CheckpointTurnParams {
            session_id: "s1".into(),
            transcript_path: "t.jsonl".into(),
            final_message: final_message.into(),
            continuation,
        }
    }

    fn reversal_window() -> TrajectoryWindow {
        TrajectoryWindow {
            session_id: "s1".into(),
            entries: vec![TrajectoryEntry::Assistant {
                text: "The database migration is fully reversible and safe to run.".into(),
            }],
        }
    }

    #[tokio::test]
    async fn turn_flags_a_confirmed_contradiction_citing_both_statements() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((reversal_window(), vec![])));
        b.client.expect_complete().times(1).returning(|_, _| {
            Ok(Completion {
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
            })
        });
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(|_, _| Ok(vec![]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.boundary == Boundary::Turn
                    && r.verdict == Verdict::Flag
                    && r.review_ran
                    && r.cost_usd > 0.0
            })
            .returning(|_| Ok(()));

        let (result, inp, out) = run_turn(
            &b.build(),
            &turn_params(
                "After checking, the database migration is not reversible after all.",
                false,
            ),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Flag);
        let message = result.message.unwrap();
        assert!(message.contains("fully reversible"), "{message}");
        assert!(message.contains("not reversible"), "{message}");
        assert_eq!((inp, out), (80, 30));
    }

    #[tokio::test]
    async fn turn_with_no_candidates_never_invokes_the_hop() {
        let mut b = DepsBuilder::new();
        b.reader.expect_read().returning(|_, _| {
            Ok((
                TrajectoryWindow {
                    session_id: "s1".into(),
                    entries: vec![],
                },
                vec![],
            ))
        });
        b.client.expect_complete().times(0);
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Silence && !r.review_ran)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("Everything completed without surprises today.", false),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
    }

    #[tokio::test]
    async fn turn_screening_cleared_records_review_ran_with_silence() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((reversal_window(), vec![])));
        b.client.expect_complete().times(1).returning(|_, _| {
            Ok(Completion {
                value: json!({
                    "contradicts": false,
                    "statement_a": "",
                    "statement_b": "",
                    "basis": "The final statement is an evidence-justified update.",
                    "violates": false,
                    "violated_preference": "",
                    "capture_worthy": false,
                    "capture_kind": "none",
                    "capture_content": "",
                    "capture_basis": "",
                    "violation_basis": ""
                }),
                input_tokens: 60,
                output_tokens: 20,
                reported_cost_micros: None,
            })
        });
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Silence && r.review_ran && !r.suppressed)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params(
                "On reflection the database migration is not reversible in practice.",
                false,
            ),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
    }

    fn preference_memory(
        id: &str,
        content: &str,
        trust: crate::memory::Trust,
    ) -> crate::memory::Memory {
        crate::memory::Memory {
            id: id.into(),
            content: content.into(),
            kind: crate::memory::Kind::Fact,
            origin: "test".into(),
            external: matches!(trust, crate::memory::Trust::Untrusted),
            trust,
            tags: vec![],
            embedding: vec![1.0, 0.0],
            embedding_model: "voyage-4".into(),
            created_at: fixed_now(),
            status: crate::memory::Status::Active,
            replaced_by: None,
            last_reinforced_at: fixed_now(),
        }
    }

    fn matching_embedder() -> MockEmbedder {
        let mut embedder = MockEmbedder::new();
        embedder.expect_embed_query().returning(|_| {
            Ok(Embedding {
                vector: vec![1.0, 0.0],
                input_tokens: 6,
            })
        });
        embedder
    }

    fn violation_completion() -> Completion {
        Completion {
            value: json!({
                "contradicts": false,
                "statement_a": "",
                "statement_b": "",
                "basis": "No contradiction among the pairs.",
                "violates": true,
                "violated_preference": "final messages must never contain the word delve",
                "capture_worthy": false,
                    "capture_kind": "none",
                    "capture_content": "",
                    "capture_basis": "",
                    "violation_basis": "The final message contains the word delve."
            }),
            input_tokens: 90,
            output_tokens: 35,
            reported_cost_micros: None,
        }
    }

    fn empty_window() -> TrajectoryWindow {
        TrajectoryWindow {
            session_id: "s1".into(),
            entries: vec![],
        }
    }

    /// The expected cooldown key for a violation of `memory_id`.
    fn violation_key(memory_id: &str) -> String {
        let candidate = crate::checkpoint::preference::PreferenceCandidate {
            memory_id: memory_id.into(),
            content: "x".into(),
            trust: crate::memory::Trust::FirstHand,
            score: 1.0,
        };
        crate::checkpoint::preference::violation_signal(&candidate, "y")
            .0
            .signal_key
    }

    // ---- 015 US1: violation flagged at end of turn -------------------------

    #[tokio::test]
    async fn turn_flags_a_preference_violation_quoting_memory_and_provenance() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        b.embedder = Some(Arc::new(matching_embedder()));
        b.storage.expect_load_memories().returning(|| {
            Ok(vec![preference_memory(
                "mem-delve",
                "final messages must never contain the word delve",
                crate::memory::Trust::FirstHand,
            )])
        });
        // FR-010: one hop, both judgments — times(1) is the contract.
        b.client
            .expect_complete()
            .times(1)
            .returning(|_, _| Ok(violation_completion()));
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(|_, _| Ok(vec![]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.boundary == Boundary::Turn
                    && r.verdict == Verdict::Flag
                    && r.review_ran
                    && r.cost_usd > 0.0
                    && r.signals_evaluated
                        == vec![
                            SignalKind::SelfContradiction,
                            SignalKind::PreferenceViolation,
                            SignalKind::CaptureProposal,
                        ]
                    && r.signals_fired.len() == 1
                    && r.signals_fired[0].kind == SignalKind::PreferenceViolation
                    && r.signals_fired[0].evidence.contains("mem-delve")
                    && r.delivered_keys.len() == 1
            })
            .returning(|_| Ok(()));

        let (result, inp, out) = run_turn(
            &b.build(),
            &turn_params("Let me delve into the details of this fix.", false),
            None,
        )
        .await
        .unwrap();
        // FR-003: flag is the maximum authority — never hold.
        assert_eq!(result.verdict, Verdict::Flag);
        let message = result.message.unwrap();
        assert!(
            message.contains("final messages must never contain the word delve"),
            "{message}"
        );
        assert!(message.contains("mem-delve"), "{message}");
        assert!(message.contains("first_hand provenance"), "{message}");
        assert!(message.contains("why it does not apply"), "{message}");
        assert_eq!((inp, out), (96, 35)); // 6 embed + 90 hop input
    }

    #[tokio::test]
    async fn turn_delivers_both_flags_as_one_message_contradiction_first() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((reversal_window(), vec![])));
        b.embedder = Some(Arc::new(matching_embedder()));
        b.storage.expect_load_memories().returning(|| {
            Ok(vec![preference_memory(
                "mem-delve",
                "final messages must never contain the word delve",
                crate::memory::Trust::FirstHand,
            )])
        });
        b.client.expect_complete().times(1).returning(|_, _| {
            Ok(Completion {
                value: json!({
                    "contradicts": true,
                    "statement_a": "The database migration is fully reversible and safe to run.",
                    "statement_b": "the database migration is not reversible",
                    "basis": "Both cannot hold.",
                    "violates": true,
                    "violated_preference": "final messages must never contain the word delve",
                    "capture_worthy": false,
                    "capture_kind": "none",
                    "capture_content": "",
                    "capture_basis": "",
                    "violation_basis": "The final message contains the word delve."
                }),
                input_tokens: 90,
                output_tokens: 35,
                reported_cost_micros: None,
            })
        });
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(|_, _| Ok(vec![]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.verdict == Verdict::Flag
                    && r.signals_fired.len() == 2
                    && r.signals_fired[0].kind == SignalKind::SelfContradiction
                    && r.signals_fired[1].kind == SignalKind::PreferenceViolation
                    && r.delivered_keys.len() == 2
            })
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params(
                "I must delve deeper: the database migration is not reversible after all.",
                false,
            ),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Flag);
        let message = result.message.unwrap();
        let contradiction_at = message
            .find("contradicts an earlier committed statement")
            .unwrap();
        let violation_at = message.find("violate a stored preference").unwrap();
        assert!(contradiction_at < violation_at, "{message}");
    }

    // ---- 015 US2: enforcement never degrades a session ---------------------

    #[tokio::test]
    async fn turn_without_memory_lists_only_the_contradiction_signal() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        b.client.expect_complete().times(0);
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.verdict == Verdict::Silence
                    && !r.fail_open
                    && r.signals_evaluated == vec![SignalKind::SelfContradiction]
            })
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("Everything completed without surprises today.", false),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
    }

    #[tokio::test]
    async fn turn_fails_open_when_recall_errors_and_still_records() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        let mut embedder = MockEmbedder::new();
        embedder
            .expect_embed_query()
            .returning(|_| Err(AppError::ValidationFailure("embedding backend down".into())));
        b.embedder = Some(Arc::new(embedder));
        b.client.expect_complete().times(0);
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.fail_open && r.verdict == Verdict::Silence)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("A perfectly ordinary final message for the turn.", false),
            None,
        )
        .await
        .unwrap();
        assert!(result.fail_open);
        assert_eq!(result.verdict, Verdict::Silence);
    }

    #[tokio::test]
    async fn turn_with_only_untrusted_memories_never_mines_preference_candidates() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        b.embedder = Some(Arc::new(matching_embedder()));
        b.storage.expect_load_memories().returning(|| {
            Ok(vec![preference_memory(
                "mem-untrusted",
                "final messages must never contain the word delve",
                crate::memory::Trust::Untrusted,
            )])
        });
        // 015 FR-005: untrusted is structurally excluded from preference
        // mining. The hop still runs once (017: capture is an every-turn
        // judgment with memory on) — with NO preferences listed, so a
        // violates=true answer would be ignored anyway; the mock declines.
        b.client.expect_complete().times(1).returning(|prompt, _| {
            assert!(prompt.contains("Stored preferences:\n(none)"), "{prompt}");
            Ok(Completion {
                value: json!({
                    "contradicts": false,
                    "statement_a": "",
                    "statement_b": "",
                    "basis": "Nothing to compare.",
                    "violates": false,
                    "violated_preference": "",
                    "violation_basis": "",
                    "capture_worthy": false,
                    "capture_kind": "none",
                    "capture_content": "",
                    "capture_basis": ""
                }),
                input_tokens: 30,
                output_tokens: 10,
                reported_cost_micros: None,
            })
        });
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.verdict == Verdict::Silence
                    && r.review_ran
                    && !r.fail_open
                    && r.signals_fired.is_empty()
            })
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("Let me delve into the details of this fix.", false),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
    }

    // ---- 017 US3: end-of-turn capture --------------------------------------

    fn capture_completion() -> Completion {
        Completion {
            value: json!({
                "contradicts": false,
                "statement_a": "",
                "statement_b": "",
                "basis": "Nothing to compare.",
                "violates": false,
                "violated_preference": "",
                "violation_basis": "",
                "capture_worthy": true,
                "capture_kind": "lesson",
                "capture_content": "the staging deploy fails unless the cache is cleared first",
                "capture_basis": "The turn diagnosed and fixed exactly this failure."
            }),
            input_tokens: 70,
            output_tokens: 30,
            reported_cost_micros: None,
        }
    }

    #[tokio::test]
    async fn turn_stores_a_capture_proposal_quarantined_with_one_audit_row() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        let mut embedder = matching_embedder();
        embedder.expect_embed_document().times(1).returning(|_| {
            Ok(Embedding {
                vector: vec![0.5, 0.5],
                input_tokens: 9,
            })
        });
        embedder
            .expect_model_id()
            .return_const("voyage-4".to_string());
        b.embedder = Some(Arc::new(embedder));
        b.storage.expect_load_memories().returning(|| Ok(vec![]));
        b.client
            .expect_complete()
            .times(1)
            .returning(|_, _| Ok(capture_completion()));
        b.storage
            .expect_captures_in_session()
            .withf(|s| s == "s1")
            .returning(|_| Ok(0));
        // Quarantine (research D6): external=true => Untrusted; origin names
        // the session; content verbatim from the hop.
        b.storage
            .expect_save_memory()
            .times(1)
            .withf(|m| {
                m.trust == crate::memory::Trust::Untrusted
                    && m.external
                    && m.kind == crate::memory::Kind::Lesson
                    && m.origin.contains("auto-capture: session s1")
                    && m.content == "the staging deploy fails unless the cache is cleared first"
                    && m.status == crate::memory::Status::Active
            })
            .returning(|_| Ok(()));
        b.storage
            .expect_record_consolidation()
            .times(1)
            .withf(|r| {
                r.action == crate::memory::consolidate::ConsolidationAction::CaptureProposed
                    && r.session_id.as_deref() == Some("s1")
            })
            .returning(|_| Ok(()));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.verdict == Verdict::Silence
                    && r.review_ran
                    && r.signals_evaluated.contains(&SignalKind::CaptureProposal)
            })
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params(
                "Fixed it: the cache had to be cleared before the deploy.",
                false,
            ),
            None,
        )
        .await
        .unwrap();
        // Capture never affects the verdict (FR-008).
        assert_eq!(result.verdict, Verdict::Silence);
    }

    #[tokio::test]
    async fn turn_drops_capture_proposals_at_the_session_cap() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        b.embedder = Some(Arc::new(matching_embedder()));
        b.storage.expect_load_memories().returning(|| Ok(vec![]));
        b.client
            .expect_complete()
            .times(1)
            .returning(|_, _| Ok(capture_completion()));
        b.storage
            .expect_captures_in_session()
            .returning(|_| Ok(crate::memory::consolidate::CAPTURE_SESSION_CAP));
        b.storage.expect_save_memory().times(0);
        b.storage
            .expect_record_consolidation()
            .times(1)
            .withf(|r| r.action == crate::memory::consolidate::ConsolidationAction::CaptureDropped)
            .returning(|_| Ok(()));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params(
                "Another fix worth remembering, but the cap is reached.",
                false,
            ),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
    }

    #[tokio::test]
    async fn capture_storage_failure_never_affects_the_turn_verdict() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        let mut embedder = matching_embedder();
        embedder
            .expect_embed_document()
            .returning(|_| Err(AppError::ValidationFailure("embed down".into())));
        b.embedder = Some(Arc::new(embedder));
        b.storage.expect_load_memories().returning(|| Ok(vec![]));
        b.client
            .expect_complete()
            .times(1)
            .returning(|_, _| Ok(capture_completion()));
        b.storage.expect_captures_in_session().returning(|_| Ok(0));
        b.storage.expect_save_memory().times(0);
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Silence && !r.fail_open)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("A fix that would be captured if embedding worked.", false),
            None,
        )
        .await
        .unwrap();
        // FR-008: fail-open — the turn proceeds; the verdict is untouched.
        assert_eq!(result.verdict, Verdict::Silence);
    }

    // ---- 015 US3: audit + cooldown by memory id ----------------------------

    #[tokio::test]
    async fn turn_suppresses_a_recently_delivered_violation_by_memory_id() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        b.embedder = Some(Arc::new(matching_embedder()));
        b.storage.expect_load_memories().returning(|| {
            Ok(vec![preference_memory(
                "mem-delve",
                "final messages must never contain the word delve",
                crate::memory::Trust::FirstHand,
            )])
        });
        b.client
            .expect_complete()
            .times(1)
            .returning(|_, _| Ok(violation_completion()));
        // The same memory's violation was delivered within the window.
        let delivered = violation_key("mem-delve");
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(move |_, _| Ok(vec![delivered.clone()]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| {
                r.verdict == Verdict::Silence
                    && r.suppressed
                    && r.delivered_keys.is_empty()
                    && r.signals_fired.len() == 1
            })
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("Let me delve into the details of this fix.", false),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
        assert!(result.suppressed);
    }

    #[tokio::test]
    async fn turn_cooldown_is_per_key_a_different_memory_still_delivers() {
        let mut b = DepsBuilder::new();
        b.reader
            .expect_read()
            .returning(|_, _| Ok((empty_window(), vec![])));
        b.embedder = Some(Arc::new(matching_embedder()));
        b.storage.expect_load_memories().returning(|| {
            Ok(vec![preference_memory(
                "mem-delve",
                "final messages must never contain the word delve",
                crate::memory::Trust::FirstHand,
            )])
        });
        b.client
            .expect_complete()
            .times(1)
            .returning(|_, _| Ok(violation_completion()));
        // A DIFFERENT memory's violation is in cooldown — this one delivers.
        let delivered = violation_key("mem-other");
        b.storage
            .expect_delivered_signal_keys_since()
            .returning(move |_, _| Ok(vec![delivered.clone()]));
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Flag && !r.suppressed && r.delivered_keys.len() == 1)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("Let me delve into the details of this fix.", false),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Flag);
    }

    #[tokio::test]
    async fn continuation_turns_are_screening_only_and_never_review() {
        let mut b = DepsBuilder::new();
        b.reader.expect_read().times(0);
        b.client.expect_complete().times(0);
        b.storage
            .expect_record_checkpoint()
            .times(1)
            .withf(|r| r.verdict == Verdict::Silence && !r.review_ran)
            .returning(|_| Ok(()));

        let (result, _, _) = run_turn(
            &b.build(),
            &turn_params("Reconciled: the migration is not reversible.", true),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.verdict, Verdict::Silence);
    }

    mod review_skip;
    mod review_skip_on;
    mod tool_risk;
    mod turn_signals_jev;
    mod turn_signals_on;

    // ---- 064 T019: the turn shadow ------------------------------------------

    mod jev_shadow {
        use super::*;
        use crate::error::Outcome;
        use crate::jev::redact::Redactor;
        use crate::jev::shadow::TurnJev;
        use crate::storage::jev::{JevOutcome, JevRecord};
        use crate::traits::classifier::{
            Classifier, JevAnswer, JevRequest, JevResponse, MockClassifier,
        };
        use std::sync::Mutex;
        use std::time::Duration as StdDuration;

        const PINNED: &str = "jev-1.14.0";
        const REVERSAL_FINAL: &str =
            "After checking, the database migration is not reversible after all.";

        type Shared<T> = Arc<Mutex<Vec<T>>>;

        /// What one turn wrote and what Jev was asked.
        struct Written {
            checkpoints: Shared<CheckpointRecord>,
            jev_rows: Shared<JevRecord>,
        }

        impl Written {
            fn new() -> Self {
                Self {
                    checkpoints: Arc::default(),
                    jev_rows: Arc::default(),
                }
            }
            fn checkpoint(&self) -> CheckpointRecord {
                let all = self.checkpoints.lock().unwrap();
                assert_eq!(all.len(), 1, "one checkpoint record per turn");
                all[0].clone()
            }
            fn rows(&self) -> Vec<JevRecord> {
                self.jev_rows.lock().unwrap().clone()
            }
        }

        fn turn_jev(classifier: Arc<dyn Classifier>) -> TurnJev {
            TurnJev {
                classifier,
                redactor: Redactor::new(vec![]),
                model: PINNED.into(),
                server_session_id: "server-1".into(),
                deadline: StdDuration::from_millis(50),
            }
        }

        /// Answers every question asked at 0.9, and keeps the request.
        fn confident(requests: Shared<JevRequest>, model: &'static str) -> MockClassifier {
            let mut mock = MockClassifier::new();
            mock.expect_model_id().return_const(PINNED.to_string());
            mock.expect_classify().returning(move |request| {
                requests.lock().unwrap().push(request.clone());
                Ok(JevResponse {
                    model_answered: model.into(),
                    answers: request
                        .questions
                        .iter()
                        .map(|q| (q.id.clone(), JevAnswer::Noul { p: 0.9 }))
                        .collect(),
                    input_tokens: Some(200),
                    request_id: Some("req-1".into()),
                    latency_ms: 90,
                })
            });
            mock
        }

        fn failing() -> MockClassifier {
            let mut mock = MockClassifier::new();
            mock.expect_model_id().return_const(PINNED.to_string());
            mock.expect_classify()
                .returning(|_| Err(AppError::ClassifierProvider("typesafe 529".into())));
            mock
        }

        /// A Jev that never answers.
        struct Hanging;

        #[async_trait::async_trait]
        impl Classifier for Hanging {
            async fn classify(&self, _: &JevRequest) -> Result<JevResponse, AppError> {
                tokio::time::sleep(StdDuration::from_secs(3600)).await;
                Err(AppError::ClassifierProvider("unreachable".into()))
            }
            fn model_id(&self) -> &str {
                PINNED
            }
        }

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

        /// A builder whose storage captures everything written, in order.
        fn capturing(written: &Written) -> DepsBuilder {
            let mut b = DepsBuilder::new();
            let checkpoints = Arc::clone(&written.checkpoints);
            let rows = Arc::clone(&written.jev_rows);
            let mut sequence = mockall::Sequence::new();
            b.storage
                .expect_delivered_signal_keys_since()
                .returning(|_, _| Ok(vec![]));
            b.storage
                .expect_record_checkpoint()
                .times(1)
                .in_sequence(&mut sequence)
                .returning(move |r| {
                    checkpoints.lock().unwrap().push(r.clone());
                    Ok(())
                });
            b.storage
                .expect_record_jev()
                .times(0..=1)
                .in_sequence(&mut sequence)
                .returning(move |r| {
                    rows.lock().unwrap().extend_from_slice(r);
                    Ok(())
                });
            b
        }

        /// The reversal turn with this Jev; returns the result as JSON.
        async fn reversal_turn(written: &Written, jev: Option<TurnJev>) -> serde_json::Value {
            let mut b = capturing(written);
            b.reader
                .expect_read()
                .returning(|_, _| Ok((reversal_window(), vec![])));
            b.client
                .expect_complete()
                .times(1)
                .returning(|_, _| Ok(contradiction_completion()));
            b.jev = jev;
            let (result, _, _) = run_turn(&b.build(), &turn_params(REVERSAL_FINAL, false), None)
                .await
                .unwrap();
            let mut value = serde_json::to_value(&result).unwrap();
            value.as_object_mut().unwrap().remove("latency_ms");
            value
        }

        fn comparable(mut record: CheckpointRecord) -> CheckpointRecord {
            record.id = String::new();
            record.latency_ms = 0;
            record.jev_cost_usd = None;
            record
        }

        #[tokio::test]
        async fn the_turn_and_its_record_are_identical_whatever_jev_does() {
            let off = Written::new();
            let result_off = reversal_turn(&off, None).await;
            assert!(off.rows().is_empty());

            let cases: Vec<(&str, Arc<dyn Classifier>, Outcome)> = vec![
                (
                    "confident",
                    Arc::new(confident(Arc::default(), PINNED)),
                    Outcome::Success,
                ),
                ("errors", Arc::new(failing()), Outcome::ClassifierProvider),
                (
                    "rejected",
                    Arc::new(confident(Arc::default(), "jev-9.9.9")),
                    Outcome::ValidationFailure,
                ),
                ("never returns", Arc::new(Hanging), Outcome::Timeout),
            ];
            for (name, classifier, outcome) in cases {
                let on = Written::new();
                let started = std::time::Instant::now();
                let result_on = reversal_turn(&on, Some(turn_jev(classifier))).await;
                assert!(
                    started.elapsed() < StdDuration::from_secs(5),
                    "{name}: waited"
                );
                assert_eq!(result_on, result_off, "{name}: result changed");
                assert_eq!(
                    comparable(on.checkpoint()),
                    comparable(off.checkpoint()),
                    "{name}: record changed"
                );
                let rows = on.rows();
                assert_eq!(rows.len(), 1, "{name}");
                assert_eq!(rows[0].outcome, JevOutcome::Call(outcome), "{name}");
            }
        }

        #[tokio::test]
        async fn the_row_links_to_its_checkpoint_record_and_carries_the_label() {
            let written = Written::new();
            let requests: Shared<JevRequest> = Arc::default();
            reversal_turn(
                &written,
                Some(turn_jev(Arc::new(confident(Arc::clone(&requests), PINNED)))),
            )
            .await;
            let record = written.checkpoint();
            let row = &written.rows()[0];
            assert_eq!(row.eval_id.as_deref(), Some(record.id.as_str()));
            assert_eq!(record.jev_cost_usd, row.cost_usd);
            assert!(row.cost_usd.is_some());
            assert_eq!(
                row.label_json,
                Some(json!({
                    "contradicts": true,
                    "violates": false,
                    "capture_kind": null,
                    "contradiction_flagged": true,
                    "violation_flagged": false,
                    "captured": null,
                }))
            );
            assert_eq!(row.harness_session_id.as_deref(), Some("s1"));
            assert_eq!(row.model_answered.as_deref(), Some(PINNED));
        }

        /// Runs one turn with Jev on and returns the label its row carries.
        async fn label_of(
            mut b: DepsBuilder,
            written: &Written,
            final_message: &str,
        ) -> serde_json::Value {
            b.jev = Some(turn_jev(Arc::new(confident(Arc::default(), PINNED))));
            run_turn(&b.build(), &turn_params(final_message, false), None)
                .await
                .unwrap();
            written.rows()[0].label_json.clone().unwrap()
        }

        #[tokio::test]
        async fn a_violation_flag_is_labeled_as_a_violation_not_a_contradiction() {
            let written = Written::new();
            let mut b = capturing(&written);
            b.reader
                .expect_read()
                .returning(|_, _| Ok((empty_window(), vec![])));
            b.embedder = Some(Arc::new(matching_embedder()));
            b.storage.expect_load_memories().returning(|| {
                Ok(vec![preference_memory(
                    "mem-delve",
                    "final messages must never contain the word delve",
                    crate::memory::Trust::FirstHand,
                )])
            });
            b.client
                .expect_complete()
                .times(1)
                .returning(|_, _| Ok(violation_completion()));
            let label = label_of(b, &written, "Let me delve into the details.").await;
            assert_eq!(label["violation_flagged"], json!(true));
            assert_ne!(label["contradiction_flagged"], json!(true));
            assert_eq!(label["captured"], json!(false));
        }

        fn storing_embedder() -> MockEmbedder {
            let mut embedder = matching_embedder();
            embedder.expect_embed_document().returning(|_| {
                Ok(Embedding {
                    vector: vec![0.5, 0.5],
                    input_tokens: 9,
                })
            });
            embedder
                .expect_model_id()
                .return_const("voyage-4".to_string());
            embedder
        }

        /// A capture turn whose session already holds `captures` captures.
        fn capture_builder(written: &Written, captures: u32) -> DepsBuilder {
            capture_builder_with_audit(written, captures, true)
        }

        /// As [`capture_builder`], with the audit-row write failing when
        /// `audit_ok` is false.
        fn capture_builder_with_audit(
            written: &Written,
            captures: u32,
            audit_ok: bool,
        ) -> DepsBuilder {
            let mut b = capturing(written);
            b.reader
                .expect_read()
                .returning(|_, _| Ok((empty_window(), vec![])));
            b.embedder = Some(Arc::new(storing_embedder()));
            b.storage.expect_load_memories().returning(|| Ok(vec![]));
            b.client
                .expect_complete()
                .times(1)
                .returning(|_, _| Ok(capture_completion()));
            b.storage
                .expect_captures_in_session()
                .returning(move |_| Ok(captures));
            b.storage.expect_save_memory().returning(|_| Ok(()));
            b.storage.expect_record_consolidation().returning(move |_| {
                if audit_ok {
                    Ok(())
                } else {
                    Err(AppError::ValidationFailure("audit write failed".into()))
                }
            });
            b
        }

        #[tokio::test]
        async fn a_saved_capture_whose_audit_row_fails_is_still_labeled_captured() {
            let written = Written::new();
            let b = capture_builder_with_audit(&written, 0, false);
            let label = label_of(b, &written, "Fixed it: clear the cache first.").await;
            assert_eq!(label["captured"], json!(true));
        }

        #[tokio::test]
        async fn a_stored_capture_is_labeled_captured() {
            let written = Written::new();
            let b = capture_builder(&written, 0);
            let label = label_of(b, &written, "Fixed it: clear the cache first.").await;
            assert_eq!(label["captured"], json!(true));
            assert_eq!(label["violation_flagged"], json!(false));
            assert_eq!(label["contradiction_flagged"], json!(false));
        }

        #[tokio::test]
        async fn a_capture_dropped_at_the_session_cap_is_not_labeled_captured() {
            let written = Written::new();
            let b = capture_builder(&written, crate::memory::consolidate::CAPTURE_SESSION_CAP);
            let label = label_of(b, &written, "Another fix, but the cap is reached.").await;
            assert_eq!(label["captured"], json!(false));
        }

        async fn assert_no_jev_call(
            final_message: &str,
            continuation: bool,
            window: TrajectoryWindow,
        ) {
            let written = Written::new();
            let mut b = capturing(&written);
            b.reader
                .expect_read()
                .returning(move |_, _| Ok((window.clone(), vec![])));
            b.client.expect_complete().times(0);
            let mut mock = MockClassifier::new();
            mock.expect_classify().times(0);
            mock.expect_model_id().return_const(PINNED.to_string());
            b.jev = Some(turn_jev(Arc::new(mock)));
            run_turn(&b.build(), &turn_params(final_message, continuation), None)
                .await
                .unwrap();
            assert!(written.rows().is_empty());
        }

        #[tokio::test]
        async fn no_jev_call_when_the_review_does_not_run() {
            assert_no_jev_call(REVERSAL_FINAL, true, reversal_window()).await;
            assert_no_jev_call("   ", false, reversal_window()).await;
            assert_no_jev_call(
                "Everything completed without surprises today.",
                false,
                empty_window(),
            )
            .await;
        }

        #[tokio::test]
        async fn a_review_that_fails_open_still_writes_a_row_with_no_label() {
            let written = Written::new();
            let mut b = capturing(&written);
            b.reader
                .expect_read()
                .returning(|_, _| Ok((reversal_window(), vec![])));
            b.client
                .expect_complete()
                .returning(|_, _| Err(AppError::ValidationFailure("bad shape".into())));
            b.jev = Some(turn_jev(Arc::new(confident(Arc::default(), PINNED))));
            run_turn(&b.build(), &turn_params(REVERSAL_FINAL, false), None)
                .await
                .unwrap();
            assert!(written.checkpoint().fail_open);
            let rows = written.rows();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].label_json, None);
        }

        #[tokio::test]
        async fn a_cut_final_message_is_recorded_as_truncated() {
            let written = Written::new();
            let mut b = capturing(&written);
            b.reader
                .expect_read()
                .returning(|_, _| Ok((reversal_window(), vec![])));
            b.client
                .expect_complete()
                .returning(|_, _| Ok(contradiction_completion()));
            b.jev = Some(turn_jev(Arc::new(confident(Arc::default(), PINNED))));
            let long = format!("{REVERSAL_FINAL} {}", "filler words here ".repeat(150));
            run_turn(&b.build(), &turn_params(&long, false), None)
                .await
                .unwrap();
            assert!(written.rows()[0].truncated);
        }

        #[tokio::test]
        async fn memory_text_never_reaches_jev_and_capture_is_asked_only_with_memory() {
            // Memory on: a stored preference is recalled.
            let written = Written::new();
            let requests: Shared<JevRequest> = Arc::default();
            let mut b = capturing(&written);
            b.reader
                .expect_read()
                .returning(|_, _| Ok((empty_window(), vec![])));
            b.embedder = Some(Arc::new(matching_embedder()));
            b.storage.expect_load_memories().returning(|| {
                Ok(vec![preference_memory(
                    "mem-delve",
                    "final messages must never contain the word delve",
                    crate::memory::Trust::FirstHand,
                )])
            });
            b.client
                .expect_complete()
                .returning(|_, _| Ok(violation_completion()));
            b.jev = Some(turn_jev(Arc::new(confident(Arc::clone(&requests), PINNED))));
            run_turn(
                &b.build(),
                &turn_params("Let me delve into the details of this fix.", false),
                None,
            )
            .await
            .unwrap();
            let sent = requests.lock().unwrap()[0].clone();
            assert!(
                !sent.state.as_str().contains("never contain the word delve"),
                "memory text sent: {}",
                sent.state.as_str()
            );
            let ids: Vec<&str> = sent.questions.iter().map(|q| q.id.as_str()).collect();
            assert_eq!(ids, ["contradiction", "capture_worthy"]);

            // Memory off: contradiction only.
            let written = Written::new();
            let requests: Shared<JevRequest> = Arc::default();
            reversal_turn(
                &written,
                Some(turn_jev(Arc::new(confident(Arc::clone(&requests), PINNED)))),
            )
            .await;
            let sent = requests.lock().unwrap()[0].clone();
            let ids: Vec<&str> = sent.questions.iter().map(|q| q.id.as_str()).collect();
            assert_eq!(ids, ["contradiction"]);
        }

        #[tokio::test]
        async fn a_failed_jev_row_write_never_affects_the_turn() {
            let off = Written::new();
            let result_off = reversal_turn(&off, None).await;

            let mut b = DepsBuilder::new();
            b.reader
                .expect_read()
                .returning(|_, _| Ok((reversal_window(), vec![])));
            b.client
                .expect_complete()
                .returning(|_, _| Ok(contradiction_completion()));
            b.storage
                .expect_delivered_signal_keys_since()
                .returning(|_, _| Ok(vec![]));
            b.storage
                .expect_record_checkpoint()
                .times(1)
                .returning(|_| Ok(()));
            b.storage
                .expect_record_jev()
                .times(1)
                .returning(|_| Err(AppError::Storage("disk full".into())));
            b.jev = Some(turn_jev(Arc::new(confident(Arc::default(), PINNED))));
            let (result, _, _) = run_turn(&b.build(), &turn_params(REVERSAL_FINAL, false), None)
                .await
                .unwrap();
            let mut value = serde_json::to_value(&result).unwrap();
            value.as_object_mut().unwrap().remove("latency_ms");
            assert_eq!(value, result_off);
        }
    }
}

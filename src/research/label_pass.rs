//! 074 D1: label-only verify passes.
//!
//! While a run measures, each claim the
//! ensemble verified gets more refute-biased passes, through the same research
//! verify mode, the same claim and the same excerpts, until it has four votes.
//! They never change the live result: they start after the claim's live
//! passes, run outside the claim's permit, the run's deadline and its token
//! ceiling, and on `claude_cli` take a process only when none is queued.

use crate::error::AppError;
use crate::modes::verify::{self, VerifyParams, VerifyRun};
use crate::modes::CorrectiveMode;
use crate::traits::client::{Completion, ModelClient};
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

/// Votes per claim, live passes included (spec FR-001).
pub const LABEL_VOTES: u8 = 4;
/// Claims whose label passes run at once (owner decision, 2026-12-02).
pub const LABEL_CLAIMS_AT_ONCE: usize = 2;
/// Label model calls in flight while the run's live work goes on.
pub const LABEL_CALLS_LIVE: usize = 1;
/// Label model calls in flight once the live result is ready.
pub const LABEL_CALLS_WAIT: usize = 3;
/// How long a run waits for its label passes once the live result is
/// ready (owner decision U1, 2026-12-02); passes still running are abandoned.
pub const LABEL_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// One claim's label passes, once finished.
#[derive(Debug)]
pub struct LabelOutcome {
    /// The claim's key, as on its Jev row.
    pub claim_key: String,
    /// The label passes' run; an error leaves the claim short of four votes.
    pub run: Result<VerifyRun, AppError>,
}

/// A run's label passes: started per claim, collected before the run's rows
/// are recorded.
pub struct LabelPasses {
    claims: Arc<Semaphore>,
    /// Label model calls allowed in flight (074 review finding 2).
    calls: Arc<Semaphore>,
    tasks: Mutex<JoinSet<LabelOutcome>>,
    /// Claims whose label passes were started (T007).
    started: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl Default for LabelPasses {
    fn default() -> Self {
        Self {
            claims: Arc::new(Semaphore::new(LABEL_CLAIMS_AT_ONCE)),
            calls: Arc::new(Semaphore::new(LABEL_CALLS_LIVE)),
            tasks: Mutex::new(JoinSet::new()),
            started: std::sync::Mutex::default(),
        }
    }
}

impl LabelPasses {
    /// Start the passes that bring a claim verified with `live_passes` votes
    /// to [`LABEL_VOTES`]: one run of `mode` cloned with that many passes.
    pub async fn start(
        &self,
        client: Arc<dyn ModelClient>,
        mode: &CorrectiveMode,
        live_passes: u8,
        params: VerifyParams,
        claim_key: String,
        max_claim_chars: usize,
    ) {
        let extra = LABEL_VOTES.saturating_sub(live_passes);
        if extra == 0 {
            return;
        }
        self.started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(claim_key.clone());
        // The research verify template has no <<lens>> slot, so label passes
        // send the live passes' prompt, as pinned by
        // the_research_verify_template_has_no_lens_slot (074 review finding 1).
        let mut mode = mode.clone();
        mode.ensemble_k = extra;
        let client: Arc<dyn ModelClient> = Arc::new(GatedClient {
            inner: client,
            gate: Arc::clone(&self.calls),
        });
        let claims = Arc::clone(&self.claims);
        self.tasks.lock().await.spawn(async move {
            let run = match claims.acquire_owned().await {
                Ok(_permit) => verify::run(client.as_ref(), &mode, &params, max_claim_chars).await,
                Err(e) => Err(AppError::Client(format!("label-pass limit closed: {e}"))),
            };
            LabelOutcome { claim_key, run }
        });
    }

    /// Wait, for at most [`LABEL_WAIT`], for every started claim's label
    /// passes, abandoning the rest, and add their votes to
    /// the claims' rows already in `jev_rows`: rows reach the run's record as
    /// soon as they are labeled, so a cancelled run keeps them (T007 review
    /// finding 1).
    pub async fn finish(&self, jev_rows: &crate::telemetry::JevShadow) {
        // The live result is ready: no live call of this run remains.
        self.calls.add_permits(LABEL_CALLS_WAIT - LABEL_CALLS_LIVE);
        let mut tasks = std::mem::take(&mut *self.tasks.lock().await);
        let mut votes = std::collections::HashMap::new();
        let collected = tokio::time::timeout(LABEL_WAIT, collect(&mut tasks, &mut votes)).await;
        if collected.is_err() {
            let abandoned = tasks.len();
            tracing::warn!(
                abandoned,
                "label passes still running at the 120 s wait were abandoned"
            );
            tasks.abort_all();
        }
        drop(tasks);
        self.add_votes(&votes, jev_rows);
    }

    /// 074 review finding 4: the live run failed, so abort every outstanding
    /// label pass at once and add the votes of passes that already finished.
    pub async fn abandon(&self, jev_rows: &crate::telemetry::JevShadow) {
        let mut tasks = std::mem::take(&mut *self.tasks.lock().await);
        tasks.abort_all();
        let mut votes = std::collections::HashMap::new();
        collect(&mut tasks, &mut votes).await;
        self.add_votes(&votes, jev_rows);
    }

    /// Add each started claim's label votes (none when its passes produced
    /// no verdict) to its row in `jev_rows`.
    fn add_votes(&self, votes: &Votes, jev_rows: &crate::telemetry::JevShadow) {
        let started = std::mem::take(
            &mut *self
                .started
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for key in started {
            let extra = votes.get(&key).copied().flatten();
            jev_rows.update_claim_label(&key, |label| {
                crate::jev::shadow::add_label_votes(label, extra);
            });
        }
    }
}

/// Each finished claim's label `(supported, refuted)` votes, `None` when its
/// passes produced no verdict.
type Votes = std::collections::HashMap<String, Option<(u32, u32)>>;

/// Drain `tasks` into `votes`; aborted tasks add nothing.
async fn collect(tasks: &mut JoinSet<LabelOutcome>, votes: &mut Votes) {
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(outcome) => {
                let counted = outcome.run.ok().map(|run| {
                    crate::jev::shadow::vote_counts(
                        run.verdict.verdict == verify::VerdictKind::Supported,
                        run.verdict.confidence,
                        run.verdict.passes,
                    )
                });
                votes.insert(outcome.claim_key, counted);
            }
            Err(e) if e.is_cancelled() => {}
            Err(e) => {
                tracing::warn!(error = %e, "a label-pass task ended without an outcome");
            }
        }
    }
}

/// A label client that records each completed call into the run's label
/// meter, priced by `model` when the call reports no figure (074 T020).
#[must_use]
pub fn metered(
    inner: Arc<dyn ModelClient>,
    meter: Arc<crate::telemetry::LabelMeter>,
    model: String,
) -> Arc<dyn ModelClient> {
    Arc::new(MeteredClient {
        inner,
        meter,
        model,
    })
}

struct MeteredClient {
    inner: Arc<dyn ModelClient>,
    meter: Arc<crate::telemetry::LabelMeter>,
    model: String,
}

#[async_trait::async_trait]
impl ModelClient for MeteredClient {
    async fn complete(
        &self,
        prompt: &str,
        schema: &serde_json::Value,
    ) -> Result<Completion, AppError> {
        match self.inner.complete(prompt, schema).await {
            Ok(completion) => {
                self.meter.record(&self.model, &completion);
                Ok(completion)
            }
            Err(error) => {
                // 074 review finding 5: a failed call may still have been billed.
                let (input, output) = error.billed();
                if input > 0 || output > 0 {
                    self.meter.record_billed(&self.model, input, output);
                }
                Err(error)
            }
        }
    }
}

/// A label pass's model client: each call holds one of the run's label-call
/// permits (074 review finding 2).
struct GatedClient {
    inner: Arc<dyn ModelClient>,
    gate: Arc<Semaphore>,
}

#[async_trait::async_trait]
impl ModelClient for GatedClient {
    async fn complete(
        &self,
        prompt: &str,
        schema: &serde_json::Value,
    ) -> Result<Completion, AppError> {
        let _permit = self
            .gate
            .acquire()
            .await
            .map_err(|e| AppError::Client(format!("label-call limit closed: {e}")))?;
        self.inner.complete(prompt, schema).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{LabelPasses, LABEL_CALLS_LIVE, LABEL_CALLS_WAIT};
    use crate::error::AppError;
    use crate::modes::verify::VerifyParams;
    use crate::modes::ModeRegistry;
    use crate::telemetry::JevShadow;
    use crate::traits::client::{Completion, ModelClient};
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Holds every call until the test adds permits to `gate`, tracking how
    /// many calls are in flight and the most at once.
    struct HoldClient {
        in_flight: AtomicUsize,
        peak: AtomicUsize,
        gate: tokio::sync::Semaphore,
    }

    impl HoldClient {
        fn new() -> Self {
            Self {
                in_flight: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                gate: tokio::sync::Semaphore::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl ModelClient for HoldClient {
        async fn complete(&self, _prompt: &str, _schema: &Value) -> Result<Completion, AppError> {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            self.gate.acquire().await.unwrap().forget();
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(Completion {
                value: serde_json::json!({ "verdict": "supported", "findings": [] }),
                input_tokens: 10,
                output_tokens: 5,
                reported_cost_micros: None,
            })
        }
    }

    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    // 074 review finding 2 (owner decision): label passes make at most
    // LABEL_CALLS_LIVE model call at a time while the run's live work goes
    // on, and up to LABEL_CALLS_WAIT once the live result is ready (finish).
    #[tokio::test]
    async fn label_calls_are_one_at_a_time_until_the_live_result_is_ready() {
        assert_eq!((LABEL_CALLS_LIVE, LABEL_CALLS_WAIT), (1, 3));
        let mut registry = ModeRegistry::new();
        crate::modes::verify::register(&mut registry, 3).unwrap();
        let mode = crate::research::pipeline::research_verify_mode(
            registry.get(crate::modes::verify::VERIFY_ID).unwrap(),
        );
        let client = Arc::new(HoldClient::new());
        let labels = Arc::new(LabelPasses::default());
        for i in 0..3 {
            let params = VerifyParams {
                claim: format!("claim {i}"),
                effort: None,
                passes: None,
                context: Some("Source excerpts: none.".into()),
            };
            labels
                .start(client.clone(), &mode, 1, params, format!("c{i}"), 10_000)
                .await;
        }
        settle().await;
        assert_eq!(client.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(client.peak.load(Ordering::SeqCst), 1);
        let rows = Arc::new(JevShadow::default());
        let finishing = {
            let (labels, rows) = (Arc::clone(&labels), Arc::clone(&rows));
            tokio::spawn(async move { labels.finish(&rows).await })
        };
        settle().await;
        assert_eq!(client.in_flight.load(Ordering::SeqCst), 3);
        client.gate.add_permits(100);
        finishing.await.unwrap();
        assert_eq!(client.peak.load(Ordering::SeqCst), 3);
    }

    /// Fails every call after being billed 10 input and 5 output tokens.
    struct BilledFailure;

    #[async_trait::async_trait]
    impl ModelClient for BilledFailure {
        async fn complete(&self, _prompt: &str, _schema: &Value) -> Result<Completion, AppError> {
            Err(AppError::Client("truncated".into()).metered(10, 5))
        }
    }

    // 074 review finding 5: a label call that fails after being billed adds
    // its tokens to the run's label usage, priced like a completion without a
    // CLI figure; the error is returned unchanged.
    #[tokio::test]
    async fn a_billed_failed_label_call_is_metered() {
        let meter = Arc::new(crate::telemetry::LabelMeter::default());
        let client = super::metered(
            Arc::new(BilledFailure),
            Arc::clone(&meter),
            "claude-sonnet-5-5".into(),
        );
        let error = client.complete("p", &Value::Null).await.unwrap_err();
        assert_eq!(error.billed(), (10, 5));
        assert_eq!(
            meter.usage(),
            Some(crate::telemetry::LabelUsage {
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: Some(crate::telemetry::cost_usd("claude-sonnet-5-5", 10, 5)),
            })
        );
    }
}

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
use crate::traits::client::ModelClient;
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

/// Votes per claim, live passes included (spec FR-001).
pub const LABEL_VOTES: u8 = 4;
/// Claims whose label passes run at once (owner decision, 2026-12-02).
pub const LABEL_CLAIMS_AT_ONCE: usize = 2;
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
    tasks: Mutex<JoinSet<LabelOutcome>>,
    /// Claims whose label passes were started (T007).
    started: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl Default for LabelPasses {
    fn default() -> Self {
        Self {
            claims: Arc::new(Semaphore::new(LABEL_CLAIMS_AT_ONCE)),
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
        let mut mode = mode.clone();
        mode.ensemble_k = extra;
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
        let mut tasks = std::mem::take(&mut *self.tasks.lock().await);
        let mut votes = std::collections::HashMap::new();
        let collected = tokio::time::timeout(LABEL_WAIT, async {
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
                    Err(e) => {
                        tracing::warn!(error = %e, "a label-pass task ended without an outcome");
                    }
                }
            }
        })
        .await;
        if collected.is_err() {
            let abandoned = tasks.len();
            tracing::warn!(
                abandoned,
                "label passes still running at the 120 s wait were abandoned"
            );
            tasks.abort_all();
        }
        drop(tasks);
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

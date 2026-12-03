//! 073: `research-claims-threshold` and `research-claims-confirm`.
//!
//! The measurement lives in `mcp_parallax::jev::claims_measure`; these only
//! load rows, call it, and print.

use chrono::{DateTime, Utc};
use mcp_parallax::config::Config;
use mcp_parallax::jev::claims_measure::{
    claim_items, confirm_look, split_items, tune_threshold, ClaimItem, ConfirmOutcome, TuneResult,
    CLAIMS_TUNE_CUTOFF,
};
use mcp_parallax::routing::CallSite;
use mcp_parallax::storage::jev_confirm_look::ConfirmKey;
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::classifier::JevSite;
use std::collections::BTreeSet;

/// The tune and confirmation items for the configured Jev and ensemble
/// models, and the injection threshold.
async fn load(storage: &SqliteStorage, config: &Config) -> (Vec<ClaimItem>, Vec<ClaimItem>, f64) {
    let rows = storage.load_jev_records().await.expect("jev records");
    let ensemble = config
        .routing
        .model_for(CallSite::ResearchVerify)
        .to_string();
    let injection = mcp_parallax::jev::policy::injection_threshold(&config.jev.model)
        .expect("a pinned injection threshold for the configured Jev model");
    let cutoff: DateTime<Utc> = DateTime::parse_from_rfc3339(CLAIMS_TUNE_CUTOFF)
        .expect("the cutoff")
        .with_timezone(&Utc);
    let items = claim_items(&rows, &config.jev.model, &ensemble);
    let (tune, confirm) = split_items(&items, cutoff);
    (tune, confirm, injection)
}

fn runs(items: &[ClaimItem]) -> u32 {
    let runs: BTreeSet<&str> = items.iter().map(|i| i.run.as_str()).collect();
    u32::try_from(runs.len()).unwrap_or(u32::MAX)
}

/// `research-claims-threshold`: the tune rule's choice on the tune runs only.
pub async fn threshold(storage: &SqliteStorage, config: &Config) {
    let (tune, _, injection) = load(storage, config).await;
    println!("tune: {} claims from {} runs", tune.len(), runs(&tune));
    match tune_threshold(&tune, injection) {
        TuneResult::Pinned {
            threshold,
            positives,
            misses,
            recall_lower,
        } => println!(
            "pinned supports threshold {threshold:.2}: {misses} of {positives} positives settled; recall lower bound {recall_lower:.4}"
        ),
        TuneResult::Unpinned { reason, .. } => println!("unpinned: {reason}"),
    }
}

/// `research-claims-confirm`: the count gate, then the single recorded look
/// at the tune rule's threshold.
pub async fn confirm(storage: &SqliteStorage, config: &Config) {
    let (tune, confirm, injection) = load(storage, config).await;
    let threshold = match tune_threshold(&tune, injection) {
        TuneResult::Pinned { threshold, .. } => threshold,
        TuneResult::Unpinned { reason, .. } => {
            println!("no look: the tune rule is unpinned ({reason})");
            return;
        }
    };
    let key = ConfirmKey {
        site: JevSite::ResearchClaims,
        jev_model: config.jev.model.clone(),
        big_model: config
            .routing
            .model_for(CallSite::ResearchVerify)
            .to_string(),
        question_version: mcp_parallax::jev::policy::settle::RESEARCH_CLAIM_QUESTION_VERSION,
        verify_prompt_version: mcp_parallax::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION,
    };
    let id = uuid::Uuid::new_v4().to_string();
    let outcome = confirm_look(
        storage.pool(),
        &confirm,
        runs(&tune),
        threshold,
        injection,
        mcp_parallax::storage::jev_confirm_look::LookKey {
            confirm: key,
            label_pass_version: 0,
        },
        &id,
        Utc::now(),
    )
    .await
    .expect("the confirmation look");
    match outcome {
        ConfirmOutcome::Refused { positives, needed } => println!(
            "refused: {positives} confirmation positives; {needed} more needed. Nothing recorded."
        ),
        ConfirmOutcome::AlreadyLooked(look) => println!(
            "refused: this key was looked at on {} (passed: {}). Nothing recorded.",
            look.created_at, look.passed
        ),
        ConfirmOutcome::Looked(look) => {
            println!(
                "look {} recorded at threshold {:.2} over {} confirmation runs ({} tune runs)",
                look.id, look.threshold, look.confirm_runs, look.tune_runs
            );
            println!(
                "recall lower bound {:.4} (exact) / {:.4} (bootstrap), target 0.95",
                look.recall_cp_lower, look.recall_boot_lower
            );
            println!(
                "wrong-settle upper bound {:.4}, cap 0.02",
                look.wrong_settle_upper
            );
            println!(
                "skip-share lower bound {:.4}, minimum 0.20",
                look.skip_share_lower
            );
            println!(
                "positives {}, settled {}, misses {}, beats baselines {}",
                look.confirm_positives, look.settled, look.misses, look.beats_baselines
            );
            println!("passed: {}", look.passed);
        }
    }
}

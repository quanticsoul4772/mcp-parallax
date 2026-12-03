//! 074: `research-claims-074-threshold` and `research-claims-074-confirm`.
//!
//! The measurement lives in `mcp_parallax::jev::claims_measure_074`; these
//! only load rows, call it, record the tune mark or the looks, and print.

use chrono::Utc;
use mcp_parallax::config::Config;
use mcp_parallax::jev::claims_measure::{ConfirmOutcome, TuneResult};
use mcp_parallax::jev::claims_measure_074::{
    confirm_version, fix_tune_set, label_rows, split_at_mark, version_items, ConfirmSet, Labeled,
    TuneSet, VersionItem, VersionReport,
};
use mcp_parallax::jev::policy::settle::{
    CLAIMS_074_LABEL_PASS_VERSION, CLAIMS_074_QUESTION_VERSIONS,
};
use mcp_parallax::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION;
use mcp_parallax::research::Depth;
use mcp_parallax::routing::CallSite;
use mcp_parallax::storage::jev::JevRecord;
use mcp_parallax::storage::jev_confirm_look::{ConfirmKey, LookKey};
use mcp_parallax::storage::jev_tune_mark::{self, JevTuneMark, MarkInsert, TuneMarkKey};
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::classifier::JevSite;
use sqlx::Row;
use std::collections::HashMap;

/// The research-verify model whose labels are the reference.
fn ensemble(config: &Config) -> String {
    config
        .routing
        .model_for(CallSite::ResearchVerify)
        .to_string()
}

/// Each research run's depth, from its invocation record (owner decision:
/// runs without a record show as unknown).
async fn depths(storage: &SqliteStorage) -> HashMap<String, Depth> {
    sqlx::query("SELECT id, depth FROM invocation_records WHERE depth IS NOT NULL")
        .fetch_all(storage.pool())
        .await
        .expect("invocation depths")
        .iter()
        .filter_map(|row| {
            let id: String = row.get("id");
            let depth: String = row.get("depth");
            serde_json::from_value(serde_json::Value::String(depth))
                .ok()
                .map(|d| (id, d))
        })
        .collect()
}

/// The tune mark's key for the configured models.
fn mark_key(config: &Config) -> TuneMarkKey {
    TuneMarkKey {
        site: JevSite::ResearchClaims,
        jev_model: config.jev.model.clone(),
        big_model: ensemble(config),
        verify_prompt_version: RESEARCH_VERIFY_PROMPT_VERSION,
        label_pass_version: CLAIMS_074_LABEL_PASS_VERSION,
    }
}

/// The look key of one question version for the configured models.
fn look_key(config: &Config, question_version: u32) -> LookKey {
    LookKey {
        confirm: ConfirmKey {
            site: JevSite::ResearchClaims,
            jev_model: config.jev.model.clone(),
            big_model: ensemble(config),
            question_version,
            verify_prompt_version: RESEARCH_VERIFY_PROMPT_VERSION,
        },
        label_pass_version: CLAIMS_074_LABEL_PASS_VERSION,
    }
}

/// Both versions' items, in version order.
fn both_versions(
    labeled: &Labeled<'_>,
    rows: &[JevRecord],
    config: &Config,
    depths: &HashMap<String, Depth>,
) -> Vec<(u32, Vec<VersionItem>)> {
    CLAIMS_074_QUESTION_VERSIONS
        .iter()
        .map(|&version| {
            let (items, unanswered) =
                version_items(labeled, rows, &config.jev.model, version, depths)
                    .expect("a measured question version");
            println!(
                "version {version}: {} measured claims, {unanswered} not answered by this version",
                items.len()
            );
            (version, items)
        })
        .collect()
}

fn print_left_out(labeled: &Labeled<'_>) {
    let l = labeled.left_out;
    println!(
        "074 runs: {}; measured claims: {}; left out: {} never sent, {} unanswered by Jev, {} without label passes, {} with fewer than four votes",
        labeled.runs.len(),
        labeled.rows.len(),
        l.never_sent,
        l.unanswered,
        l.no_label_passes,
        l.fewer_than_four_votes
    );
}

fn print_tune(version: u32, result: &TuneResult) {
    match result {
        TuneResult::Pinned {
            threshold,
            positives,
            misses,
            recall_lower,
        } => println!(
            "version {version} tune rule: pinned supports threshold {threshold:.2}; {misses} of {positives} positives settled; recall lower bound {recall_lower:.4}"
        ),
        TuneResult::Unpinned { reason, .. } => {
            println!("version {version} tune rule: unpinned ({reason})");
        }
    }
}

/// `research-claims-074-threshold`: progress toward the tune set, or fix it
/// and write the tune mark once both versions have 59 tune positives.
pub async fn threshold(storage: &SqliteStorage, config: &Config) {
    let rows = storage.load_jev_records().await.expect("jev records");
    let labeled = label_rows(&rows, &config.jev.model, &ensemble(config));
    print_left_out(&labeled);
    let depths = depths(storage).await;
    let versions = both_versions(&labeled, &rows, config, &depths);
    let key = mark_key(config);
    if let Some(mark) = jev_tune_mark::find(storage.pool(), &key)
        .await
        .expect("the tune mark")
    {
        println!(
            "tune set already fixed on {}: {} tune runs, positives {} and {}",
            mark.created_at,
            mark.tune_runs.len(),
            mark.tune_positives_v1,
            mark.tune_positives_v2
        );
        return;
    }
    match fix_tune_set(&versions[0].1, &versions[1].1, &labeled.runs) {
        TuneSet::Short { progress } => {
            for (version, p) in CLAIMS_074_QUESTION_VERSIONS.iter().zip(progress) {
                let left = p
                    .runs_left
                    .map_or_else(|| "unknown".to_string(), |r| r.to_string());
                println!(
                    "version {version}: {} tune positives over {} runs; {} more needed; estimated runs left: {left}",
                    p.positives, p.runs_counted, p.needed
                );
            }
            println!("tune set not fixed yet; nothing recorded");
        }
        TuneSet::Fixed {
            tune_until,
            positives,
            tune_runs,
        } => {
            let mark = JevTuneMark {
                id: uuid::Uuid::new_v4().to_string(),
                created_at: Utc::now(),
                key,
                tune_until,
                tune_runs,
                tune_positives_v1: positives[0],
                tune_positives_v2: positives[1],
            };
            match jev_tune_mark::insert(storage.pool(), &mark)
                .await
                .expect("the tune mark")
            {
                MarkInsert::Inserted => println!(
                    "tune set fixed: {} tune runs up to {tune_until}, positives {} and {}",
                    mark.tune_runs.len(),
                    positives[0],
                    positives[1]
                ),
                MarkInsert::AlreadyMarked(earlier) => println!(
                    "a tune mark was written on {} meanwhile; nothing recorded",
                    earlier.created_at
                ),
            }
        }
    }
}

fn print_report(version: u32, report: &VersionReport) {
    print_tune(version, &report.tune);
    match &report.outcome {
        ConfirmOutcome::Refused { positives, needed } => {
            let left = report
                .runs_left
                .map_or_else(|| "unknown".to_string(), |r| r.to_string());
            println!(
                "version {version}: refused; {positives} confirmation positives, {needed} more needed, estimated runs left: {left}. Nothing recorded."
            );
        }
        ConfirmOutcome::AlreadyLooked(look) | ConfirmOutcome::Looked(look) => {
            let state = if matches!(report.outcome, ConfirmOutcome::Looked(_)) {
                "recorded"
            } else {
                "already recorded; nothing new written"
            };
            let kind = if report.closing {
                "closing look"
            } else {
                "look"
            };
            println!(
                "version {version}: {kind} {} {state} on {} at threshold {:.2} over {} confirmation runs ({} tune runs)",
                look.id, look.created_at, look.threshold, look.confirm_runs, look.tune_runs
            );
            println!(
                "  recall lower bound {:.4} (exact) / {:.4} (bootstrap), target 0.95",
                look.recall_cp_lower, look.recall_boot_lower
            );
            println!(
                "  wrong-settle upper bound {:.4}, cap 0.02",
                look.wrong_settle_upper
            );
            println!(
                "  skip-share lower bound {:.4}, minimum 0.20",
                look.skip_share_lower
            );
            println!(
                "  positives {}, settled {}, misses {}, beats baselines {}",
                look.confirm_positives, look.settled, look.misses, look.beats_baselines
            );
            println!("  passed: {}", look.passed);
            for row in &report.by_depth {
                let depth = row.depth.map_or_else(
                    || "unknown".to_string(),
                    |d| format!("{d:?}").to_lowercase(),
                );
                println!(
                    "  depth {depth}: positives {}, settled {}, misses {}",
                    row.positives, row.settled, row.misses
                );
            }
        }
    }
}

/// `research-claims-074-confirm`: per version, the tune rule on the tune
/// runs, then the single look (or a closing look when unpinned) on the
/// confirmation runs.
pub async fn confirm(storage: &SqliteStorage, config: &Config) {
    let Some(mark) = jev_tune_mark::find(storage.pool(), &mark_key(config))
        .await
        .expect("the tune mark")
    else {
        println!("no tune mark yet: run research-claims-074-threshold until it fixes the tune set. Nothing recorded.");
        return;
    };
    let injection = mcp_parallax::jev::policy::injection_threshold(&config.jev.model)
        .expect("a pinned injection threshold for the configured Jev model");
    let rows = storage.load_jev_records().await.expect("jev records");
    let labeled = label_rows(&rows, &config.jev.model, &ensemble(config));
    print_left_out(&labeled);
    let depths = depths(storage).await;
    let confirm_runs = u32::try_from(
        labeled
            .runs
            .iter()
            .filter(|run| !mark.tune_runs.contains(run))
            .count(),
    )
    .unwrap_or(u32::MAX);
    for (version, items) in both_versions(&labeled, &rows, config, &depths) {
        let (tune, confirm) = split_at_mark(&items, &mark.tune_runs);
        let set = ConfirmSet {
            items: &confirm,
            runs: confirm_runs,
        };
        let id = uuid::Uuid::new_v4().to_string();
        let report = confirm_version(
            storage.pool(),
            &tune,
            &set,
            injection,
            look_key(config, version),
            &id,
            Utc::now(),
        )
        .await
        .expect("the confirm step");
        print_report(version, &report);
    }
    println!("a pin needs a version that passed every term (version 2 if both pass); pins are added by a later change");
}

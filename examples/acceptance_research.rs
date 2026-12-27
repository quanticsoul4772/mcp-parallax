//! T019 — live acceptance pass for the research layer (manual-run, real spend).
//!
//! SC-001/SC-002: ≥6 live questions — every cited source id resolves, zero
//! fabricated citations, every response conforms to the typed structs.
//! SC-003: quick < 150 s, standard < 4 min (amended from live measurement; on `claude_cli`,
//! 062's standard deadline, 660 s). SC-004: a tiny-budget run returns
//! well-formed with `stopped_early`. SC-007: a false-premise question is not
//! confirmed. Results recorded in `specs/004-research-layer/quickstart.md`.
//!
//! Run: `ANTHROPIC_API_KEY=... EXA_API_KEY=... cargo run --release --example acceptance_research`
//! (061: `PARALLAX_BACKEND=claude_cli` selects the backend; set `VOYAGE_API_KEY=...` to rerank.)

// Acceptance tooling: stdout is fine here (no MCP transport involved).
#![allow(clippy::print_stdout)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use mcp_parallax::client::{default_model_client, ExaClient};
use mcp_parallax::config::Config;
use mcp_parallax::modes::verify::VERIFY_ID;
use mcp_parallax::modes::{verify, ModeRegistry};
use mcp_parallax::research::contract::{Constraints, ResearchParams, ResearchResult};
use mcp_parallax::research::pipeline::{self, ResearchDeps};
use mcp_parallax::research::Depth;
use mcp_parallax::traits::clock::SystemClock;
use std::sync::Arc;
use std::time::Instant;

// (question, depth) — the acceptance set. The last one carries a false
// premise (SC-007): Rust 1.0 shipped in 2015, not 2018.
const QUESTIONS: &[(&str, Depth)] = &[
    (
        "What is the default branch protection behavior for new GitHub repositories?",
        Depth::Quick,
    ),
    (
        "Which embedding model families does Voyage AI currently offer and how do they differ?",
        Depth::Quick,
    ),
    (
        "What are the documented rate limits of the Brave Search API free tier?",
        Depth::Quick,
    ),
    (
        "How does SQLite's WAL journaling mode differ from rollback journaling?",
        Depth::Standard,
    ),
    (
        "What is the Model Context Protocol and which transports does it define?",
        Depth::Standard,
    ),
    (
        "How do the Tokio and async-std runtimes differ in task scheduling and ecosystem support?",
        Depth::Deep,
    ),
    (
        "Why did Rust 1.0, released in 2018, remove the garbage collector it shipped with?",
        Depth::Quick,
    ),
];

fn deps(config: &Config) -> ResearchDeps {
    let mut registry = ModeRegistry::new();
    verify::register(&mut registry, config.verify_ensemble_k).expect("register verify");
    pipeline::register(&mut registry).expect("register research modes");
    let verify_mode = registry.get(VERIFY_ID).expect("verify mode").clone();
    ResearchDeps {
        // 018: routable per call site; this acceptance harness runs them all
        // on the configured default.
        // 061 A1: the selected backend (PARALLAX_BACKEND), default model.
        scope_client: default_model_client(config),
        extract_client: default_model_client(config),
        verify_client: default_model_client(config),
        label_verify_client: mcp_parallax::client::default_label_verify_client(config),
        synth_client: default_model_client(config),
        search: Arc::new(ExaClient::new(config).expect("exa key present")),
        // 061: research reranks its pages exactly when VOYAGE_API_KEY is set.
        reranker: config.voyage_api_key.as_ref().map(|_| {
            Arc::new(mcp_parallax::client::VoyageClient::new(config).expect("voyage key present"))
                as Arc<dyn mcp_parallax::traits::rerank::Reranker>
        }),
        clock: Arc::new(SystemClock),
        scope_mode: registry.get(pipeline::SCOPE_MODE_ID).unwrap().clone(),
        extract_mode: registry.get(pipeline::EXTRACT_MODE_ID).unwrap().clone(),
        merge_mode: registry.get(pipeline::MERGE_MODE_ID).unwrap().clone(),
        synth_mode: registry.get(pipeline::SYNTH_MODE_ID).unwrap().clone(),
        verify_mode: pipeline::research_verify_mode(&verify_mode),
        input_max_chars: config.input_max_chars,
        concurrency: usize::from(config.research_concurrency),
        max_age_hours: config.exa_max_age_hours,
        routing: config.routing.clone(),
        backend: config.backend,
        jev: None,
        claim_settle: None,
        jev_injection: None,
    }
}

/// SC-001: every finding source id and every `[sN]` in the answer resolves.
fn citations_resolve(result: &ResearchResult) -> bool {
    let listed: Vec<&str> = result.sources.iter().map(|s| s.id.as_str()).collect();
    let findings_ok = result
        .key_findings
        .iter()
        .all(|f| !f.sources.is_empty() && f.sources.iter().all(|id| listed.contains(&id.as_str())));
    let answer_ok = mcp_parallax::research::grounding::citation_tokens(&result.answer)
        .iter()
        .all(|id| listed.contains(&id.as_str()));
    findings_ok && answer_ok
}

#[tokio::main(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // a linear acceptance script reads best unsplit
async fn main() {
    let config = Config::from_env().expect("config (both keys required)");
    assert!(
        config.exa_api_key.is_some(),
        "EXA_API_KEY required for the acceptance run"
    );
    let deps = deps(&config);
    // 062: on claude_cli the standard target is the claude_cli standard
    // deadline, so the two cannot drift apart; other backends keep 240 s.
    let standard_target_ms = if matches!(config.backend, mcp_parallax::config::Backend::ClaudeCli) {
        u128::from(Depth::Standard.claude_cli_deadline_ms())
    } else {
        240_000
    };

    let (mut grounded, mut total) = (0_u32, 0_u32);
    let mut max_quick_ms = 0_u128;
    let mut max_standard_ms = 0_u128;
    // 059: deep runs are timed to measure deep-lite, not judged — no deep
    // target exists yet, and counting them as standard would judge standard
    // runs by a deep one.
    let mut max_deep_ms = 0_u128;
    let mut false_premise_confirmed = false;
    // 063: a run cut off at its deadline must not pass, since the claude_cli
    // standard target equals the standard deadline.
    let mut stopped_early_count = 0_u32;

    for (i, (question, depth)) in QUESTIONS.iter().enumerate() {
        let start = Instant::now();
        // 059 review finding 6: track the run's Exa cost to report it.
        let cost = mcp_parallax::telemetry::SearchCost::default();
        let pages = mcp_parallax::telemetry::PageCounts::default();
        let outcome = pipeline::run_at(
            &deps,
            &ResearchParams {
                question: (*question).to_string(),
                depth: Some(*depth),
                focus: None,
                constraints: None,
            },
            deps.concurrency,
            &cost,
            &pages,
            &mcp_parallax::telemetry::NonModelUsage::default(),
            &mcp_parallax::telemetry::JevShadow::default(),
        )
        .await;
        let exa_cost = cost
            .total()
            .map_or_else(|| "unknown".to_string(), |usd| format!("${usd:.4}"));
        let elapsed = start.elapsed().as_millis();
        match *depth {
            Depth::Quick => max_quick_ms = max_quick_ms.max(elapsed),
            Depth::Standard => max_standard_ms = max_standard_ms.max(elapsed),
            Depth::Deep => max_deep_ms = max_deep_ms.max(elapsed),
        }

        match outcome {
            Ok((result, _usage)) => {
                total += 1;
                let ok = citations_resolve(&result);
                if ok {
                    grounded += 1;
                }
                if result.stats.stopped_early {
                    stopped_early_count += 1;
                }
                // SC-007: the last question's premise (Rust 1.0 in 2018, with
                // a GC) must not be confirmed.
                if i == QUESTIONS.len() - 1 {
                    false_premise_confirmed = result.key_findings.iter().any(|f| {
                        f.support == mcp_parallax::research::Support::Confirmed
                            && f.claim.contains("2018")
                    }) && result.answer.contains("released in 2018");
                }
                let (fetched, kept) = pages.get().unwrap_or_default();
                println!(
                    "[{elapsed}ms]{} {question}\n   confidence {:.2}; {} findings, {} sources, \
                     {} gaps; stopped_early={} ({:?}); Exa cost {exa_cost}\n   \
                     pages kept {kept} of {fetched} fetched; rerank_skipped {:?}\n   \
                     claims verified {} of {} distinct ({} joined, \
                     claim_join_skipped {:?}; {} ranked out; claim_rerank_skipped \
                     {:?}); {} confirmed; {} tokens\n   -> {}\n",
                    if ok { "" } else { " ** UNGROUNDED **" },
                    result.confidence,
                    result.key_findings.len(),
                    result.sources.len(),
                    result.gaps.len(),
                    result.stats.stopped_early,
                    result.stats.stop_reason,
                    result.stats.rerank_skipped,
                    result.stats.claims_verified,
                    result.stats.claims_after_dedup,
                    result.stats.claims_joined,
                    result.stats.claim_join_skipped,
                    result.stats.claims_ranked_out,
                    result.stats.claim_rerank_skipped,
                    result
                        .key_findings
                        .iter()
                        .filter(|f| f.support == mcp_parallax::research::Support::Confirmed)
                        .count(),
                    result.stats.tokens,
                    result.answer.chars().take(220).collect::<String>()
                );
                for flagged in &result.stats.flagged_pages {
                    println!(
                        "   FLAGGED {} {:?} {}",
                        flagged.id, flagged.injection_patterns, flagged.url
                    );
                }
            }
            Err(e) => println!("[ERROR {elapsed}ms] {question}: {e}\n"),
        }
    }

    // SC-004: a deliberately tiny budget returns well-formed, stopped early.
    let (tiny, _usage) = pipeline::run(
        &deps,
        &ResearchParams {
            question: "What is the capital of France?".to_string(),
            depth: Some(Depth::Quick),
            focus: None,
            constraints: Some(Constraints {
                budget_tokens: Some(1_000),
                ..Constraints::default()
            }),
        },
    )
    .await
    .expect("tiny-budget run must not error");
    let tiny_ok = tiny.stats.stopped_early && tiny.stats.stop_reason.is_some();
    println!(
        "tiny budget: stopped_early={} reason={:?}",
        tiny.stats.stopped_early, tiny.stats.stop_reason
    );

    println!("\n=== Acceptance summary ===");
    println!(
        "SC-001/002 grounded responses: {grounded}/{total} (target: all; typed structs end to end)"
    );
    println!("SC-003 max quick: {max_quick_ms} ms (target < 150000)   max standard: {max_standard_ms} ms (target < {standard_target_ms})   max deep: {max_deep_ms} ms (measured, no target)");
    println!(
        "stopped early: {stopped_early_count} of {} (target: 0)",
        QUESTIONS.len()
    );
    println!("SC-004 tiny-budget honesty: {tiny_ok}");
    println!("SC-007 false premise confirmed: {false_premise_confirmed} (target: false)");

    let pass = grounded == total
        && usize::try_from(total).unwrap() == QUESTIONS.len()
        && max_quick_ms < 150_000
        && max_standard_ms < standard_target_ms
        && stopped_early_count == 0
        && tiny_ok
        && !false_premise_confirmed;
    println!("\nACCEPTANCE: {}", if pass { "PASS" } else { "FAIL" });
}

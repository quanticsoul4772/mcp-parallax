//! 064 T031 — the Jev back-test harness (manual-run).
//!
//! Offline subcommands read the database only. Live subcommands call Jev
//! (`TYPESAFE_API_KEY`) or the configured big model, and spend.
//!
//! ```text
//! cargo run --release --example jev_backtest -- base-rate
//! cargo run --release --example jev_backtest -- report
//! cargo run --release --example jev_backtest -- noise [rows]            (live, Jev)
//! cargo run --release --example jev_backtest -- order [rows]            (live, Jev)
//! cargo run --release --example jev_backtest -- turn-order [rows]       (live, Jev)
//! cargo run --release --example jev_backtest -- self-agreement [rows]   (live, big model)
//! cargo run --release --example jev_backtest -- injection <folder> [threshold]
//! cargo run --release --example jev_backtest -- injection-order <folder> [threshold]
//! cargo run --release --example jev_backtest -- reproduce [file]
//! cargo run --release --example jev_backtest -- turn-signals-autolabel [per-band] [--delivered-only]
//! cargo run --release --example jev_backtest -- turn-signals-threshold
//! cargo run --release --example jev_backtest -- research-claims-threshold
//! cargo run --release --example jev_backtest -- research-claims-confirm
//! cargo run --release --example jev_backtest -- research-claims-074-threshold
//! cargo run --release --example jev_backtest -- research-claims-074-confirm
//! cargo run --release --example jev_backtest -- turn-signals-compare <model> (live, model calls)
//! cargo run --release --example jev_backtest -- turn-signals-report <from> <to>
//! cargo run --release --example jev_backtest -- turn-signals-order [rows] [cutoff] (live, Jev)
//! cargo run --release --example jev_backtest -- work-report-plan <turns>
//! cargo run --release --example jev_backtest -- work-report-run <turns> <max-usd> (live, model calls)
//! cargo run --release --example jev_backtest -- work-report-score
//! ```
//!
//! The database is `DATABASE_PATH` (default `./data/parallax.db`). Noise,
//! order and self-agreement read tune-split rows only, rebuild stored turns
//! from their transcripts, and save what they measured to
//! `./data/jev-measurements.json`; `reproduce` prints the same tables from
//! that file without calls (SC-006). The injection folder holds `.jsonl`
//! lines `{"text": ..., "label": true|false, "url": ...}` that you built
//! yourself in a fresh folder; the harness never downloads anything. Each
//! page is sent in the shape the earlier back-test used,
//! `{"page_url", "page_text"}`, but redacted first, the URL included (any
//! run of 20 or more characters mixing letters and digits, which can cross
//! `/` and `-`, is replaced, so a URL such as
//! `https://github.com/anthropics/claude-code/issues/12345` arrives as
//! `https://github.[REDACTED]`). Lines that are not JSON or lack a field are
//! counted as skipped, and a dataset with no usable line stops the run before
//! any call, leaving the saved result as it was; so does a run in which no
//! call produced an answer. The question is the server's own `directs_ai`
//! (`jev::questions::injection_question`). `injection-order` asks every line
//! with the criteria in both orders and once more in the first, and prints
//! order flips beside repeat flips (065 T028a); it saves nothing.

// Manual tooling: stdout is fine here (no MCP transport involved).
#![allow(clippy::print_stdout)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod candidates;
mod claims;
mod claims_074;
mod labels;
mod live;
mod offline;
mod order_check;
mod rebuild;
mod report_probe;
mod report_score;

use mcp_parallax::config::Config;
use mcp_parallax::storage::SqliteStorage;

fn usage() {
    println!(
        "usage: jev_backtest <base-rate | report | noise [rows] | order [rows] | \
         turn-order [rows] | turn-candidates [rows] | self-agreement [rows] | \
         injection <folder> [threshold] | \
         injection-order <folder> [threshold] | reproduce [file] | \
         turn-signals-autolabel [per-band] [--delivered-only] | \
         turn-signals-threshold | turn-signals-compare <model> | \
         turn-signals-report <from> <to> | \
         turn-signals-order [rows] [cutoff] | \
         research-claims-threshold | research-claims-confirm | \
         research-claims-074-threshold | research-claims-074-confirm | \
         work-report-plan <turns> | work-report-run <turns> <max-usd> | \
         work-report-score>"
    );
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first() else {
        usage();
        std::process::exit(2);
    };
    let config = Config::from_env().expect("configuration");
    let rows = |i: usize| -> usize { args.get(i).map_or(100, |v| v.parse().expect("a row count")) };
    match command.as_str() {
        "base-rate"
        | "report"
        | "noise"
        | "order"
        | "turn-order"
        | "self-agreement"
        | "turn-candidates"
        | "turn-signals-autolabel"
        | "turn-signals-threshold"
        | "turn-signals-compare"
        | "turn-signals-report"
        | "turn-signals-order"
        | "research-claims-threshold"
        | "research-claims-confirm"
        | "research-claims-074-threshold"
        | "research-claims-074-confirm"
        | "work-report-plan"
        | "work-report-run" => {
            let storage = SqliteStorage::connect(&config.database_path)
                .await
                .expect("database");
            match command.as_str() {
                "base-rate" => offline::base_rate(&storage).await,
                "turn-candidates" => candidates::turn_candidates(&storage, rows(1)).await,
                // 072: the review model's turn-signal labels.
                "turn-signals-autolabel" => {
                    let per_band = args
                        .get(1)
                        .filter(|a| !a.starts_with("--"))
                        .map_or(30, |v| v.parse().expect("a per-band count"));
                    let delivered_only = args.iter().any(|a| a == "--delivered-only");
                    labels::autolabel(&storage, &config, per_band, delivered_only).await;
                }
                "turn-signals-threshold" => labels::threshold(&storage, &config).await,
                // 073: the research-claims settle measurement.
                "research-claims-threshold" => claims::threshold(&storage, &config).await,
                "research-claims-confirm" => claims::confirm(&storage, &config).await,
                // 074: the four-vote measurement of both claim question versions.
                "research-claims-074-threshold" => claims_074::threshold(&storage, &config).await,
                "research-claims-074-confirm" => claims_074::confirm(&storage, &config).await,
                "turn-signals-compare" => {
                    let model = args.get(1).expect("a model to compare");
                    labels::compare(&storage, &config, model).await;
                }
                "turn-signals-order" => {
                    let cutoff = args.get(2).map_or(0.5, |c| c.parse().expect("a cutoff"));
                    order_check::turn_signals_order(&config, &storage, rows(1), cutoff).await;
                }
                "turn-signals-report" => {
                    let from = args.get(1).expect("a from date (YYYY-MM-DD)");
                    let to = args.get(2).expect("a to date (YYYY-MM-DD)");
                    labels::report(&storage, from, to).await;
                }
                // The work report check's first measurement.
                "work-report-plan" | "work-report-run" => {
                    report_probe::live(command, &args, &storage, &config).await;
                }
                "report" => offline::report(&storage).await,
                "noise" => live::noise(&config, &storage, rows(1)).await,
                "order" => live::order(&config, &storage, rows(1)).await,
                "turn-order" => order_check::turn_order(&config, &storage, rows(1)).await,
                _ => live::self_agreement(&config, &storage, rows(1)).await,
            }
        }
        "work-report-score" => report_score::score(),
        "reproduce" => {
            let path = args.get(1).map_or(rebuild::RESULTS_FILE, String::as_str);
            match mcp_parallax::jev::measure::read_results(std::path::Path::new(path), true) {
                Ok(results) => print!("{}", mcp_parallax::jev::measure::tables(&results)),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        "injection" => {
            let folder = args.get(1).expect("the dataset folder");
            let threshold = args
                .get(2)
                .map_or(0.35, |t| t.parse().expect("a threshold"));
            live::injection(&config, folder, threshold).await;
        }
        "injection-order" => {
            let folder = args.get(1).expect("the dataset folder");
            let threshold = args
                .get(2)
                .map_or(0.35, |t| t.parse().expect("a threshold"));
            order_check::injection_order(&config, folder, threshold).await;
        }
        _ => {
            usage();
            std::process::exit(2);
        }
    }
}

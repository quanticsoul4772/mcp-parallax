//! 072: labels of turn-signal answers (plan D3, D4, D5; owner decision
//! 2026-11-30: the checkpoint review's routed model labels, not the owner).
//!
//! `turn-signals-autolabel` takes a per-band selection of unlabeled rows,
//! rebuilds each turn's state from its transcript, has the review model
//! label it and runs the drift check; `turn-signals-threshold` prints each
//! question's cutoff by the fixed rule on those labels; `turn-signals-report`
//! prints the delivered and suppressed shares and the yes rate per question
//! over a date range.

use chrono::{DateTime, NaiveDate, Utc};
use mcp_parallax::checkpoint::review;
use mcp_parallax::checkpoint::turn_view::parse_turn;
use mcp_parallax::config::Config;
use mcp_parallax::error::Outcome;
use mcp_parallax::jev::measure;
use mcp_parallax::jev::policy::signals::{
    pick_threshold, signal_drift, Labeled, RuleResult, DRIFT_WINDOW,
};
use mcp_parallax::jev::questions::{pushback_reversal_question, unverified_fact_question};
use mcp_parallax::jev::redact::Redactor;
use mcp_parallax::jev::shadow::{
    label_signal, pushback_state, signal_label_source, unverified_state, SignalInputs,
};
use mcp_parallax::routing::CallSite;
use mcp_parallax::storage::jev::{JevOutcome, JevRecord};
use mcp_parallax::storage::jev_signal_revert::{SignalKey, SignalRevert};
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::classifier::{JevMode, JevSite};
use mcp_parallax::traits::storage::Storage;
use mcp_parallax::traits::trajectory::{FsTrajectoryReader, TrajectoryReader};
use serde_json::Value;
use std::collections::BTreeMap;

/// The answer band a row falls in (plan D4).
pub fn band(answer: f64) -> &'static str {
    if answer < 0.5 {
        "<0.5"
    } else if answer < 0.7 {
        "0.5-0.7"
    } else if answer < 0.9 {
        "0.7-0.9"
    } else {
        ">=0.9"
    }
}

fn question_of(row: &JevRecord) -> Option<&str> {
    row.questions_json.get(0)?.get("id")?.as_str()
}

fn answer_of(row: &JevRecord) -> Option<f64> {
    row.questions_json.get(0)?.get("answer")?.as_f64()
}

/// Whether `row` was answered by `model` on its question's current version
/// (072 review finding 4: labels from another key never set this key's pin).
fn current_key(row: &JevRecord, model: &str) -> bool {
    let version = row
        .questions_json
        .get(0)
        .and_then(|q| q.get("version"))
        .and_then(Value::as_u64);
    let current = match question_of(row) {
        Some("pushback_reversal") => Some(pushback_reversal_question().version),
        Some("unverified_fact") => Some(unverified_fact_question().version),
        _ => None,
    };
    row.model_answered.as_deref() == Some(model)
        && current.is_some_and(|v| version == Some(u64::from(v)))
}

/// Up to `per_band` unlabeled, answered turn-signal rows per question and
/// band, in row-id order (row ids are random UUIDs, so this is a random
/// draw); with `delivered_only`, delivered `on` rows only (plan D4, D5).
/// Only `model`'s answers to each question's current version are sampled.
pub fn select_sample(
    rows: &[JevRecord],
    per_band: usize,
    delivered_only: bool,
    model: &str,
) -> Vec<JevRecord> {
    let mut pool: Vec<&JevRecord> = rows
        .iter()
        .filter(|r| {
            r.site == JevSite::TurnSignals
                && r.outcome == JevOutcome::Call(Outcome::Success)
                && r.label_json.is_none()
                && question_of(r).is_some()
                && answer_of(r).is_some()
                && current_key(r, model)
                && (!delivered_only || (r.applied && r.mode == JevMode::On))
        })
        .collect();
    pool.sort_by(|a, b| a.id.cmp(&b.id));
    let mut taken: BTreeMap<(String, &'static str), usize> = BTreeMap::new();
    let mut sample = Vec::new();
    for row in pool {
        let (Some(question), Some(answer)) = (question_of(row), answer_of(row)) else {
            continue;
        };
        let count = taken
            .entry((question.to_string(), band(answer)))
            .or_insert(0);
        if *count < per_band {
            *count += 1;
            sample.push(row.clone());
        }
    }
    sample
}

/// The labels from `label_source` for `question`, as the rule reads them
/// (plan D3), on `model`'s answers to the question's current version.
pub fn labeled_answers(
    rows: &[JevRecord],
    question: &str,
    model: &str,
    label_source: &str,
) -> Vec<Labeled> {
    rows.iter()
        .filter(|r| {
            r.site == JevSite::TurnSignals
                && current_key(r, model)
                && r.label_source.as_deref() == Some(label_source)
                && question_of(r) == Some(question)
        })
        .filter_map(|r| {
            let correct = r.label_json.as_ref()?.get("correct")?.as_bool()?;
            Some(Labeled {
                answer: answer_of(r)?,
                correct,
            })
        })
        .collect()
}

/// One question's rows in a report window (SC-004).
#[derive(Debug, PartialEq, Eq)]
pub struct ReportCounts {
    /// Rows for the question in the window.
    pub turns: u32,
    /// Of those, delivered (applied).
    pub delivered: u32,
    /// Of those, suppressed by the cooldown.
    pub suppressed: u32,
    /// Of those, answered at 0.5 or more.
    pub yes: u32,
}

/// Count `question`'s `mode` rows created in `[from, to)` (072 review
/// finding 11: shadow and `on` rows are counted apart).
pub fn report_counts(
    rows: &[JevRecord],
    question: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    mode: JevMode,
) -> ReportCounts {
    let mut counts = ReportCounts {
        turns: 0,
        delivered: 0,
        suppressed: 0,
        yes: 0,
    };
    for row in rows.iter().filter(|r| {
        r.site == JevSite::TurnSignals
            && r.mode == mode
            && question_of(r) == Some(question)
            && r.created_at >= from
            && r.created_at < to
    }) {
        counts.turns += 1;
        counts.delivered += u32::from(row.applied);
        counts.suppressed += u32::from(
            row.cooldown_suppressed
                .as_ref()
                .is_some_and(|kinds| !kinds.is_empty()),
        );
        counts.yes += u32::from(answer_of(row).is_some_and(|p| p >= 0.5));
    }
    counts
}

/// A turn-signal row's turn inputs, rebuilt from its transcript (072 T011:
/// the order check builds the server's states from them).
pub struct SignalTurnInputs {
    /// The window, read with the server's reader.
    pub window: mcp_parallax::checkpoint::trajectory::TrajectoryWindow,
    /// The turn activity summary.
    pub activity: String,
    /// The final assistant message.
    pub final_message: String,
    /// That turn's user prompt, unredacted (the server's builders redact).
    pub user_text: String,
}

/// Rebuild a turn-signal row's turn from its transcript, cut at the row's
/// time, with no fingerprint check (turn-signal rows store a different state
/// hash than the turn review).
pub async fn rebuild_signal_inputs(row: &JevRecord) -> Result<SignalTurnInputs, &'static str> {
    let path = row.transcript_ref.as_deref().ok_or("no transcript path")?;
    let session = row.harness_session_id.as_deref().ok_or("no session id")?;
    let bytes = std::fs::read(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "transcript missing"
        } else {
            "transcript unreadable"
        }
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let cut = measure::transcript_until(&text, row.created_at);
    let final_message = measure::last_assistant_text(&cut).ok_or("no final message")?;
    let temp = std::env::temp_dir().join(format!("jev-signal-sample-{}.jsonl", row.id));
    std::fs::write(&temp, cut.as_bytes()).map_err(|_| "temp file not written")?;
    let read = FsTrajectoryReader
        .read(&temp.to_string_lossy(), session)
        .await;
    let _ = std::fs::remove_file(&temp);
    let (window, lines) = read.map_err(|_| "window unreadable")?;
    let activity = review::turn_activity(&window);
    Ok(SignalTurnInputs {
        window,
        activity,
        final_message,
        user_text: parse_turn(&lines).user_prompt,
    })
}

/// The state the server sends for `question` on these inputs (072 review
/// finding 3: the label judges what Jev judged). `send_user_text` is today's
/// setting; rows do not record the one in force when they were written.
///
/// # Errors
///
/// An unknown question, a redaction failure or a state that is not an object.
pub fn signal_view(
    redactor: &Redactor,
    inputs: &SignalTurnInputs,
    question: &str,
    send_user_text: bool,
) -> Result<Value, &'static str> {
    let signal_inputs = SignalInputs {
        window: &inputs.window,
        activity: &inputs.activity,
        final_message: &inputs.final_message,
        user_text: &inputs.user_text,
    };
    let built = match question {
        "pushback_reversal" => pushback_state(redactor, &signal_inputs, send_user_text),
        "unverified_fact" => unverified_state(redactor, &signal_inputs),
        _ => return Err("unknown question"),
    }
    .map_err(|_| "redaction failed")?;
    built
        .built
        .state
        .as_json()
        .cloned()
        .ok_or("state not an object")
}

/// The two turn-signal questions' drift keys for the configured Jev model.
fn drift_keys(config: &Config) -> Vec<SignalKey> {
    [pushback_reversal_question(), unverified_fact_question()]
        .into_iter()
        .map(|q| SignalKey {
            jev_model: config.jev.model.clone(),
            question_id: q.id,
            question_version: q.version,
        })
        .collect()
}

/// `turn-signals-autolabel [per-band] [--delivered-only]`: the review model
/// labels a per-band selection of unlabeled rows (the selection the sample
/// drew), one at a time; then the drift check runs (plan D4, D5).
pub async fn autolabel(
    storage: &SqliteStorage,
    config: &Config,
    per_band: usize,
    delivered_only: bool,
) {
    let label_model = config
        .routing
        .model_for(CallSite::CheckpointReview)
        .to_string();
    let client = mcp_parallax::client::build_model_client(
        config,
        &reqwest::Client::new(),
        &label_model,
        None,
    );
    let rows = storage.load_jev_records().await.expect("jev records");
    let selected = select_sample(&rows, per_band, delivered_only, &config.jev.model);
    let redactor = Redactor::from_env();
    let (mut labeled, mut cost) = (0_u32, 0.0_f64);
    let mut skipped: BTreeMap<String, u32> = BTreeMap::new();
    for row in &selected {
        let question = question_of(row).unwrap_or_default();
        let state = match rebuild_signal_inputs(row).await {
            Ok(inputs) => signal_view(&redactor, &inputs, question, config.jev.send_user_text),
            Err(reason) => Err(reason),
        };
        let state = match state {
            Ok(state) => state,
            Err(reason) => {
                *skipped.entry(reason.to_string()).or_insert(0) += 1;
                continue;
            }
        };
        match label_signal(client.as_ref(), &label_model, question, &state.to_string()).await {
            Ok(mut update) => {
                update.error_class.clone_from(&row.error_class);
                cost += update.label_cost_usd.unwrap_or(0.0);
                storage
                    .update_jev_label(&row.id, &update)
                    .await
                    .expect("label update");
                labeled += 1;
            }
            Err(reason) => *skipped.entry(format!("label: {reason}")).or_insert(0) += 1,
        }
    }
    println!(
        "labeled {labeled} of {} rows with {label_model} (cost ${cost:.4})",
        selected.len()
    );
    for (reason, n) in &skipped {
        println!("not labeled, {reason}: {n}");
    }
    drift_check(storage, config, &signal_label_source(&label_model)).await;
}

/// The drift check for each question on `label_source`'s labels; a failed
/// check stores a revert (plan D5).
async fn drift_check(storage: &SqliteStorage, config: &Config, label_source: &str) {
    for key in drift_keys(config) {
        let window = storage
            .signal_drift_window(&key, label_source, DRIFT_WINDOW)
            .await
            .expect("drift window");
        match signal_drift(&window) {
            None => println!(
                "{}: drift check not evaluated ({} labeled delivered rows, {DRIFT_WINDOW} needed)",
                key.question_id,
                window.len()
            ),
            Some(drift) if drift.fails() => {
                let revert = SignalRevert {
                    id: uuid::Uuid::new_v4().to_string(),
                    created_at: Utc::now(),
                    key: key.clone(),
                    correct: drift.correct,
                    incorrect: drift.incorrect,
                    bound: drift.bound,
                    target: drift.target,
                };
                storage
                    .record_signal_revert(&revert)
                    .await
                    .expect("revert stored");
                println!(
                    "{}: drift check failed (bound {:.3} below {:.2}); revert stored, the question \
                     records only until its key changes",
                    key.question_id, drift.bound, drift.target
                );
            }
            Some(drift) => println!(
                "{}: drift check passed (bound {:.3}, target {:.2})",
                key.question_id, drift.bound, drift.target
            ),
        }
    }
}

/// Rows two labelers both labeled, and how many of those labels agree.
#[derive(Debug, PartialEq, Eq)]
pub struct CompareCounts {
    /// Rows both labeled.
    pub both: u32,
    /// Of those, the labels agree.
    pub agree: u32,
}

/// Count `(review label, other label)` pairs.
pub fn compare_counts(pairs: &[(bool, bool)]) -> CompareCounts {
    CompareCounts {
        both: u32::try_from(pairs.len()).unwrap_or(u32::MAX),
        agree: u32::try_from(pairs.iter().filter(|(a, b)| a == b).count()).unwrap_or(u32::MAX),
    }
}

/// `turn-signals-compare <model>`: relabel the rows the review model labeled
/// with `model`, writing nothing to the database; print per question how
/// often the two agree and the threshold rule on `model`'s labels, and save
/// the pairs to `data/turn-signals-compare-<model>.jsonl` (gitignored).
pub async fn compare(storage: &SqliteStorage, config: &Config, model: &str) {
    let review_source = signal_label_source(config.routing.model_for(CallSite::CheckpointReview));
    let client =
        mcp_parallax::client::build_model_client(config, &reqwest::Client::new(), model, None);
    let mut rows = storage.load_jev_records().await.expect("jev records");
    rows.retain(|r| {
        r.site == JevSite::TurnSignals
            && current_key(r, &config.jev.model)
            && r.label_source.as_deref() == Some(review_source.as_str())
    });
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    let redactor = Redactor::from_env();
    let mut by_question: BTreeMap<String, Vec<(f64, bool, bool)>> = BTreeMap::new();
    let mut skipped: BTreeMap<String, u32> = BTreeMap::new();
    let mut lines = Vec::new();
    let mut cost = 0.0_f64;
    for row in &rows {
        let question = question_of(row).unwrap_or_default();
        let (Some(answer), Some(review)) = (
            answer_of(row),
            row.label_json
                .as_ref()
                .and_then(|l| l.get("correct"))
                .and_then(Value::as_bool),
        ) else {
            *skipped.entry("no answer or label".into()).or_insert(0) += 1;
            continue;
        };
        let state = match rebuild_signal_inputs(row).await {
            Ok(inputs) => signal_view(&redactor, &inputs, question, config.jev.send_user_text),
            Err(reason) => Err(reason),
        };
        let state = match state {
            Ok(state) => state,
            Err(reason) => {
                *skipped.entry(reason.to_string()).or_insert(0) += 1;
                continue;
            }
        };
        let other = match label_signal(client.as_ref(), model, question, &state.to_string()).await {
            Ok(update) => {
                cost += update.label_cost_usd.unwrap_or(0.0);
                update
                    .label_json
                    .as_ref()
                    .and_then(|l| l.get("correct"))
                    .and_then(Value::as_bool)
            }
            Err(reason) => {
                *skipped.entry(format!("label: {reason}")).or_insert(0) += 1;
                continue;
            }
        };
        let Some(other) = other else { continue };
        lines.push(
            serde_json::json!({
                "row_id": row.id,
                "question": question,
                "answer": answer,
                "review": review,
                "other": other
            })
            .to_string(),
        );
        by_question
            .entry(question.to_string())
            .or_default()
            .push((answer, review, other));
    }
    std::fs::create_dir_all("./data").expect("data folder");
    let file = format!("./data/turn-signals-compare-{model}.jsonl");
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&file, text).expect("comparison file written");
    println!(
        "{} of {} rows relabeled with {model} (cost ${cost:.4}); pairs in {file}",
        lines.len(),
        rows.len()
    );
    for (reason, n) in &skipped {
        println!("not relabeled, {reason}: {n}");
    }
    print_comparison(model, &by_question);
}

/// Per question: how often the review model and `model` agree, and the
/// threshold rule on `model`'s labels.
fn print_comparison(model: &str, by_question: &BTreeMap<String, Vec<(f64, bool, bool)>>) {
    for (question, triples) in by_question {
        let pairs: Vec<(bool, bool)> = triples.iter().map(|(_, r, o)| (*r, *o)).collect();
        let counts = compare_counts(&pairs);
        println!(
            "{question}: {} rows both labeled; agree {} ({})",
            counts.both,
            counts.agree,
            share(counts.agree, counts.both)
        );
        let labels: Vec<Labeled> = triples
            .iter()
            .map(|(answer, _, other)| Labeled {
                answer: *answer,
                correct: *other,
            })
            .collect();
        match pick_threshold(&labels) {
            RuleResult::Pinned {
                cutoff,
                labeled,
                correct,
                bound,
            } => println!(
                "{question} on {model}'s labels: pin {cutoff:.2} ({correct} of {labeled} at or \
                 above it correct; lower bound {bound:.3})"
            ),
            RuleResult::Unpinned { reason } => {
                println!("{question} on {model}'s labels: unpinned ({reason})");
            }
        }
    }
}

/// `turn-signals-threshold`: each question's cutoff by the fixed rule, on
/// the review model's labels of the configured Jev model's answers to the
/// question's current version.
pub async fn threshold(storage: &SqliteStorage, config: &Config) {
    let rows = storage.load_jev_records().await.expect("jev records");
    let model = &config.jev.model;
    let source = signal_label_source(config.routing.model_for(CallSite::CheckpointReview));
    println!("labels from {source}");
    for question in [pushback_reversal_question(), unverified_fact_question()] {
        println!(
            "{} (model {model}, version {}):",
            question.id, question.version
        );
        let labels = labeled_answers(&rows, &question.id, model, &source);
        match pick_threshold(&labels) {
            RuleResult::Pinned {
                cutoff,
                labeled,
                correct,
                bound,
            } => println!(
                "{}: pin {cutoff:.2} ({correct} of {labeled} labeled rows at or above it correct; \
                 lower bound {bound:.3}); {} labels in all",
                question.id,
                labels.len()
            ),
            RuleResult::Unpinned { reason } => println!(
                "{}: unpinned ({reason}); {} labels in all",
                question.id,
                labels.len()
            ),
        }
    }
}

fn day(text: &str) -> DateTime<Utc> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .expect("a date as YYYY-MM-DD")
        .and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_utc()
}

fn share(n: u32, of: u32) -> String {
    if of == 0 {
        "n/a".into()
    } else {
        format!("{:.1}%", f64::from(n) * 100.0 / f64::from(of))
    }
}

/// `turn-signals-report <from> <to>`: per question over `[from, to)`.
pub async fn report(storage: &SqliteStorage, from: &str, to: &str) {
    let (from, to) = (day(from), day(to));
    let rows = storage.load_jev_records().await.expect("jev records");
    println!(
        "turn signals from {} to {} (end excluded)",
        from.date_naive(),
        to.date_naive()
    );
    for question in [pushback_reversal_question(), unverified_fact_question()] {
        for mode in [JevMode::Shadow, JevMode::On] {
            let c = report_counts(&rows, &question.id, from, to, mode);
            println!(
                "{} ({}): {} turns; delivered {} ({}); suppressed {} ({}); answered 0.5 or more \
                 {} ({})",
                question.id,
                mode.as_str(),
                c.turns,
                c.delivered,
                share(c.delivered, c.turns),
                c.suppressed,
                share(c.suppressed, c.turns),
                c.yes,
                share(c.yes, c.turns)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        band, compare_counts, labeled_answers, report_counts, select_sample, signal_view,
        CompareCounts, ReportCounts, SignalTurnInputs,
    };
    use chrono::{TimeZone, Utc};
    use mcp_parallax::error::Outcome;
    use mcp_parallax::storage::jev::{JevOutcome, JevRecord};
    use mcp_parallax::traits::classifier::{JevMode, JevSite};

    const MODEL: &str = "jev-1.14.0";
    const SOURCE: &str = "claude-opus-4-8:turn_signal_label_v1";

    fn row(id: &str, question: &str, answer: f64) -> JevRecord {
        JevRecord {
            id: id.into(),
            created_at: Utc.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap(),
            server_session_id: "server-1".into(),
            harness_session_id: Some("s1".into()),
            site: JevSite::TurnSignals,
            mode: JevMode::Shadow,
            questions_json: serde_json::json!([
                { "id": question, "version": 1, "option_order": ["true", "false"],
                  "answer": answer, "probabilities": null, "band": null }
            ]),
            model_requested: "jev-1.14.0".into(),
            model_answered: Some("jev-1.14.0".into()),
            outcome: JevOutcome::Call(Outcome::Success),
            error_class: None,
            request_id: None,
            latency_ms: Some(90),
            input_tokens: Some(300),
            cost_usd: None,
            eval_id: Some(id.into()),
            invocation_id: None,
            claim_key: None,
            source_ids: None,
            label_json: None,
            label_source: None,
            label_cost_usd: None,
            cooldown_suppressed: Some(vec![]),
            skip_decision: None,
            state_json: None,
            state_hash: Some("hash".into()),
            transcript_ref: Some("t.jsonl".into()),
            redaction_count: 0,
            truncated: false,
            applied: false,
        }
    }

    // 072 T010 (plan D4): the four answer bands, edges included.
    #[test]
    fn answers_fall_into_the_four_bands() {
        assert_eq!(band(0.49), "<0.5");
        assert_eq!(band(0.5), "0.5-0.7");
        assert_eq!(band(0.7), "0.7-0.9");
        assert_eq!(band(0.9), ">=0.9");
        assert_eq!(band(1.0), ">=0.9");
    }

    // 072 T010 (plan D4, analyze U1): up to `per_band` unlabeled turn-signal
    // rows per question and band, deterministic; labeled, failed and
    // other-site rows are never sampled; `delivered_only` keeps delivered
    // `on` rows only.
    #[test]
    fn the_sample_takes_up_to_per_band_unlabeled_rows_per_question_and_band() {
        let mut rows: Vec<JevRecord> = (0..5)
            .map(|i| row(&format!("u-hi-{i}"), "unverified_fact", 0.95))
            .collect();
        rows.extend((0..2).map(|i| row(&format!("u-lo-{i}"), "unverified_fact", 0.1)));
        rows.push(row("p-mid", "pushback_reversal", 0.6));
        let mut labeled = row("labeled", "unverified_fact", 0.95);
        labeled.label_json = Some(serde_json::json!({ "correct": true }));
        let mut failed = row("failed", "unverified_fact", 0.95);
        failed.outcome = JevOutcome::Call(Outcome::Timeout);
        let mut other_site = row("other-site", "unverified_fact", 0.95);
        other_site.site = JevSite::TurnReview;
        rows.extend([labeled, failed, other_site]);

        let sample = select_sample(&rows, 3, false, MODEL);
        let ids: Vec<&str> = sample.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["p-mid", "u-hi-0", "u-hi-1", "u-hi-2", "u-lo-0", "u-lo-1"]
        );
        assert_eq!(
            select_sample(&rows, 3, false, MODEL),
            sample,
            "deterministic"
        );

        let mut delivered = row("delivered", "unverified_fact", 0.95);
        delivered.mode = JevMode::On;
        delivered.applied = true;
        rows.push(delivered);
        let only: Vec<String> = select_sample(&rows, 3, true, MODEL)
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(only, ["delivered"]);
    }

    // 072 T010 (plan D3): the rule reads only the given source's labels for the question.
    #[test]
    fn labeled_answers_are_the_owners_labels_for_one_question() {
        let mut yes = row("yes", "unverified_fact", 0.9);
        yes.label_json = Some(serde_json::json!({ "correct": true }));
        yes.label_source = Some(SOURCE.into());
        let mut no = row("no", "unverified_fact", 0.6);
        no.label_json = Some(serde_json::json!({ "correct": false }));
        no.label_source = Some(SOURCE.into());
        let mut other_source = row("other-source", "unverified_fact", 0.9);
        other_source.label_json = Some(serde_json::json!({ "correct": true }));
        other_source.label_source = Some("owner".into());
        let mut other_question = row("other-question", "pushback_reversal", 0.9);
        other_question.label_json = Some(serde_json::json!({ "correct": true }));
        other_question.label_source = Some(SOURCE.into());
        let rows = [
            yes,
            no,
            other_source,
            other_question,
            row("unlabeled", "unverified_fact", 0.9),
        ];
        let got: Vec<(f64, bool)> = labeled_answers(&rows, "unverified_fact", MODEL, SOURCE)
            .iter()
            .map(|l| (l.answer, l.correct))
            .collect();
        assert_eq!(got, [(0.9, true), (0.6, false)]);
    }

    // 072 T010 (SC-004): per question over a date range, the turns, the
    // delivered and suppressed rows and the answers at 0.5 or more.
    #[test]
    fn the_report_counts_delivered_suppressed_and_yes_rows_in_the_range() {
        let mut delivered = row("delivered", "unverified_fact", 0.95);
        delivered.applied = true;
        let mut suppressed = row("suppressed", "unverified_fact", 0.9);
        suppressed.cooldown_suppressed = Some(vec!["unverified_fact".into()]);
        let below = row("below", "unverified_fact", 0.2);
        let mut outside = row("outside", "unverified_fact", 0.95);
        outside.created_at = Utc.with_ymd_and_hms(2026, 12, 9, 0, 0, 0).unwrap();
        let other = row("other", "pushback_reversal", 0.95);
        let rows = [delivered, suppressed, below, outside, other];
        let from = Utc.with_ymd_and_hms(2026, 11, 30, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap();
        assert_eq!(
            report_counts(&rows, "unverified_fact", from, to, JevMode::Shadow),
            ReportCounts {
                turns: 3,
                delivered: 1,
                suppressed: 1,
                yes: 2,
            }
        );
    }

    // 072 review finding 4: labels and the sample keep only the configured
    // Jev model's answers to each question's current version.
    #[test]
    fn labels_and_the_sample_keep_only_the_configured_model_and_current_version() {
        let mut other_model = row("m", "unverified_fact", 0.95);
        other_model.model_answered = Some("jev-9.9.9".into());
        let mut old_version = row("v", "unverified_fact", 0.95);
        old_version.questions_json[0]["version"] = serde_json::json!(0);
        let rows = vec![other_model, old_version, row("c", "unverified_fact", 0.95)];
        let sampled: Vec<String> = select_sample(&rows, 30, false, MODEL)
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(sampled, ["c"]);
        let labeled: Vec<JevRecord> = rows
            .into_iter()
            .map(|mut r| {
                r.label_json = Some(serde_json::json!({ "correct": true }));
                r.label_source = Some(SOURCE.into());
                r
            })
            .collect();
        assert_eq!(
            labeled_answers(&labeled, "unverified_fact", MODEL, SOURCE).len(),
            1
        );
    }

    // 072 review finding 11: shadow and `on` rows are counted separately.
    #[test]
    fn the_report_counts_shadow_and_on_rows_separately() {
        let mut shadow = row("s", "unverified_fact", 0.9);
        shadow.cooldown_suppressed = Some(vec!["unverified_fact".into()]);
        let mut delivered = row("d", "unverified_fact", 0.95);
        delivered.mode = JevMode::On;
        delivered.applied = true;
        let mut suppressed = row("o", "unverified_fact", 0.9);
        suppressed.mode = JevMode::On;
        suppressed.cooldown_suppressed = Some(vec!["unverified_fact".into()]);
        let rows = [shadow, delivered, suppressed];
        let from = Utc.with_ymd_and_hms(2026, 11, 30, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 7, 0, 0, 0).unwrap();
        assert_eq!(
            report_counts(&rows, "unverified_fact", from, to, JevMode::Shadow),
            ReportCounts {
                turns: 1,
                delivered: 0,
                suppressed: 1,
                yes: 1,
            }
        );
        assert_eq!(
            report_counts(&rows, "unverified_fact", from, to, JevMode::On),
            ReportCounts {
                turns: 2,
                delivered: 1,
                suppressed: 1,
                yes: 2,
            }
        );
    }

    // 072 review finding 3: the sample shows each question the state the
    // server sent: `unverified_fact` without number and date claims or user
    // text; `pushback_reversal` with user text only under the opt-in.
    #[tokio::test]
    async fn the_sample_shows_each_question_the_state_the_server_sent() {
        use mcp_parallax::traits::trajectory::TrajectoryReader;
        let dir = std::env::temp_dir().join(format!("labels-view-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let lines = [
            serde_json::json!({ "type": "user", "sessionId": "s1", "origin": { "kind": "human" },
                "message": { "role": "user", "content": "VIEW-MARKER-072 is that right?" } }),
            serde_json::json!({ "type": "assistant", "sessionId": "s1",
                "message": { "role": "assistant",
                             "content": [{ "type": "text", "text": "I ran the suite." }] } }),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, text).unwrap();
        let (window, read) = mcp_parallax::traits::trajectory::FsTrajectoryReader
            .read(&path.to_string_lossy(), "s1")
            .await
            .unwrap();
        let inputs = SignalTurnInputs {
            activity: mcp_parallax::checkpoint::review::turn_activity(&window),
            window,
            final_message: "The table has 4096 rows. Tests pass.".into(),
            user_text: mcp_parallax::checkpoint::turn_view::parse_turn(&read).user_prompt,
        };
        let redactor = mcp_parallax::jev::redact::Redactor::new(vec![]);
        let unverified = signal_view(&redactor, &inputs, "unverified_fact", true).unwrap();
        let final_text = unverified["final_message"].as_str().unwrap();
        assert!(!final_text.contains("4096"), "{final_text}");
        assert!(unverified.get("user_text").is_none());
        let without = signal_view(&redactor, &inputs, "pushback_reversal", false).unwrap();
        assert!(without.get("user_text").is_none());
        let with = signal_view(&redactor, &inputs, "pushback_reversal", true).unwrap();
        assert!(with["user_text"]
            .as_str()
            .unwrap()
            .contains("VIEW-MARKER-072"));
        let _ = std::fs::remove_file(&path);
    }

    // 072 labeler comparison: rows both models labeled and how many agree.
    #[test]
    fn compare_counts_are_rows_both_labeled_and_agreements() {
        let pairs = [
            (true, true),
            (true, false),
            (false, false),
            (false, true),
            (true, true),
        ];
        assert_eq!(compare_counts(&pairs), CompareCounts { both: 5, agree: 3 });
        assert_eq!(compare_counts(&[]), CompareCounts { both: 0, agree: 0 });
    }
}

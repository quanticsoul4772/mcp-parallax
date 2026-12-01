//! 072 T010: the owner's labels of turn-signal answers (plan D3, D4, D5).
//!
//! `turn-signals-sample` writes a per-band sample of unlabeled rows, each turn
//! rebuilt from its transcript, to `data/turn-signals-sample.jsonl`;
//! `turn-signals-labels` imports the owner's `correct` marks and runs the
//! drift check; `turn-signals-threshold` prints each question's cutoff by the
//! fixed rule; `turn-signals-report` prints the delivered and suppressed
//! shares and the yes rate per question over a date range.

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
use mcp_parallax::jev::shadow::turn_state;
use mcp_parallax::storage::jev::{JevLabelUpdate, JevOutcome, JevRecord};
use mcp_parallax::storage::jev_signal_revert::{SignalKey, SignalRevert, OWNER_LABEL_SOURCE};
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::classifier::{JevMode, JevSite};
use mcp_parallax::traits::storage::Storage;
use mcp_parallax::traits::trajectory::{FsTrajectoryReader, TrajectoryReader};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Where the sample is written (gitignored, beside the databases).
pub const SAMPLE_FILE: &str = "./data/turn-signals-sample.jsonl";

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

/// Up to `per_band` unlabeled, answered turn-signal rows per question and
/// band, in row-id order (row ids are random UUIDs, so this is a random
/// draw); with `delivered_only`, delivered `on` rows only (plan D4, D5).
pub fn select_sample(rows: &[JevRecord], per_band: usize, delivered_only: bool) -> Vec<JevRecord> {
    let mut pool: Vec<&JevRecord> = rows
        .iter()
        .filter(|r| {
            r.site == JevSite::TurnSignals
                && r.outcome == JevOutcome::Call(Outcome::Success)
                && r.label_json.is_none()
                && question_of(r).is_some()
                && answer_of(r).is_some()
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

/// The owner's marks read from a sample file.
#[derive(Debug, PartialEq, Eq)]
pub struct Marks {
    /// `(row id, correct)` for each marked line.
    pub entries: Vec<(String, bool)>,
    /// Lines with a row id and no `true`/`false` mark.
    pub unmarked: usize,
    /// Lines that are not JSON or have no row id.
    pub bad: usize,
}

/// Read the marks; blank lines are ignored.
pub fn parse_marks(text: &str) -> Marks {
    let mut parsed = Marks {
        entries: Vec::new(),
        unmarked: 0,
        bad: 0,
    };
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            parsed.bad += 1;
            continue;
        };
        match (
            value.get("row_id").and_then(Value::as_str),
            value.get("correct"),
        ) {
            (Some(id), Some(Value::Bool(correct))) => {
                parsed.entries.push((id.to_string(), *correct));
            }
            (Some(_), _) => parsed.unmarked += 1,
            (None, _) => parsed.bad += 1,
        }
    }
    parsed
}

/// The owner's labels for `question`, as the rule reads them (plan D3).
pub fn labeled_answers(rows: &[JevRecord], question: &str) -> Vec<Labeled> {
    rows.iter()
        .filter(|r| {
            r.site == JevSite::TurnSignals
                && r.label_source.as_deref() == Some(OWNER_LABEL_SOURCE)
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

/// Count `question`'s rows created in `[from, to)`.
pub fn report_counts(
    rows: &[JevRecord],
    question: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> ReportCounts {
    let mut counts = ReportCounts {
        turns: 0,
        delivered: 0,
        suppressed: 0,
        yes: 0,
    };
    for row in rows.iter().filter(|r| {
        r.site == JevSite::TurnSignals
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

/// A turn rebuilt for labeling: the redacted text the owner judges.
struct SignalTurn {
    final_message: String,
    statement_pairs: Value,
    user_prompt: String,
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

/// A turn-signal row's turn, rebuilt and redacted for labeling.
async fn rebuild_signal_turn(
    row: &JevRecord,
    redactor: &Redactor,
) -> Result<SignalTurn, &'static str> {
    let inputs = rebuild_signal_inputs(row).await?;
    let built = turn_state(
        redactor,
        &inputs.window,
        &inputs.activity,
        &inputs.final_message,
    )
    .map_err(|_| "redaction failed")?;
    let state = built.state.as_json().cloned().unwrap_or(Value::Null);
    let user_prompt = redactor
        .redact(&inputs.user_text)
        .map_err(|_| "redaction failed")?;
    Ok(SignalTurn {
        final_message: state["final_message"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        statement_pairs: state["statement_pairs"].clone(),
        user_prompt: user_prompt.as_str().to_string(),
    })
}

/// `turn-signals-sample [per-band] [--delivered-only]`.
pub async fn sample(storage: &SqliteStorage, per_band: usize, delivered_only: bool) {
    let rows = storage.load_jev_records().await.expect("jev records");
    let selected = select_sample(&rows, per_band, delivered_only);
    let redactor = Redactor::from_env();
    let mut lines = Vec::new();
    let mut skipped: BTreeMap<&'static str, u32> = BTreeMap::new();
    for row in &selected {
        match rebuild_signal_turn(row, &redactor).await {
            Ok(turn) => {
                let answer = answer_of(row).unwrap_or_default();
                lines.push(
                    json!({
                        "row_id": row.id,
                        "question": question_of(row).unwrap_or_default(),
                        "answer": answer,
                        "band": band(answer),
                        "final_message": turn.final_message,
                        "statement_pairs": turn.statement_pairs,
                        "user_prompt": turn.user_prompt,
                        "correct": null
                    })
                    .to_string(),
                );
            }
            Err(reason) => *skipped.entry(reason).or_insert(0) += 1,
        }
    }
    std::fs::create_dir_all("./data").expect("data folder");
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(SAMPLE_FILE, text).expect("sample file written");
    println!("sampled {} rows to {SAMPLE_FILE}", lines.len());
    for (reason, n) in &skipped {
        println!("not rebuilt, {reason}: {n}");
    }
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

/// `turn-signals-labels <file>`: import the marks, then run the drift check
/// for each question and store any revert (plan D5).
pub async fn import_labels(storage: &SqliteStorage, config: &Config, path: &str) {
    let text = std::fs::read_to_string(path).expect("the sample file");
    let marks = parse_marks(&text);
    let rows = storage.load_jev_records().await.expect("jev records");
    let by_id: HashMap<&str, &JevRecord> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let (mut imported, mut already, mut missing) = (0, 0, 0);
    for (id, correct) in &marks.entries {
        match by_id.get(id.as_str()) {
            None => missing += 1,
            Some(row) if row.label_json.is_some() => already += 1,
            Some(row) => {
                let update = JevLabelUpdate {
                    label_json: Some(json!({ "correct": correct })),
                    label_source: Some(OWNER_LABEL_SOURCE.to_string()),
                    label_cost_usd: None,
                    error_class: row.error_class.clone(),
                };
                storage
                    .update_jev_label(id, &update)
                    .await
                    .expect("label update");
                imported += 1;
            }
        }
    }
    println!(
        "imported {imported}; already labeled {already}; unknown row {missing}; unmarked {}; \
         unreadable {}",
        marks.unmarked, marks.bad
    );
    for key in drift_keys(config) {
        let window = storage
            .signal_drift_window(&key, DRIFT_WINDOW)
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

/// `turn-signals-threshold`: each question's cutoff by the fixed rule.
pub async fn threshold(storage: &SqliteStorage) {
    let rows = storage.load_jev_records().await.expect("jev records");
    for question in [pushback_reversal_question(), unverified_fact_question()] {
        let labels = labeled_answers(&rows, &question.id);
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
        let c = report_counts(&rows, &question.id, from, to);
        println!(
            "{}: {} turns; delivered {} ({}); suppressed {} ({}); answered 0.5 or more {} ({})",
            question.id,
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

#[cfg(test)]
mod tests {
    use super::{
        band, labeled_answers, parse_marks, report_counts, select_sample, Marks, ReportCounts,
    };
    use chrono::{TimeZone, Utc};
    use mcp_parallax::error::Outcome;
    use mcp_parallax::storage::jev::{JevOutcome, JevRecord};
    use mcp_parallax::traits::classifier::{JevMode, JevSite};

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

        let sample = select_sample(&rows, 3, false);
        let ids: Vec<&str> = sample.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["p-mid", "u-hi-0", "u-hi-1", "u-hi-2", "u-lo-0", "u-lo-1"]
        );
        assert_eq!(select_sample(&rows, 3, false), sample, "deterministic");

        let mut delivered = row("delivered", "unverified_fact", 0.95);
        delivered.mode = JevMode::On;
        delivered.applied = true;
        rows.push(delivered);
        let only: Vec<String> = select_sample(&rows, 3, true)
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(only, ["delivered"]);
    }

    // 072 T010: marks are read from the sample file; unmarked lines and lines
    // that are not JSON or lack a row id are counted, not imported.
    #[test]
    fn marks_are_read_and_unmarked_or_bad_lines_counted() {
        let text = concat!(
            "{\"row_id\":\"a\",\"correct\":true}\n",
            "{\"row_id\":\"b\",\"correct\":false}\n",
            "{\"row_id\":\"c\",\"correct\":null}\n",
            "not json\n",
            "{\"correct\":true}\n",
            "\n"
        );
        assert_eq!(
            parse_marks(text),
            Marks {
                entries: vec![("a".into(), true), ("b".into(), false)],
                unmarked: 1,
                bad: 2,
            }
        );
    }

    // 072 T010 (plan D3): the rule reads only owner labels for the question.
    #[test]
    fn labeled_answers_are_the_owners_labels_for_one_question() {
        let mut yes = row("yes", "unverified_fact", 0.9);
        yes.label_json = Some(serde_json::json!({ "correct": true }));
        yes.label_source = Some("owner".into());
        let mut no = row("no", "unverified_fact", 0.6);
        no.label_json = Some(serde_json::json!({ "correct": false }));
        no.label_source = Some("owner".into());
        let mut other_source = row("other-source", "unverified_fact", 0.9);
        other_source.label_json = Some(serde_json::json!({ "correct": true }));
        other_source.label_source = Some("claude-opus-4-8/checkpoint_review".into());
        let mut other_question = row("other-question", "pushback_reversal", 0.9);
        other_question.label_json = Some(serde_json::json!({ "correct": true }));
        other_question.label_source = Some("owner".into());
        let rows = [
            yes,
            no,
            other_source,
            other_question,
            row("unlabeled", "unverified_fact", 0.9),
        ];
        let got: Vec<(f64, bool)> = labeled_answers(&rows, "unverified_fact")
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
            report_counts(&rows, "unverified_fact", from, to),
            ReportCounts {
                turns: 3,
                delivered: 1,
                suppressed: 1,
                yes: 2,
            }
        );
    }
}

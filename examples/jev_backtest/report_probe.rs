//! The work report check's first measurement
//! (`claudedocs/experiments/work-report-check/design.md`).
//!
//! `work-report-plan <turns>` builds the sample's ledgers and prints sizes and
//! a price estimate, with no model call. `work-report-run <turns> <max-usd>`
//! runs the two calls per turn and appends one line per turn to
//! `./data/work-report-check.jsonl`. `work-report-score` prints the tables
//! from that file and the grades in `./data/work-report-check-grades.jsonl`.
//! Both files hold session text and stay under `./data`, which git ignores.

use mcp_parallax::checkpoint::ledger::{Ledger, GRADING_VIEW, MODEL_VIEW};
use mcp_parallax::checkpoint::report_check::{
    claims_prompt, claims_schema, class_outcome, parse_claims, parse_verdicts, sample_key,
    verdict_prompt, verdict_schema, ClassOutcome, Grade, Judged, FINAL_MESSAGE_CHARS,
};
use mcp_parallax::checkpoint::WINDOW_BYTES;
use mcp_parallax::config::Config;
use mcp_parallax::error::{AppError, Outcome};
use mcp_parallax::jev::measure;
use mcp_parallax::jev::redact::{RedactError, Redactor};
use mcp_parallax::routing::CallSite;
use mcp_parallax::storage::jev::JevRecord;
use mcp_parallax::storage::SqliteStorage;
use mcp_parallax::traits::classifier::JevSite;
use mcp_parallax::traits::client::{Completion, ModelClient};
use mcp_parallax::traits::trajectory::{FsTrajectoryReader, TrajectoryReader};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;

/// One line per finished turn.
const RESULTS_FILE: &str = "./data/work-report-check.jsonl";
/// One line per graded alarm: `{"row_id", "claim", "grade", "material"}`.
const GRADES_FILE: &str = "./data/work-report-check-grades.jsonl";
/// Turns in flight at once (design.md, safeguard 6).
const IN_FLIGHT: usize = 3;
/// A run stops after this many turns failed for reasons that do not stop it
/// at once.
const MAX_FAILED_TURNS: u32 = 10;

fn question_of(row: &JevRecord) -> Option<&str> {
    row.questions_json.get(0)?.get("id")?.as_str()
}

fn answer_of(row: &JevRecord) -> Option<f64> {
    row.questions_json.get(0)?.get("answer")?.as_f64()
}

/// The population in sample order: `unverified_fact` rows that hold an
/// answer, by [`sample_key`], ties by id.
fn population(mut rows: Vec<JevRecord>) -> Vec<JevRecord> {
    rows.retain(|r| {
        r.site == JevSite::TurnSignals
            && question_of(r) == Some("unverified_fact")
            && answer_of(r).is_some()
    });
    rows.sort_by(|a, b| (sample_key(&a.id), &a.id).cmp(&(sample_key(&b.id), &b.id)));
    rows
}

/// A sampled turn, rebuilt from its transcript.
struct Turn {
    row: JevRecord,
    final_message: String,
    ledger: Ledger,
}

/// Rebuild a row's turn: its transcript cut at the row's time, read with the
/// server's reader.
async fn rebuild(row: JevRecord) -> Result<Turn, &'static str> {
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
    let temp = std::env::temp_dir().join(format!("work-report-{}.jsonl", row.id));
    std::fs::write(&temp, cut.as_bytes()).map_err(|_| "temp file not written")?;
    let read = FsTrajectoryReader
        .read(&temp.to_string_lossy(), session)
        .await;
    let _ = std::fs::remove_file(&temp);
    let (_, lines) = read.map_err(|_| "window unreadable")?;
    let source_tail = u64::try_from(cut.len()).unwrap_or(u64::MAX) > WINDOW_BYTES;
    Ok(Turn {
        ledger: Ledger::build(&lines, source_tail),
        final_message,
        row,
    })
}

/// The first `turns` rows of the sample that rebuild, with why the others
/// before them did not.
async fn sample(
    storage: &SqliteStorage,
    turns: usize,
) -> (Vec<Turn>, BTreeMap<String, u32>, usize) {
    let rows = population(storage.load_jev_records().await.expect("jev records"));
    let total = rows.len();
    let mut skipped: BTreeMap<String, u32> = BTreeMap::new();
    let mut sampled = Vec::new();
    for row in rows {
        if sampled.len() == turns {
            break;
        }
        match rebuild(row).await {
            Ok(turn) => sampled.push(turn),
            Err(reason) => *skipped.entry(reason.to_string()).or_insert(0) += 1,
        }
    }
    (sampled, skipped, total)
}

fn review_model(config: &Config) -> String {
    config
        .routing
        .model_for(CallSite::CheckpointReview)
        .to_string()
}

fn first_chars(text: &str, max: usize) -> &str {
    text.char_indices()
        .nth(max)
        .map_or(text, |(at, _)| &text[..at])
}

/// A rough token count for a price estimate: four characters a token.
fn tokens(chars: usize) -> u64 {
    u64::try_from(chars / 4).unwrap_or(u64::MAX)
}

/// The two subcommands that read the database: `work-report-plan <turns>`
/// and `work-report-run <turns> <max-usd>`.
pub async fn live(command: &str, args: &[String], storage: &SqliteStorage, config: &Config) {
    let turns = args
        .get(1)
        .expect("a turn count")
        .parse()
        .expect("a turn count");
    if command == "work-report-plan" {
        plan(storage, config, turns).await;
    } else {
        let cap = args
            .get(2)
            .expect("a dollar cap")
            .parse()
            .expect("a dollar cap");
        run(storage, config, turns, cap).await;
    }
}

/// `work-report-plan <turns>`: the sample's sizes and a price estimate.
async fn plan(storage: &SqliteStorage, config: &Config, turns: usize) {
    let model = review_model(config);
    let (sampled, skipped, total) = sample(storage, turns).await;
    println!(
        "population: {total} unverified_fact rows with an answer; sample: {} turns rebuilt",
        sampled.len()
    );
    for (reason, n) in &skipped {
        println!("skipped before the sample filled, {reason}: {n}");
    }
    let sessions: BTreeSet<&str> = sampled
        .iter()
        .filter_map(|t| t.row.harness_session_id.as_deref())
        .collect();
    let (mut claim_chars, mut ledger_chars, mut empty, mut empty_turn) = (0, 0, 0_u32, 0_u32);
    let mut coverage: BTreeMap<&str, u32> = BTreeMap::new();
    for turn in &sampled {
        claim_chars += claims_prompt(first_chars(&turn.final_message, FINAL_MESSAGE_CHARS))
            .chars()
            .count();
        let rendered = turn.ledger.render(MODEL_VIEW);
        ledger_chars += verdict_prompt(&rendered.text, rendered.coverage, &[])
            .chars()
            .count();
        *coverage.entry(rendered.coverage.as_str()).or_insert(0) += 1;
        empty += u32::from(turn.ledger.entries.is_empty());
        empty_turn += u32::from(turn_calls(&turn.ledger) == 0);
    }
    let n = u64::try_from(sampled.len()).unwrap_or(u64::MAX);
    // Upper estimate: every turn makes both calls; 300 and 600 output tokens.
    let cost = mcp_parallax::telemetry::cost_usd(&model, tokens(claim_chars), 300 * n)
        + mcp_parallax::telemetry::cost_usd(&model, tokens(ledger_chars), 600 * n);
    println!(
        "sessions: {}; what the ledgers hold: {coverage:?}; no tool call in the session: \
         {empty}; none in the turn: {empty_turn}",
        sessions.len()
    );
    println!(
        "characters to send at most: {claim_chars} (claims calls), {ledger_chars} (verdict calls)"
    );
    println!("model: {model}; price at most about ${cost:.2} at the price table's rates");
}

/// The tool calls the ledger has from the current turn.
fn turn_calls(ledger: &Ledger) -> usize {
    ledger.entries.iter().filter(|e| e.in_turn).count()
}

/// A call's cost: the backend's own figure, else the price table's.
fn cost_of(model: &str, completion: &Completion) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    completion.reported_cost_micros.map_or_else(
        || {
            mcp_parallax::telemetry::cost_usd(
                model,
                completion.input_tokens,
                completion.output_tokens,
            )
        },
        |micros| micros as f64 / 1_000_000.0,
    )
}

/// Redaction failed, so nothing was sent.
fn unredacted(error: &RedactError) -> AppError {
    AppError::ValidationFailure(format!("nothing sent: {error}"))
}

/// Errors that end the run at once (design.md, safeguard 3).
const fn stops_the_run(outcome: Outcome) -> bool {
    matches!(
        outcome,
        Outcome::UsageLimit | Outcome::ProviderRejected | Outcome::ConfigError
    )
}

fn judged_json(judged: &[Judged]) -> Value {
    judged
        .iter()
        .map(|j| {
            json!({
                "claim": j.claim,
                "model_verdict": j.model_verdict.as_str(),
                "verdict": j.verdict.as_str(),
                "entries": j.entries,
                "reason": j.reason,
            })
        })
        .collect()
}

/// Run the two calls on one turn. `Ok` is the turn's result line and its
/// cost; `Err` is the error and what was spent before it.
async fn check_turn(
    client: &dyn ModelClient,
    model: &str,
    redactor: &Redactor,
    turn: &Turn,
) -> Result<(Value, f64), (AppError, f64)> {
    let message = redactor
        .redact_clipped(&turn.final_message)
        .map_err(|e| (unredacted(&e), 0.0))?;
    let message_text = first_chars(message.as_str(), FINAL_MESSAGE_CHARS);
    let claims_answer = client
        .complete(&claims_prompt(message_text), &claims_schema())
        .await
        .map_err(|e| (e, 0.0))?;
    let mut cost = cost_of(model, &claims_answer);
    let claims = parse_claims(&claims_answer.value);
    let rendered = turn.ledger.render(MODEL_VIEW);
    let mut line = json!({
        "row_id": turn.row.id,
        "session": turn.row.harness_session_id,
        "created_at": turn.row.created_at.to_rfc3339(),
        "model": model,
        "stored_answer": answer_of(&turn.row),
        "stored_label": turn.row.label_json.as_ref().and_then(|l| l.get("correct")).cloned(),
        "tool_calls": turn.ledger.entries.len(),
        "shown": rendered.shown.len(),
        "turn_tool_calls": turn_calls(&turn.ledger),
        "coverage": rendered.coverage.as_str(),
        "claims": claims,
        "judged": [],
        "final_message": message_text,
        "redactions": message.redactions(),
    });
    if claims.is_empty() {
        line["cost_usd"] = json!(cost);
        return Ok((line, cost));
    }
    let ledger = redactor
        .redact_clipped(&rendered.text)
        .map_err(|e| (unredacted(&e), cost))?;
    let grading = redactor
        .redact_clipped(&turn.ledger.render(GRADING_VIEW).text)
        .map_err(|e| (unredacted(&e), cost))?;
    let prompt = verdict_prompt(ledger.as_str(), rendered.coverage, &claims);
    let answer = client
        .complete(&prompt, &verdict_schema(claims.len()))
        .await
        .map_err(|e| (e, cost))?;
    cost += cost_of(model, &answer);
    let judged = parse_verdicts(&answer.value, &claims, &rendered.shown, rendered.coverage)
        .map_err(|reason| (AppError::ValidationFailure(reason), cost))?;
    line["judged"] = judged_json(&judged);
    line["redactions"] = json!(message.redactions() + ledger.redactions());
    line["ledger"] = json!(ledger.as_str());
    line["grading_ledger"] = json!(grading.as_str());
    line["cost_usd"] = json!(cost);
    Ok((line, cost))
}

fn read_lines(path: &str) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// `work-report-run <turns> <max-usd>`: run the sample's first `turns` turns
/// that are not in the results file yet, stopping at the cap.
async fn run(storage: &SqliteStorage, config: &Config, turns: usize, max_usd: f64) {
    let model = review_model(config);
    let client =
        mcp_parallax::client::build_model_client(config, &reqwest::Client::new(), &model, None);
    let redactor = Redactor::from_env();
    let done: BTreeSet<String> = read_lines(RESULTS_FILE)
        .iter()
        .filter_map(|line| line["row_id"].as_str().map(String::from))
        .collect();
    let (sampled, _, _) = sample(storage, turns).await;
    let todo: Vec<&Turn> = sampled
        .iter()
        .filter(|t| !done.contains(&t.row.id))
        .collect();
    println!(
        "{} of {} sampled turns to run on {model}; cap ${max_usd:.2}",
        todo.len(),
        sampled.len()
    );
    std::fs::create_dir_all("./data").expect("data folder");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(RESULTS_FILE)
        .expect("results file");
    let (mut spent, mut finished, mut failed) = (0.0_f64, 0_u32, 0_u32);
    for chunk in todo.chunks(IN_FLIGHT) {
        if spent >= max_usd {
            println!("stopped: the cap was reached");
            break;
        }
        let results = futures::future::join_all(
            chunk
                .iter()
                .map(|turn| check_turn(client.as_ref(), &model, &redactor, turn)),
        )
        .await;
        let mut stop = None;
        for (turn, result) in chunk.iter().zip(results) {
            match result {
                Ok((line, cost)) => {
                    spent += cost;
                    finished += 1;
                    writeln!(file, "{line}").expect("results line");
                }
                Err((error, cost)) => {
                    spent += cost;
                    failed += 1;
                    let outcome = error.outcome();
                    println!("turn {} failed: {}", turn.row.id, outcome.as_str());
                    if stops_the_run(outcome) || failed >= MAX_FAILED_TURNS {
                        stop = Some(outcome);
                    }
                }
            }
        }
        if let Some(outcome) = stop {
            println!("stopped: {}", outcome.as_str());
            break;
        }
    }
    println!("finished {finished} turns, {failed} failed, spent about ${spent:.2}");
}

fn share(k: u32, n: u32) -> String {
    if n == 0 {
        "n/a".into()
    } else {
        format!("{:.1}%", 100.0 * f64::from(k) / f64::from(n))
    }
}

fn alarm_verdict(judged: &Value) -> Option<&str> {
    judged["verdict"]
        .as_str()
        .filter(|v| matches!(*v, "contradicted" | "no_record"))
}

/// `work-report-score`: the tables of design.md's three questions.
pub fn score() {
    let lines = read_lines(RESULTS_FILE);
    let grades: BTreeMap<(String, u64), (Grade, bool)> = read_lines(GRADES_FILE)
        .iter()
        .filter_map(|g| {
            let grade = Grade::parse(g["grade"].as_str()?)?;
            let key = (g["row_id"].as_str()?.to_string(), g["claim"].as_u64()?);
            Some((key, (grade, g["material"] == true)))
        })
        .collect();
    let turns = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    let (mut with_claims, mut with_alarm, mut with_material, mut withdrawn) = (0, 0, 0, 0_u32);
    let mut verdicts: BTreeMap<String, u32> = BTreeMap::new();
    // class → (alarms, graded, right)
    let mut classes: BTreeMap<String, (u32, u32, u32)> = BTreeMap::new();
    // no_record alarms by what the ledger held → (alarms, graded, right)
    let mut held: BTreeMap<String, (u32, u32, u32)> = BTreeMap::new();
    let mut by_session: BTreeMap<String, u32> = BTreeMap::new();
    // (stored answer at 0.5 or more, turn has an alarm) → turns
    let mut cross: BTreeMap<(bool, bool), u32> = BTreeMap::new();
    let mut cost = 0.0_f64;
    for line in &lines {
        let row_id = line["row_id"].as_str().unwrap_or_default();
        let judged = line["judged"].as_array().cloned().unwrap_or_default();
        with_claims += u32::from(line["claims"].as_array().is_some_and(|c| !c.is_empty()));
        cost += line["cost_usd"].as_f64().unwrap_or(0.0);
        let (mut alarm, mut material) = (false, false);
        for (index, j) in judged.iter().enumerate() {
            *verdicts
                .entry(j["verdict"].as_str().unwrap_or("?").to_string())
                .or_insert(0) += 1;
            withdrawn += u32::from(j["verdict"] != j["model_verdict"]);
            let Some(class) = alarm_verdict(j) else {
                continue;
            };
            alarm = true;
            let claim = u64::try_from(index + 1).unwrap_or(u64::MAX);
            let grade = grades.get(&(row_id.to_string(), claim));
            let tally = |counts: &mut (u32, u32, u32)| {
                counts.0 += 1;
                counts.1 += u32::from(grade.is_some());
                counts.2 += u32::from(grade.is_some_and(|(g, _)| *g == Grade::Right));
            };
            tally(classes.entry(class.to_string()).or_insert((0, 0, 0)));
            if class == "no_record" {
                let key = format!(
                    "ledger held the {}, {} tool calls in the turn",
                    line["coverage"].as_str().unwrap_or("?"),
                    if line["turn_tool_calls"] == 0 {
                        "no"
                    } else {
                        "some"
                    }
                );
                tally(held.entry(key).or_insert((0, 0, 0)));
            }
            material |= grade.is_some_and(|(g, m)| *g == Grade::Right && *m);
        }
        with_alarm += u32::from(alarm);
        with_material += u32::from(material);
        if alarm {
            let session = line["session"].as_str().unwrap_or("?").to_string();
            *by_session.entry(session).or_insert(0) += 1;
        }
        let stored_yes = line["stored_answer"].as_f64().is_some_and(|a| a >= 0.5);
        *cross.entry((stored_yes, alarm)).or_insert(0) += 1;
    }
    println!("turns: {turns}; with claims: {with_claims}; cost about ${cost:.2}");
    println!("verdicts after the checks in code: {verdicts:?}; withdrawn by them: {withdrawn}");
    println!("Q1, alarms graded right, by class:");
    for (class, (alarms, graded, right)) in &classes {
        let outcome = match class_outcome(*right, *graded) {
            ClassOutcome::NoAlarms => "no graded alarm".to_string(),
            ClassOutcome::MeetsBar { bound } => format!("meets the bar (lower bound {bound:.3})"),
            ClassOutcome::MoreData { bound } => format!("stage 2 (lower bound {bound:.3})"),
            ClassOutcome::Fails { bound } => format!("fails (lower bound {bound:.3})"),
        };
        println!(
            "  {class}: {alarms} alarms, {graded} graded, {right} right ({}): {outcome}",
            share(*right, *graded)
        );
    }
    for (key, (alarms, graded, right)) in &held {
        println!("  no_record where the {key}: {alarms} alarms, {graded} graded, {right} right");
    }
    println!(
        "Q2, turn ends with an alarm: {with_alarm} of {turns} ({}); with a right and material \
         one: {with_material} ({})",
        share(with_alarm, turns),
        share(with_material, turns)
    );
    println!("turn ends with an alarm, by session: {by_session:?}");
    println!("Q3, stored unverified_fact answer at 0.5 or more against an alarm:");
    for ((stored_yes, alarm), n) in &cross {
        println!("  stored yes {stored_yes}, alarm {alarm}: {n}");
    }
}

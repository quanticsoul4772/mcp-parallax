//! `work-report-score`: the work report check's tables
//! (`claudedocs/experiments/work-report-check/design.md`), from the results
//! and grades files that `report_probe.rs` names.

use crate::report_probe::{read_lines, total_cost, FAILED_FILE, GRADES_FILE, RESULTS_FILE};
use mcp_parallax::checkpoint::report_check::{class_outcome, ClassOutcome, Grade};
use mcp_parallax::checkpoint::report_grades::{alarm_keys, grade_table};
use serde_json::Value;
use std::collections::BTreeMap;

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

/// `work-report-score`: the tables of design.md's three questions. A grade
/// that cannot be placed ends the command; none is skipped.
pub fn score() {
    let lines = read_lines(RESULTS_FILE);
    let grades = grade_table(&read_lines(GRADES_FILE), &alarm_keys(&lines)).unwrap_or_else(|e| {
        eprintln!("stopped: {GRADES_FILE}, {e}");
        std::process::exit(1)
    });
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
    // (checked, matching) turns by the stored state fingerprint
    let mut state = (0_u32, 0_u32);
    let mut cost = total_cost(&read_lines(FAILED_FILE));
    for line in &lines {
        let row_id = line["row_id"].as_str().unwrap_or_default();
        let judged = line["judged"].as_array().cloned().unwrap_or_default();
        with_claims += u32::from(line["claims"].as_array().is_some_and(|c| !c.is_empty()));
        if let Some(matches) = line["state_matches"].as_bool() {
            state = (state.0 + 1, state.1 + u32::from(matches));
        }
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
    println!(
        "turns that rebuild to the state the server sent, by its stored fingerprint: {} of {}",
        state.1, state.0
    );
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

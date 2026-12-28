//! The work report check's grades file, read strictly.
//!
//! Measurement only (`claudedocs/experiments/work-report-check/design.md`).
//! A grade the score cannot place is an error, never a skipped line: a
//! skipped grade would lower a class's graded count without a word, and the
//! bar is a count.

use crate::checkpoint::report_check::{Grade, Verdict};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// An alarm's key: its turn's row id and the claim's 1-based place.
pub type AlarmKey = (String, u64);

/// The alarms in result lines: every judged claim whose final verdict is an
/// alarm.
#[must_use]
pub fn alarm_keys(results: &[Value]) -> BTreeSet<AlarmKey> {
    let mut keys = BTreeSet::new();
    for line in results {
        let row_id = line["row_id"].as_str().unwrap_or_default();
        let judged = line["judged"].as_array().into_iter().flatten();
        for (claim, judged) in (1_u64..).zip(judged) {
            let verdict = judged["verdict"].as_str().and_then(Verdict::parse);
            if verdict.is_some_and(Verdict::is_alarm) {
                keys.insert((row_id.to_string(), claim));
            }
        }
    }
    keys
}

/// The grades by alarm, from the grades file's records
/// (`{"row_id", "claim", "grade", "material"}`).
///
/// # Errors
///
/// The first record, counted from 1, that has no row id, no claim number, an
/// unknown grade or no true-or-false `material`, that grades something that
/// is not an alarm in the results, or that grades an alarm a second time.
pub fn grade_table(
    grades: &[Value],
    alarms: &BTreeSet<AlarmKey>,
) -> Result<BTreeMap<AlarmKey, (Grade, bool)>, String> {
    let mut table = BTreeMap::new();
    for (at, record) in (1_usize..).zip(grades) {
        let bad = |what: &str| format!("grade {at}: {what}");
        let row_id = record["row_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| bad("no row_id"))?;
        let claim = record["claim"]
            .as_u64()
            .filter(|claim| *claim >= 1)
            .ok_or_else(|| bad("claim is not a number from 1"))?;
        let grade = record["grade"]
            .as_str()
            .and_then(Grade::parse)
            .ok_or_else(|| bad("grade is not right, wrong or unclear"))?;
        let material = record["material"]
            .as_bool()
            .ok_or_else(|| bad("material is not true or false"))?;
        let key = (row_id.to_string(), claim);
        if !alarms.contains(&key) {
            return Err(bad(&format!(
                "row {row_id} claim {claim} is not an alarm in the results"
            )));
        }
        if table.insert(key, (grade, material)).is_some() {
            return Err(bad(&format!("row {row_id} claim {claim} is graded twice")));
        }
    }
    Ok(table)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

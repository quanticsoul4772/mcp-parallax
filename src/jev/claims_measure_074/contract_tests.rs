//! 074 T019: the 074 contracts bound to the code, both ways.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{confirm_version, ConfirmSet, VersionItem};
use crate::jev::claims_measure::{ClaimItem, TuneResult};
use crate::jev::policy::settle::{SourceAnswer, CLAIMS_074_LABEL_PASS_VERSION};
use crate::jev::questions::{
    research_claim_questions, research_claim_v2_questions, RELATION_OPTIONS,
};
use crate::storage::jev_confirm_look::{self, ConfirmKey, JevConfirmLook, LookKey};
use crate::traits::classifier::JevSite;
use chrono::{TimeZone, Utc};
use std::collections::BTreeSet;

const ROW_CONTRACT: &str =
    include_str!("../../../specs/074-jev-claim-labels/contracts/jev-record-research-claims-074.md");
const LOOK_CONTRACT: &str =
    include_str!("../../../specs/074-jev-claim-labels/contracts/jev-confirm-look-074.md");
const LOOK_SCHEMA: &str =
    include_str!("../../../specs/074-jev-claim-labels/contracts/jev-confirm-look.schema.json");

/// The contract bullet starting with `start`.
fn bullet<'a>(contract: &'a str, start: &str) -> &'a str {
    contract.lines().find(|l| l.starts_with(start)).unwrap()
}

/// Each backtick-delimited name in `text`, with the text that follows it up
/// to the next backtick.
fn names(text: &str) -> Vec<(String, String)> {
    let parts: Vec<&str> = text.split('`').collect();
    parts
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 2 == 1)
        .map(|(i, name)| {
            (
                (*name).to_string(),
                parts.get(i + 1).copied().unwrap_or("").to_string(),
            )
        })
        .collect()
}

/// A question id with its number replaced by `<n>`.
fn pattern(id: &str) -> String {
    let stem = id.trim_end_matches(|c: char| c.is_ascii_digit());
    format!("{stem}<n>")
}

// 074 T019: the label fields the code adds are exactly the label fields the
// row contract names, and the label-pass version it states is the code's.
#[test]
fn the_row_contracts_label_fields_are_exactly_the_ones_written() {
    let mut label =
        crate::jev::shadow::claim_label(&serde_json::json!("confirmed"), true, 1.0, 2, 1);
    let before: BTreeSet<String> = label.as_object().unwrap().keys().cloned().collect();
    crate::jev::shadow::add_label_votes(&mut label, Some((1, 1)));
    let written: BTreeSet<String> = label
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| !before.contains(*k))
        .cloned()
        .collect();
    let line = bullet(ROW_CONTRACT, "- `label_json` gains");
    let named: BTreeSet<String> = names(line)
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| n.starts_with("label_") && n != "label_json")
        .collect();
    assert_eq!(written, named);
    let stated = names(line)
        .into_iter()
        .find(|(n, _)| n == "label_pass_version")
        .map(|(_, after)| after)
        .unwrap();
    assert!(
        stated.starts_with(&format!(" ({CLAIMS_074_LABEL_PASS_VERSION})")),
        "{stated:?}"
    );
}

// 074 T019: the question ids, versions and option order the row contract
// names are exactly what the question builders produce.
#[test]
fn the_row_contracts_questions_are_exactly_the_ones_asked() {
    let line = bullet(ROW_CONTRACT, "- `questions_json` gains");
    let named = names(line);
    let mut asked: Vec<(String, u32)> = research_claim_questions(2)
        .into_iter()
        .chain(research_claim_v2_questions(2))
        .map(|q| (pattern(&q.id), q.version))
        .collect();
    asked.sort();
    asked.dedup();
    let version_of = |id: &str| -> u32 {
        let after = named
            .iter()
            .skip_while(|(n, _)| n != id)
            .find(|(n, _)| n.starts_with("version: "))
            .map(|(n, _)| n.trim_start_matches("version: ").parse().unwrap())
            .unwrap();
        after
    };
    let mut contract: Vec<(String, u32)> = named
        .iter()
        .map(|(n, _)| n.clone())
        .filter(|n| n.ends_with("_<n>"))
        .map(|id| {
            let version = version_of(&id);
            (id, version)
        })
        .collect();
    contract.sort();
    contract.dedup();
    assert_eq!(asked, contract);
    let order: Vec<String> = named
        .iter()
        .map(|(n, _)| n.clone())
        .filter(|n| RELATION_OPTIONS.contains(&n.as_str()))
        .collect();
    assert_eq!(order, RELATION_OPTIONS);
    let v2 = research_claim_v2_questions(1);
    let options: Vec<&str> = v2[0].options.iter().map(|(o, _)| o.as_str()).collect();
    assert_eq!(options, RELATION_OPTIONS);
}

// 074 T019: the closing look's fields in the look contract are exactly the
// look's result fields (the schema minus its key, ids and tune-run count),
// and each stated value is what confirm_version writes.
#[tokio::test]
async fn the_look_contracts_closing_look_is_exactly_what_is_written() {
    let line = bullet(LOOK_CONTRACT, "- A closing look records");
    let named = names(line);
    let contract: BTreeSet<String> = named.iter().map(|(n, _)| n.clone()).collect();
    let schema: serde_json::Value = serde_json::from_str(LOOK_SCHEMA).unwrap();
    let key_and_ids = [
        "id",
        "created_at",
        "site",
        "jev_model",
        "big_model",
        "question_version",
        "verify_prompt_version",
        "label_pass_version",
        "tune_runs",
    ];
    let results: BTreeSet<String> = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| !key_and_ids.contains(&k.as_str()))
        .cloned()
        .collect();
    assert_eq!(contract, results);

    let (look, (best_threshold, best_bound, positives, misses)) = closing_look().await;
    let written = |name: &str| -> f64 {
        match name {
            "passed" => f64::from(u8::from(look.passed)),
            "beats_baselines" => f64::from(u8::from(look.beats_baselines)),
            "confirm_runs" => f64::from(look.confirm_runs),
            "settled" => f64::from(look.settled),
            "recall_boot_lower" => look.recall_boot_lower,
            "wrong_settle_upper" => look.wrong_settle_upper,
            "skip_share_lower" => look.skip_share_lower,
            "threshold" => look.threshold,
            "confirm_positives" => f64::from(look.confirm_positives),
            "misses" => f64::from(look.misses),
            "recall_cp_lower" => look.recall_cp_lower,
            _ => f64::NAN,
        }
    };
    for (name, after) in &named {
        let stated: String = after
            .trim_start()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(value) = stated.parse::<f64>() {
            assert!(
                (written(name) - value).abs() < f64::EPSILON,
                "{name}: {stated}"
            );
        }
    }
    assert!((written("threshold") - best_threshold).abs() < f64::EPSILON);
    assert!((written("recall_cp_lower") - best_bound).abs() < f64::EPSILON);
    assert!((written("confirm_positives") - f64::from(positives)).abs() < f64::EPSILON);
    assert!((written("misses") - f64::from(misses)).abs() < f64::EPSILON);
}

/// A closing look written by `confirm_version` for an unpinned version, and
/// the tune result's best threshold, bound, positives and misses.
async fn closing_look() -> (JevConfirmLook, (f64, f64, u32, u32)) {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    jev_confirm_look::migrate(&pool).await.unwrap();
    let tune: Vec<VersionItem> = (0..60)
        .map(|i| VersionItem {
            item: ClaimItem {
                run: format!("t-{}", i / 10),
                created_at: Utc.with_ymd_and_hms(2026, 12, 5, 12, 0, 0).unwrap(),
                positive: true,
                answers: vec![SourceAnswer::Answered {
                    supports: 1.0,
                    contradicts: 0.0,
                    same_subject: 1.0,
                    injection: Some(0.0),
                }],
            },
            depth: None,
            question_version: 1,
        })
        .collect();
    let key = LookKey {
        confirm: ConfirmKey {
            site: JevSite::ResearchClaims,
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-sonnet-5-5".into(),
            question_version: 1,
            verify_prompt_version: 1,
        },
        label_pass_version: 1,
    };
    let empty = ConfirmSet {
        items: &[],
        runs: 0,
    };
    let now = Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap();
    let report = confirm_version(&pool, &tune, &empty, 0.35, key.clone(), "look-1", now)
        .await
        .unwrap();
    let unpinned = match report.tune {
        TuneResult::Unpinned {
            best_threshold,
            best_bound,
            positives,
            misses,
            ..
        } => Some((best_threshold, best_bound, positives, misses)),
        TuneResult::Pinned { .. } => None,
    };
    (
        jev_confirm_look::find(&pool, &key).await.unwrap().unwrap(),
        unpinned.unwrap(),
    )
}

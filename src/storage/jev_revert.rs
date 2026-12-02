//! The `jev_reverts` table (071): one row per drift-check revert of a Jev
//! site for one key, and the drift window read from `jev_records`.
//!
//! Bound to `specs/071-jev-turn-review-on/contracts/jev-revert.schema.json`
//! by a two-way test.

use crate::error::AppError;
use crate::storage::jev::StoredSkipDecision;
use crate::traits::classifier::{JevMode, JevSite};
use chrono::{DateTime, Utc};
use sqlx::{Row, SqlitePool};

/// Creates the table and its index; idempotent, run at startup.
pub const JEV_REVERT_MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS jev_reverts (
    id               TEXT PRIMARY KEY,
    created_at       TEXT NOT NULL,
    site             TEXT NOT NULL,
    jev_model        TEXT NOT NULL,
    big_model        TEXT NOT NULL,
    question_version INTEGER NOT NULL,
    caught           INTEGER NOT NULL,
    audited_misses   INTEGER NOT NULL,
    estimate         REAL NOT NULL,
    bound            REAL NOT NULL,
    target           REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS jev_reverts_key
    ON jev_reverts (site, jev_model, big_model, question_version);
";

/// The key a threshold entry, an order check and a revert are pinned to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevKey {
    /// The Jev site.
    pub site: JevSite,
    /// The Jev model.
    pub jev_model: String,
    /// The checkpoint-review model.
    pub big_model: String,
    /// The question version asked.
    pub question_version: u32,
}

/// One stored revert; see the schema for each field's meaning.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // one field per column, documented in the schema file
pub struct JevRevert {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub key: JevKey,
    pub caught: u32,
    pub audited_misses: u32,
    pub estimate: f64,
    pub bound: f64,
    pub target: f64,
}

fn storage_err(what: &str) -> impl Fn(sqlx::Error) -> AppError + '_ {
    move |e| AppError::Storage(format!("jev_reverts {what}: {e}"))
}

fn bad(column: &str, value: &str) -> AppError {
    AppError::Storage(format!("jev_reverts {column} unreadable: {value}"))
}

/// Write one revert.
///
/// # Errors
///
/// [`AppError::Storage`] when the write fails.
pub async fn insert(pool: &SqlitePool, revert: &JevRevert) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO jev_reverts (id, created_at, site, jev_model, big_model, question_version,
            caught, audited_misses, estimate, bound, target)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&revert.id)
    .bind(revert.created_at.to_rfc3339())
    .bind(revert.key.site.as_str())
    .bind(&revert.key.jev_model)
    .bind(&revert.key.big_model)
    .bind(i64::from(revert.key.question_version))
    .bind(i64::from(revert.caught))
    .bind(i64::from(revert.audited_misses))
    .bind(revert.estimate)
    .bind(revert.bound)
    .bind(revert.target)
    .execute(pool)
    .await
    .map_err(storage_err("insert"))?;
    Ok(())
}

fn to_u32(value: i64, column: &str) -> Result<u32, AppError> {
    u32::try_from(value).map_err(|_| bad(column, &value.to_string()))
}

/// The newest revert for exactly `key`, if any.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn find(pool: &SqlitePool, key: &JevKey) -> Result<Option<JevRevert>, AppError> {
    let row = sqlx::query(
        "SELECT * FROM jev_reverts
         WHERE site = ? AND jev_model = ? AND big_model = ? AND question_version = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(key.site.as_str())
    .bind(&key.jev_model)
    .bind(&key.big_model)
    .bind(i64::from(key.question_version))
    .fetch_optional(pool)
    .await
    .map_err(storage_err("read"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let created: String = row.get("created_at");
    let site: String = row.get("site");
    Ok(Some(JevRevert {
        id: row.get("id"),
        created_at: DateTime::parse_from_rfc3339(&created)
            .map_err(|_| bad("created_at", &created))?
            .with_timezone(&Utc),
        key: JevKey {
            site: JevSite::ALL
                .into_iter()
                .find(|s| s.as_str() == site)
                .ok_or_else(|| bad("site", &site))?,
            jev_model: row.get("jev_model"),
            big_model: row.get("big_model"),
            question_version: to_u32(row.get("question_version"), "question_version")?,
        },
        caught: to_u32(row.get("caught"), "caught")?,
        audited_misses: to_u32(row.get("audited_misses"), "audited_misses")?,
        estimate: row.get("estimate"),
        bound: row.get("bound"),
        target: row.get("target"),
    }))
}

/// The skip decisions of the last `limit` eligible positive `on` rows for `key`, newest first.
///
/// 071 data model, drift window: `answers` or `audit` rows whose review
/// flagged or captured, with the key's Jev model answering, its review model
/// labeling and its question version asked.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn drift_window(
    pool: &SqlitePool,
    key: &JevKey,
    limit: u32,
) -> Result<Vec<StoredSkipDecision>, AppError> {
    let prefix = format!("{}/", key.big_model);
    let rows = sqlx::query(
        "SELECT skip_decision FROM jev_records
         WHERE site = ? AND mode = ? AND skip_decision IN (?, ?)
           AND model_answered = ?
           AND substr(label_source, 1, ?) = ?
           AND EXISTS (SELECT 1 FROM json_each(questions_json) q
                       WHERE json_extract(q.value, '$.version') = ?)
           AND (json_extract(label_json, '$.contradiction_flagged') = 1
                OR json_extract(label_json, '$.violation_flagged') = 1
                OR json_extract(label_json, '$.captured') = 1)
         ORDER BY created_at DESC, id DESC LIMIT ?",
    )
    .bind(key.site.as_str())
    .bind(JevMode::On.as_str())
    .bind(StoredSkipDecision::Answers.as_str())
    .bind(StoredSkipDecision::Audit.as_str())
    .bind(&key.jev_model)
    .bind(i64::try_from(prefix.chars().count()).map_err(|_| bad("big_model", &key.big_model))?)
    .bind(&prefix)
    .bind(i64::from(key.question_version))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
    .map_err(storage_err("drift window"))?;
    rows.iter()
        .map(|row| {
            let s: String = row.get("skip_decision");
            StoredSkipDecision::parse(&s).ok_or_else(|| bad("skip_decision", &s))
        })
        .collect()
}

/// The skip decisions of the last `limit` positive `on` research-claim rows
/// for `key`, newest first.
///
/// 073 data model section 7: `answers` or `audit` rows the ensemble refuted
/// or contested, with the key's Jev model answering, its ensemble model
/// labeling, its question version asked and its verify prompt version on the
/// label. [`drift_window`] is unchanged.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn claims_drift_window(
    pool: &SqlitePool,
    key: &crate::storage::jev_confirm_look::ConfirmKey,
    limit: u32,
) -> Result<Vec<StoredSkipDecision>, AppError> {
    let prefix = format!("{}/", key.big_model);
    let rows = sqlx::query(
        "SELECT skip_decision FROM jev_records
         WHERE site = ? AND mode = ? AND skip_decision IN (?, ?)
           AND model_answered = ?
           AND substr(label_source, 1, ?) = ?
           AND EXISTS (SELECT 1 FROM json_each(questions_json) q
                       WHERE json_extract(q.value, '$.version') = ?)
           AND json_extract(label_json, '$.verify_prompt_version') = ?
           AND json_extract(label_json, '$.support') IN ('refuted', 'contested')
         ORDER BY created_at DESC, id DESC LIMIT ?",
    )
    .bind(key.site.as_str())
    .bind(JevMode::On.as_str())
    .bind(StoredSkipDecision::Answers.as_str())
    .bind(StoredSkipDecision::Audit.as_str())
    .bind(&key.jev_model)
    .bind(i64::try_from(prefix.chars().count()).map_err(|_| bad("big_model", &key.big_model))?)
    .bind(&prefix)
    .bind(i64::from(key.question_version))
    .bind(i64::from(key.verify_prompt_version))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
    .map_err(storage_err("claims drift window"))?;
    rows.iter()
        .map(|row| {
            let s: String = row.get("skip_decision");
            StoredSkipDecision::parse(&s).ok_or_else(|| bad("skip_decision", &s))
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{JevKey, JevRevert, JEV_REVERT_MIGRATION};
    use crate::error::Outcome;
    use crate::storage::jev::{JevOutcome, JevRecord, StoredSkipDecision};
    use crate::storage::SqliteStorage;
    use crate::traits::classifier::{JevMode, JevSite};
    use crate::traits::storage::Storage;
    use chrono::{DateTime, TimeZone, Utc};
    use sqlx::sqlite::SqlitePoolOptions;
    use sqlx::Row;
    use std::collections::BTreeSet;

    fn schema() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../specs/071-jev-turn-review-on/contracts/jev-revert.schema.json"
        ))
        .unwrap()
    }

    /// `(name, notnull)` for every column of a fresh `jev_reverts` table.
    async fn columns() -> Vec<(String, bool)> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(JEV_REVERT_MIGRATION)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("PRAGMA table_info(jev_reverts)")
            .fetch_all(&pool)
            .await
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row.get::<String, _>("name"),
                    row.get::<i64, _>("notnull") == 1 || row.get::<i64, _>("pk") == 1,
                )
            })
            .collect()
    }

    // 071 T001: every column is a schema property and every property a column.
    #[tokio::test]
    async fn every_column_is_a_schema_property_and_every_property_a_column() {
        let properties: BTreeSet<String> = schema()["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let columns: BTreeSet<String> = columns().await.into_iter().map(|(n, _)| n).collect();
        assert_eq!(columns, properties);
    }

    // 071 T001: the required properties are exactly the not-null columns.
    #[tokio::test]
    async fn the_required_properties_are_exactly_the_not_null_columns() {
        let required: BTreeSet<String> = schema()["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let not_null: BTreeSet<String> = columns()
            .await
            .into_iter()
            .filter(|(_, not_null)| *not_null)
            .map(|(n, _)| n)
            .collect();
        assert_eq!(not_null, required);
    }

    fn key() -> JevKey {
        JevKey {
            site: JevSite::TurnReview,
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-sonnet-5-5".into(),
            question_version: 2,
        }
    }

    fn at(minutes: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 28, 12, 0, 0).unwrap() + chrono::Duration::minutes(minutes)
    }

    // 071 T001 (clarify 5, research R4): a stored revert is found only for
    // its exact key.
    #[tokio::test]
    async fn a_revert_is_found_only_for_its_exact_key() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let revert = JevRevert {
            id: "revert-1".into(),
            created_at: at(0),
            key: key(),
            caught: 59,
            audited_misses: 1,
            estimate: 59.0 / 69.0,
            bound: 0.77,
            target: 0.9,
        };
        assert_eq!(storage.jev_revert_for(&key()).await.unwrap(), None);
        storage.record_jev_revert(&revert).await.unwrap();
        assert_eq!(
            storage.jev_revert_for(&key()).await.unwrap(),
            Some(revert.clone())
        );
        for other in [
            JevKey {
                jev_model: "jev-1.15.0".into(),
                ..key()
            },
            JevKey {
                big_model: "claude-opus-4-8".into(),
                ..key()
            },
            JevKey {
                question_version: 1,
                ..key()
            },
        ] {
            assert_eq!(storage.jev_revert_for(&other).await.unwrap(), None);
        }
    }

    /// A turn-review row for the drift window; `positive` sets one of the
    /// review's outcome fields.
    fn turn(
        id: &str,
        minutes: i64,
        decision: Option<StoredSkipDecision>,
        positive: bool,
    ) -> JevRecord {
        let label = decision
            .filter(|d| *d != StoredSkipDecision::Skip)
            .map(|_| {
                serde_json::json!({
                    "contradicts": false, "violates": false, "capture_kind": "none",
                    "contradiction_flagged": positive && minutes % 3 == 0,
                    "violation_flagged": positive && minutes % 3 == 1,
                    "captured": positive && minutes % 3 == 2
                })
            });
        JevRecord {
            id: id.into(),
            created_at: at(minutes),
            server_session_id: "server-1".into(),
            harness_session_id: Some("session-1".into()),
            site: JevSite::TurnReview,
            mode: JevMode::On,
            questions_json: serde_json::json!([
                { "id": "contradiction", "version": 2, "option_order": ["true", "false"],
                  "answer": 0.5, "probabilities": null, "band": null },
                { "id": "capture_worthy", "version": 2, "option_order": ["true", "false"],
                  "answer": 0.5, "probabilities": null, "band": null }
            ]),
            model_requested: "jev-1.14.0".into(),
            model_answered: Some("jev-1.14.0".into()),
            outcome: JevOutcome::Call(Outcome::Success),
            error_class: None,
            request_id: None,
            latency_ms: Some(60),
            input_tokens: Some(400),
            cost_usd: None,
            eval_id: Some(id.into()),
            invocation_id: None,
            claim_key: None,
            source_ids: None,
            label_json: label,
            label_source: Some("claude-sonnet-5-5/checkpoint_review".into()),
            label_cost_usd: None,
            cooldown_suppressed: None,
            skip_decision: decision,
            state_json: None,
            state_hash: Some("hash".into()),
            transcript_ref: None,
            redaction_count: 0,
            truncated: false,
            applied: decision == Some(StoredSkipDecision::Skip),
        }
    }

    /// The decision of eligible row `m`: every fourth is audited.
    fn eligible(m: i64) -> StoredSkipDecision {
        if m % 4 == 0 {
            StoredSkipDecision::Audit
        } else {
            StoredSkipDecision::Answers
        }
    }

    // 071 T001 (research R1, R2; data-model drift window): the last 60
    // eligible positive `on` rows for the key, newest first; blocked,
    // skipped, shadow, negative and other-key rows are left out.
    #[tokio::test]
    async fn the_drift_window_is_the_last_60_eligible_positive_on_rows_for_the_key_newest_first() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let mut rows: Vec<JevRecord> = (0..65)
            .map(|m| turn(&format!("eligible-{m:03}"), m, Some(eligible(m)), true))
            .collect();
        let mut shadow = turn("shadow", 102, Some(StoredSkipDecision::Answers), true);
        shadow.mode = JevMode::Shadow;
        let mut other_review = turn("other-review", 104, Some(StoredSkipDecision::Answers), true);
        other_review.label_source = Some("claude-opus-4-8/checkpoint_review".into());
        let mut other_jev = turn("other-jev", 105, Some(StoredSkipDecision::Audit), true);
        other_jev.model_answered = Some("jev-1.15.0".into());
        let mut version_1 = turn("version-1", 106, Some(StoredSkipDecision::Answers), true);
        version_1.questions_json = serde_json::json!([
            { "id": "contradiction", "version": 1, "option_order": ["true", "false"],
              "answer": 0.5, "probabilities": null, "band": null }
        ]);
        rows.extend([
            turn("blocked", 100, Some(StoredSkipDecision::Blocked), true),
            turn("skipped", 101, Some(StoredSkipDecision::Skip), false),
            shadow,
            turn("negative", 103, Some(StoredSkipDecision::Answers), false),
            other_review,
            other_jev,
            version_1,
        ]);
        storage.record_jev(&rows).await.unwrap();
        let window = storage.turn_drift_window(&key(), 60).await.unwrap();
        let expected: Vec<StoredSkipDecision> = (5..65).rev().map(eligible).collect();
        assert_eq!(window, expected);
    }

    /// A research-claim `on` row for the claims drift window.
    fn claim(
        id: &str,
        minutes: i64,
        decision: StoredSkipDecision,
        support: &str,
        verify_prompt_version: Option<u32>,
    ) -> JevRecord {
        let mut label = serde_json::json!({
            "support": support, "votes_supported": 0, "votes_refuted": 3,
            "votes_completed": 3, "sources": 1
        });
        if let Some(v) = verify_prompt_version {
            label["verify_prompt_version"] = serde_json::json!(v);
        }
        JevRecord {
            site: JevSite::ResearchClaims,
            harness_session_id: None,
            questions_json: serde_json::json!([
                { "id": "relation_1", "version": 1,
                  "option_order": ["says_nothing", "contradicts", "supports"],
                  "answer": "supports", "probabilities": null, "band": null },
                { "id": "same_subject_1", "version": 1, "option_order": [],
                  "answer": 0.97, "probabilities": null, "band": null }
            ]),
            eval_id: None,
            invocation_id: Some("run-1".into()),
            claim_key: Some(id.into()),
            source_ids: Some(vec!["s1".into()]),
            label_json: Some(label),
            label_source: Some("claude-opus-4-8/research-verify".into()),
            state_hash: None,
            skip_decision: Some(decision),
            applied: false,
            ..turn(id, minutes, Some(decision), false)
        }
    }

    // 073 T007 (data-model section 7): the last 60 `answers` or `audit` `on`
    // research-claim rows the ensemble refuted or contested, for the exact
    // four-part key, newest first; 071's turn window is unaffected.
    #[tokio::test]
    async fn the_claims_drift_window_is_the_last_60_positive_on_rows_for_the_four_part_key() {
        use crate::storage::jev_confirm_look::ConfirmKey;
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let positive = |m: i64| if m % 2 == 0 { "refuted" } else { "contested" };
        let mut rows: Vec<JevRecord> = (0..65)
            .map(|m| {
                claim(
                    &format!("eligible-{m:03}"),
                    m,
                    eligible(m),
                    positive(m),
                    Some(1),
                )
            })
            .collect();
        let mut shadow = claim(
            "shadow",
            102,
            StoredSkipDecision::Answers,
            "refuted",
            Some(1),
        );
        shadow.mode = JevMode::Shadow;
        let mut other_ensemble = claim(
            "other-ensemble",
            104,
            StoredSkipDecision::Answers,
            "refuted",
            Some(1),
        );
        other_ensemble.label_source = Some("claude-sonnet-5-5/research-verify".into());
        let mut other_jev = claim(
            "other-jev",
            105,
            StoredSkipDecision::Audit,
            "refuted",
            Some(1),
        );
        other_jev.model_answered = Some("jev-1.15.0".into());
        let mut version_2 = claim(
            "version-2",
            106,
            StoredSkipDecision::Answers,
            "refuted",
            Some(1),
        );
        version_2.questions_json = serde_json::json!([
            { "id": "relation_1", "version": 2,
              "option_order": ["says_nothing", "contradicts", "supports"],
              "answer": "supports", "probabilities": null, "band": null }
        ]);
        rows.extend([
            claim(
                "blocked",
                100,
                StoredSkipDecision::Blocked,
                "refuted",
                Some(1),
            ),
            claim("skipped", 101, StoredSkipDecision::Skip, "refuted", Some(1)),
            shadow,
            claim(
                "negative",
                103,
                StoredSkipDecision::Answers,
                "confirmed",
                Some(1),
            ),
            other_ensemble,
            other_jev,
            version_2,
            claim(
                "prompt-2",
                107,
                StoredSkipDecision::Answers,
                "refuted",
                Some(2),
            ),
            claim("no-prompt", 108, StoredSkipDecision::Audit, "refuted", None),
        ]);
        storage.record_jev(&rows).await.unwrap();
        let claims_key = ConfirmKey {
            site: JevSite::ResearchClaims,
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-opus-4-8".into(),
            question_version: 1,
            verify_prompt_version: 1,
        };
        let window = storage.claim_drift_window(&claims_key, 60).await.unwrap();
        let expected: Vec<StoredSkipDecision> = (5..65).rev().map(eligible).collect();
        assert_eq!(window, expected);
        assert_eq!(storage.turn_drift_window(&key(), 60).await.unwrap(), vec![]);
    }
}

//! The `jev_signal_reverts` table (072): one row per failed turn-signal drift
//! check for one question, and the drift window read from `jev_records`.
//!
//! Bound to `specs/072-jev-turn-signals-on/contracts/jev-signal-revert.schema.json`
//! by a two-way test.

use crate::error::AppError;
use crate::traits::classifier::{JevMode, JevSite};
use chrono::{DateTime, Utc};
use sqlx::{Row, SqlitePool};

/// Creates the table and its index; idempotent, run at startup.
pub const JEV_SIGNAL_REVERT_MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS jev_signal_reverts (
    id               TEXT PRIMARY KEY,
    created_at       TEXT NOT NULL,
    jev_model        TEXT NOT NULL,
    question_id      TEXT NOT NULL,
    question_version INTEGER NOT NULL,
    correct          INTEGER NOT NULL,
    incorrect        INTEGER NOT NULL,
    bound            REAL NOT NULL,
    target           REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS jev_signal_reverts_key
    ON jev_signal_reverts (jev_model, question_id, question_version);
";

/// The key a turn-signal threshold, order check and revert are pinned to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalKey {
    /// The Jev model.
    pub jev_model: String,
    /// The turn-signal question id.
    pub question_id: String,
    /// The question version asked.
    pub question_version: u32,
}

/// One stored revert; see the schema for each field's meaning.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // one field per column, documented in the schema file
pub struct SignalRevert {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub key: SignalKey,
    pub correct: u32,
    pub incorrect: u32,
    pub bound: f64,
    pub target: f64,
}

fn storage_err(what: &str) -> impl Fn(sqlx::Error) -> AppError + '_ {
    move |e| AppError::Storage(format!("jev_signal_reverts {what}: {e}"))
}

fn bad(column: &str, value: &str) -> AppError {
    AppError::Storage(format!("jev_signal_reverts {column} unreadable: {value}"))
}

fn to_u32(value: i64, column: &str) -> Result<u32, AppError> {
    u32::try_from(value).map_err(|_| bad(column, &value.to_string()))
}

/// Write one revert.
///
/// # Errors
///
/// [`AppError::Storage`] when the write fails.
pub async fn insert(pool: &SqlitePool, revert: &SignalRevert) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO jev_signal_reverts (id, created_at, jev_model, question_id,
            question_version, correct, incorrect, bound, target)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&revert.id)
    .bind(revert.created_at.to_rfc3339())
    .bind(&revert.key.jev_model)
    .bind(&revert.key.question_id)
    .bind(i64::from(revert.key.question_version))
    .bind(i64::from(revert.correct))
    .bind(i64::from(revert.incorrect))
    .bind(revert.bound)
    .bind(revert.target)
    .execute(pool)
    .await
    .map_err(storage_err("insert"))?;
    Ok(())
}

/// The newest revert for exactly `key`, if any.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn find(pool: &SqlitePool, key: &SignalKey) -> Result<Option<SignalRevert>, AppError> {
    let row = sqlx::query(
        "SELECT * FROM jev_signal_reverts
         WHERE jev_model = ? AND question_id = ? AND question_version = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&key.jev_model)
    .bind(&key.question_id)
    .bind(i64::from(key.question_version))
    .fetch_optional(pool)
    .await
    .map_err(storage_err("read"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let created: String = row.get("created_at");
    Ok(Some(SignalRevert {
        id: row.get("id"),
        created_at: DateTime::parse_from_rfc3339(&created)
            .map_err(|_| bad("created_at", &created))?
            .with_timezone(&Utc),
        key: SignalKey {
            jev_model: row.get("jev_model"),
            question_id: row.get("question_id"),
            question_version: to_u32(row.get("question_version"), "question_version")?,
        },
        correct: to_u32(row.get("correct"), "correct")?,
        incorrect: to_u32(row.get("incorrect"), "incorrect")?,
        bound: row.get("bound"),
        target: row.get("target"),
    }))
}

/// The review model's labels of the last `limit` delivered `on` rows for `key`,
/// newest first: `true` for correct (plan D5).
///
/// Delivered means `applied`; the key's Jev model answered, and the row's
/// question has the key's id and version.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn drift_window(
    pool: &SqlitePool,
    key: &SignalKey,
    label_source: &str,
    limit: u32,
) -> Result<Vec<bool>, AppError> {
    let rows = sqlx::query(
        "SELECT json_extract(label_json, '$.correct') AS correct FROM jev_records
         WHERE site = ? AND mode = ? AND applied = 1
           AND model_answered = ? AND label_source = ?
           AND json_extract(label_json, '$.correct') IS NOT NULL
           AND json_extract(questions_json, '$[0].id') = ?
           AND json_extract(questions_json, '$[0].version') = ?
         ORDER BY created_at DESC, id DESC LIMIT ?",
    )
    .bind(JevSite::TurnSignals.as_str())
    .bind(JevMode::On.as_str())
    .bind(&key.jev_model)
    .bind(label_source)
    .bind(&key.question_id)
    .bind(i64::from(key.question_version))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
    .map_err(storage_err("drift window"))?;
    rows.iter()
        .map(|row| {
            let correct: i64 = row.get("correct");
            match correct {
                0 => Ok(false),
                1 => Ok(true),
                other => Err(bad("label_json correct", &other.to_string())),
            }
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{SignalKey, SignalRevert, JEV_SIGNAL_REVERT_MIGRATION};
    use crate::error::Outcome;
    use crate::storage::jev::{JevOutcome, JevRecord};
    use crate::storage::SqliteStorage;
    use crate::traits::classifier::{JevMode, JevSite};
    use crate::traits::storage::Storage;
    use chrono::{DateTime, TimeZone, Utc};
    use sqlx::sqlite::SqlitePoolOptions;
    use sqlx::Row;
    use std::collections::BTreeSet;

    fn schema() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../specs/072-jev-turn-signals-on/contracts/jev-signal-revert.schema.json"
        ))
        .unwrap()
    }

    /// `(name, notnull)` for every column of a fresh `jev_signal_reverts` table.
    async fn columns() -> Vec<(String, bool)> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(JEV_SIGNAL_REVERT_MIGRATION)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("PRAGMA table_info(jev_signal_reverts)")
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

    // 072 T001: every column is a schema property and every property a column.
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

    // 072 T001: the required properties are exactly the not-null columns.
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

    const SOURCE: &str = "claude-opus-4-8:turn_signal_label_v1";

    fn key() -> SignalKey {
        SignalKey {
            jev_model: "jev-1.14.0".into(),
            question_id: "unverified_fact".into(),
            question_version: 1,
        }
    }

    fn at(minutes: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap() + chrono::Duration::minutes(minutes)
    }

    // 072 T001 (plan D5): a stored revert is found only for its exact key.
    #[tokio::test]
    async fn a_revert_is_found_only_for_its_exact_key() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let revert = SignalRevert {
            id: "revert-1".into(),
            created_at: at(0),
            key: key(),
            correct: 45,
            incorrect: 15,
            bound: 0.65,
            target: 0.8,
        };
        assert_eq!(storage.signal_revert_for(&key()).await.unwrap(), None);
        storage.record_signal_revert(&revert).await.unwrap();
        assert_eq!(
            storage.signal_revert_for(&key()).await.unwrap(),
            Some(revert.clone())
        );
        for other in [
            SignalKey {
                jev_model: "jev-1.15.0".into(),
                ..key()
            },
            SignalKey {
                question_id: "pushback_reversal".into(),
                ..key()
            },
            SignalKey {
                question_version: 2,
                ..key()
            },
        ] {
            assert_eq!(storage.signal_revert_for(&other).await.unwrap(), None);
        }
    }

    /// A delivered, model-labeled turn-signal row for the drift window.
    fn signal(id: &str, minutes: i64, correct: bool) -> JevRecord {
        JevRecord {
            id: id.into(),
            created_at: at(minutes),
            server_session_id: "server-1".into(),
            harness_session_id: Some("session-1".into()),
            site: JevSite::TurnSignals,
            mode: JevMode::On,
            questions_json: serde_json::json!([
                { "id": "unverified_fact", "version": 1, "option_order": ["true", "false"],
                  "answer": 0.9, "probabilities": null, "band": null }
            ]),
            model_requested: "jev-1.14.0".into(),
            model_answered: Some("jev-1.14.0".into()),
            outcome: JevOutcome::Call(Outcome::Success),
            error_class: None,
            request_id: None,
            latency_ms: Some(80),
            input_tokens: Some(300),
            cost_usd: None,
            eval_id: Some(id.into()),
            invocation_id: None,
            claim_key: None,
            source_ids: None,
            label_json: Some(serde_json::json!({ "correct": correct })),
            label_source: Some(SOURCE.into()),
            label_cost_usd: None,
            cooldown_suppressed: None,
            skip_decision: None,
            state_json: None,
            state_hash: Some("hash".into()),
            transcript_ref: None,
            redaction_count: 0,
            truncated: false,
            applied: true,
        }
    }

    // 072 T001 (plan D5): the last 60 model-labeled delivered rows for the
    // key, newest first, as correct or not; unlabeled, other-source,
    // undelivered, shadow, other-question, other-version and other-model rows
    // are left out.
    #[tokio::test]
    async fn the_drift_window_is_the_last_60_owner_labeled_delivered_rows_for_the_key() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let mut rows: Vec<JevRecord> = (0..65)
            .map(|m| signal(&format!("labeled-{m:03}"), m, m % 5 != 0))
            .collect();
        let mut unlabeled = signal("unlabeled", 100, true);
        unlabeled.label_json = None;
        unlabeled.label_source = None;
        let mut other_source = signal("other-source", 101, true);
        other_source.label_source = Some("owner".into());
        let mut undelivered = signal("undelivered", 102, true);
        undelivered.applied = false;
        let mut shadow = signal("shadow", 103, true);
        shadow.mode = JevMode::Shadow;
        shadow.applied = false;
        let mut other_question = signal("other-question", 104, true);
        other_question.questions_json = serde_json::json!([
            { "id": "pushback_reversal", "version": 1, "option_order": ["true", "false"],
              "answer": 0.9, "probabilities": null, "band": null }
        ]);
        let mut other_version = signal("other-version", 105, true);
        other_version.questions_json = serde_json::json!([
            { "id": "unverified_fact", "version": 2, "option_order": ["true", "false"],
              "answer": 0.9, "probabilities": null, "band": null }
        ]);
        let mut other_model = signal("other-model", 106, true);
        other_model.model_answered = Some("jev-1.15.0".into());
        rows.extend([
            unlabeled,
            other_source,
            undelivered,
            shadow,
            other_question,
            other_version,
            other_model,
        ]);
        storage.record_jev(&rows).await.unwrap();
        let window = storage
            .signal_drift_window(&key(), SOURCE, 60)
            .await
            .unwrap();
        let expected: Vec<bool> = (5..65).rev().map(|m| m % 5 != 0).collect();
        assert_eq!(window, expected);
    }
}

//! The `jev_tune_marks` table (074 D5): one row per measurement, written when
//! the tune set is fixed; the runs it lists are tune runs, and every other 074
//! run is a confirmation run.

use crate::error::AppError;
use crate::traits::classifier::JevSite;
use chrono::{DateTime, Utc};
use sqlx::{sqlite::SqliteRow, Row, SqlitePool};

/// Creates the table and its one-mark-per-key index; idempotent.
const JEV_TUNE_MARK_MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS jev_tune_marks (
    id                 TEXT PRIMARY KEY,
    created_at         TEXT NOT NULL,
    site               TEXT NOT NULL,
    jev_model          TEXT NOT NULL,
    big_model          TEXT NOT NULL,
    verify_prompt_version INTEGER NOT NULL,
    label_pass_version INTEGER NOT NULL,
    tune_until         TEXT NOT NULL,
    tune_runs_json     TEXT NOT NULL,
    tune_positives_v1  INTEGER NOT NULL,
    tune_positives_v2  INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS jev_tune_marks_key
    ON jev_tune_marks (site, jev_model, big_model, verify_prompt_version, label_pass_version);
";

/// Creates the table and its key index; idempotent, run at startup.
///
/// # Errors
///
/// [`AppError::Storage`] when a statement fails.
pub async fn migrate(pool: &SqlitePool) -> Result<(), AppError> {
    sqlx::raw_sql(JEV_TUNE_MARK_MIGRATION)
        .execute(pool)
        .await
        .map_err(storage_err("migration"))?;
    Ok(())
}

/// The measurement a tune mark belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuneMarkKey {
    /// The Jev site.
    pub site: JevSite,
    /// The Jev model.
    pub jev_model: String,
    /// The verify ensemble's model.
    pub big_model: String,
    /// The verify prompt version the labels were made under (074 review
    /// finding 6).
    pub verify_prompt_version: u32,
    /// The label construction measured against.
    pub label_pass_version: u32,
}

/// One stored tune mark; see the schema for each field's meaning.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)] // one field per column, documented in the schema file
pub struct JevTuneMark {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub key: TuneMarkKey,
    pub tune_until: DateTime<Utc>,
    /// The tune runs' ids: exactly these runs are tune runs (074 review).
    pub tune_runs: Vec<String>,
    pub tune_positives_v1: u32,
    pub tune_positives_v2: u32,
}

/// What an insert did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkInsert {
    /// The mark was written.
    Inserted,
    /// A mark for the same key already exists; nothing was written.
    AlreadyMarked(Box<JevTuneMark>),
}

fn storage_err(what: &str) -> impl Fn(sqlx::Error) -> AppError + '_ {
    move |e| AppError::Storage(format!("jev_tune_marks {what}: {e}"))
}

fn bad(column: &str, value: &str) -> AppError {
    AppError::Storage(format!("jev_tune_marks {column} unreadable: {value}"))
}

fn to_u32(row: &SqliteRow, column: &str) -> Result<u32, AppError> {
    let value: i64 = row.get(column);
    u32::try_from(value).map_err(|_| bad(column, &value.to_string()))
}

fn to_time(row: &SqliteRow, column: &str) -> Result<DateTime<Utc>, AppError> {
    let value: String = row.get(column);
    DateTime::parse_from_rfc3339(&value)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| bad(column, &value))
}

/// Write one mark, unless a mark for its key already exists.
///
/// # Errors
///
/// [`AppError::Storage`] when the write or the read fails, or when the insert
/// was refused (for example a reused id) and no mark exists for the key.
pub async fn insert(pool: &SqlitePool, mark: &JevTuneMark) -> Result<MarkInsert, AppError> {
    let tune_runs_json = serde_json::to_string(&mark.tune_runs)
        .map_err(|e| AppError::Storage(format!("jev_tune_marks tune_runs: {e}")))?;
    let written = sqlx::query(
        "INSERT INTO jev_tune_marks (id, created_at, site, jev_model, big_model,
            verify_prompt_version, label_pass_version, tune_until, tune_runs_json,
            tune_positives_v1, tune_positives_v2)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(&mark.id)
    .bind(mark.created_at.to_rfc3339())
    .bind(mark.key.site.as_str())
    .bind(&mark.key.jev_model)
    .bind(&mark.key.big_model)
    .bind(i64::from(mark.key.verify_prompt_version))
    .bind(i64::from(mark.key.label_pass_version))
    .bind(mark.tune_until.to_rfc3339())
    .bind(tune_runs_json)
    .bind(i64::from(mark.tune_positives_v1))
    .bind(i64::from(mark.tune_positives_v2))
    .execute(pool)
    .await
    .map_err(storage_err("insert"))?
    .rows_affected();
    if written == 1 {
        return Ok(MarkInsert::Inserted);
    }
    find(pool, &mark.key).await?.map_or_else(
        || {
            Err(AppError::Storage(format!(
                "jev_tune_marks insert refused for id {} and no mark exists for its key",
                mark.id
            )))
        },
        |earlier| Ok(MarkInsert::AlreadyMarked(Box::new(earlier))),
    )
}

/// The mark for exactly `key`, if any.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn find(pool: &SqlitePool, key: &TuneMarkKey) -> Result<Option<JevTuneMark>, AppError> {
    let row = sqlx::query(
        "SELECT * FROM jev_tune_marks
         WHERE site = ? AND jev_model = ? AND big_model = ? AND verify_prompt_version = ?
           AND label_pass_version = ?
         LIMIT 1",
    )
    .bind(key.site.as_str())
    .bind(&key.jev_model)
    .bind(&key.big_model)
    .bind(i64::from(key.verify_prompt_version))
    .bind(i64::from(key.label_pass_version))
    .fetch_optional(pool)
    .await
    .map_err(storage_err("read"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let site: String = row.get("site");
    Ok(Some(JevTuneMark {
        id: row.get("id"),
        created_at: to_time(&row, "created_at")?,
        key: TuneMarkKey {
            site: JevSite::ALL
                .into_iter()
                .find(|s| s.as_str() == site)
                .ok_or_else(|| bad("site", &site))?,
            jev_model: row.get("jev_model"),
            big_model: row.get("big_model"),
            verify_prompt_version: to_u32(&row, "verify_prompt_version")?,
            label_pass_version: to_u32(&row, "label_pass_version")?,
        },
        tune_until: to_time(&row, "tune_until")?,
        tune_runs: {
            let json: String = row.get("tune_runs_json");
            serde_json::from_str(&json).map_err(|_| bad("tune_runs_json", &json))?
        },
        tune_positives_v1: to_u32(&row, "tune_positives_v1")?,
        tune_positives_v2: to_u32(&row, "tune_positives_v2")?,
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{find, insert, migrate, JevTuneMark, MarkInsert, TuneMarkKey};
    use crate::traits::classifier::JevSite;
    use chrono::{TimeZone, Utc};
    use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};
    use sqlx::Row;
    use std::collections::BTreeSet;

    fn schema() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../specs/074-jev-claim-labels/contracts/jev-tune-mark.schema.json"
        ))
        .unwrap()
    }

    async fn pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        migrate(&pool).await.unwrap();
        pool
    }

    /// `(name, notnull)` for every column of a fresh `jev_tune_marks` table.
    async fn columns() -> Vec<(String, bool)> {
        sqlx::query("PRAGMA table_info(jev_tune_marks)")
            .fetch_all(&pool().await)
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

    // 074 T002: every column is a schema property and every property a column.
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

    // 074 T002: the required properties are exactly the not-null columns.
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

    fn key() -> TuneMarkKey {
        TuneMarkKey {
            site: JevSite::ResearchClaims,
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-sonnet-5-5".into(),
            verify_prompt_version: 1,
            label_pass_version: 1,
        }
    }

    fn mark(id: &str, key: TuneMarkKey) -> JevTuneMark {
        JevTuneMark {
            id: id.into(),
            created_at: Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap(),
            key,
            tune_until: Utc.with_ymd_and_hms(2026, 12, 9, 11, 30, 0).unwrap(),
            tune_positives_v1: 61,
            tune_positives_v2: 59,
            tune_runs: vec!["run-a".into(), "run-b".into()],
        }
    }

    // 074 T002 (D5): a mark round-trips, a second mark for the same key is
    // refused with the earlier mark, migration is idempotent, and other keys
    // find nothing.
    #[tokio::test]
    async fn a_second_mark_for_the_same_key_is_refused_with_the_earlier_mark() {
        let pool = pool().await;
        migrate(&pool).await.unwrap();
        let first = mark("mark-1", key());
        assert_eq!(find(&pool, &key()).await.unwrap(), None);
        assert_eq!(insert(&pool, &first).await.unwrap(), MarkInsert::Inserted);
        assert_eq!(find(&pool, &key()).await.unwrap(), Some(first.clone()));
        let mut second = mark("mark-2", key());
        second.tune_positives_v1 = 90;
        assert_eq!(
            insert(&pool, &second).await.unwrap(),
            MarkInsert::AlreadyMarked(Box::new(first.clone()))
        );
        assert_eq!(find(&pool, &key()).await.unwrap(), Some(first));
        for other in [
            TuneMarkKey {
                site: JevSite::TurnReview,
                ..key()
            },
            TuneMarkKey {
                jev_model: "jev-1.15.0".into(),
                ..key()
            },
            TuneMarkKey {
                big_model: "claude-opus-4-8".into(),
                ..key()
            },
            TuneMarkKey {
                label_pass_version: 2,
                ..key()
            },
            // 074 review finding 6: another verify prompt version is another
            // measurement.
            TuneMarkKey {
                verify_prompt_version: 2,
                ..key()
            },
        ] {
            assert_eq!(find(&pool, &other).await.unwrap(), None);
        }
    }
}

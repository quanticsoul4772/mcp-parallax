//! The `jev_claim_reverts` table (073): one row per research-claims drift revert.
//!
//! A revert for the configured four-part key keeps the research-claims site
//! recording only until the key changes (spec FR-014). 071's `jev_reverts`
//! is unchanged.

use crate::error::AppError;
use chrono::{DateTime, Utc};
use sqlx::{sqlite::SqliteRow, Row, SqlitePool};

/// Creates the table and its index; idempotent, run at startup.
pub const JEV_CLAIM_REVERT_MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS jev_claim_reverts (
    id                    TEXT PRIMARY KEY,
    created_at            TEXT NOT NULL,
    jev_model             TEXT NOT NULL,
    big_model             TEXT NOT NULL,
    question_version      INTEGER NOT NULL,
    verify_prompt_version INTEGER NOT NULL,
    caught                INTEGER NOT NULL,
    audited_misses        INTEGER NOT NULL,
    estimate              REAL NOT NULL,
    bound                 REAL NOT NULL,
    target                REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS jev_claim_reverts_key
    ON jev_claim_reverts (jev_model, big_model, question_version, verify_prompt_version);
";

/// The four-part key a research-claims revert is pinned to (spec FR-012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRevertKey {
    /// The Jev model.
    pub jev_model: String,
    /// The verify ensemble's model.
    pub big_model: String,
    /// The research-claim Jev question version.
    pub question_version: u32,
    /// The verify prompt version.
    pub verify_prompt_version: u32,
}

/// One stored revert; see the schema for each field's meaning.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // one field per column, documented in the schema file
pub struct ClaimRevert {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub key: ClaimRevertKey,
    pub caught: u32,
    pub audited_misses: u32,
    pub estimate: f64,
    pub bound: f64,
    pub target: f64,
}

fn storage_err(what: &str) -> impl Fn(sqlx::Error) -> AppError + '_ {
    move |e| AppError::Storage(format!("jev_claim_reverts {what}: {e}"))
}

fn bad(column: &str, value: &str) -> AppError {
    AppError::Storage(format!("jev_claim_reverts {column} unreadable: {value}"))
}

fn to_u32(row: &SqliteRow, column: &str) -> Result<u32, AppError> {
    let value: i64 = row.get(column);
    u32::try_from(value).map_err(|_| bad(column, &value.to_string()))
}

/// Write one revert.
///
/// # Errors
///
/// [`AppError::Storage`] when the write fails.
pub async fn insert(pool: &SqlitePool, revert: &ClaimRevert) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO jev_claim_reverts (id, created_at, jev_model, big_model, question_version,
            verify_prompt_version, caught, audited_misses, estimate, bound, target)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&revert.id)
    .bind(revert.created_at.to_rfc3339())
    .bind(&revert.key.jev_model)
    .bind(&revert.key.big_model)
    .bind(i64::from(revert.key.question_version))
    .bind(i64::from(revert.key.verify_prompt_version))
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

/// The newest revert for exactly `key`, if any.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn find(
    pool: &SqlitePool,
    key: &ClaimRevertKey,
) -> Result<Option<ClaimRevert>, AppError> {
    let row = sqlx::query(
        "SELECT * FROM jev_claim_reverts
         WHERE jev_model = ? AND big_model = ? AND question_version = ?
           AND verify_prompt_version = ?
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(&key.jev_model)
    .bind(&key.big_model)
    .bind(i64::from(key.question_version))
    .bind(i64::from(key.verify_prompt_version))
    .fetch_optional(pool)
    .await
    .map_err(storage_err("read"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let created: String = row.get("created_at");
    Ok(Some(ClaimRevert {
        id: row.get("id"),
        created_at: DateTime::parse_from_rfc3339(&created)
            .map_err(|_| bad("created_at", &created))?
            .with_timezone(&Utc),
        key: ClaimRevertKey {
            jev_model: row.get("jev_model"),
            big_model: row.get("big_model"),
            question_version: to_u32(&row, "question_version")?,
            verify_prompt_version: to_u32(&row, "verify_prompt_version")?,
        },
        caught: to_u32(&row, "caught")?,
        audited_misses: to_u32(&row, "audited_misses")?,
        estimate: row.get("estimate"),
        bound: row.get("bound"),
        target: row.get("target"),
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{find, insert, ClaimRevert, ClaimRevertKey, JEV_CLAIM_REVERT_MIGRATION};
    use chrono::{DateTime, TimeZone, Utc};
    use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};
    use sqlx::Row;
    use std::collections::BTreeSet;

    fn schema() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../specs/073-jev-research-settle/contracts/jev-claim-revert.schema.json"
        ))
        .unwrap()
    }

    async fn pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(JEV_CLAIM_REVERT_MIGRATION)
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    /// `(name, notnull)` for every column of a fresh `jev_claim_reverts` table.
    async fn columns() -> Vec<(String, bool)> {
        sqlx::query("PRAGMA table_info(jev_claim_reverts)")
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

    // 073 T009: every column is a schema property and every property a column.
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

    // 073 T009: the required properties are exactly the not-null columns.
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

    fn key() -> ClaimRevertKey {
        ClaimRevertKey {
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-opus-4-8".into(),
            question_version: 1,
            verify_prompt_version: 1,
        }
    }

    fn at(minutes: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 10, 12, 0, 0).unwrap() + chrono::Duration::minutes(minutes)
    }

    fn revert(id: &str, minutes: i64) -> ClaimRevert {
        ClaimRevert {
            id: id.into(),
            created_at: at(minutes),
            key: key(),
            caught: 59,
            audited_misses: 1,
            estimate: 59.0 / 69.0,
            bound: 0.772,
            target: 0.95,
        }
    }

    // 073 T009 (FR-014): a revert round-trips, the newest for the exact key is
    // found, and a key differing in any part finds nothing.
    #[tokio::test]
    async fn the_newest_revert_is_found_only_for_its_exact_four_part_key() {
        let pool = pool().await;
        assert_eq!(find(&pool, &key()).await.unwrap(), None);
        insert(&pool, &revert("revert-1", 0)).await.unwrap();
        assert_eq!(
            find(&pool, &key()).await.unwrap(),
            Some(revert("revert-1", 0))
        );
        insert(&pool, &revert("revert-2", 5)).await.unwrap();
        assert_eq!(
            find(&pool, &key()).await.unwrap(),
            Some(revert("revert-2", 5))
        );
        for other in [
            ClaimRevertKey {
                jev_model: "jev-1.15.0".into(),
                ..key()
            },
            ClaimRevertKey {
                big_model: "claude-sonnet-5-5".into(),
                ..key()
            },
            ClaimRevertKey {
                question_version: 2,
                ..key()
            },
            ClaimRevertKey {
                verify_prompt_version: 2,
                ..key()
            },
        ] {
            assert_eq!(find(&pool, &other).await.unwrap(), None);
        }
    }
}

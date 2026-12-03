//! The `jev_confirm_looks` table (073): one row per confirmation look.
//!
//! A unique index on the key refuses a second look (spec FR-011); a look the
//! count gate refuses writes nothing. 074 adds `label_pass_version` to the key
//! (073's looks read 0).

use crate::error::AppError;
use crate::traits::classifier::JevSite;
use chrono::{DateTime, Utc};
use sqlx::{sqlite::SqliteRow, Row, SqlitePool};

/// Creates the table; [`migrate`] runs it and then the 074 column and key index.
pub const JEV_CONFIRM_LOOK_MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS jev_confirm_looks (
    id                    TEXT PRIMARY KEY,
    created_at            TEXT NOT NULL,
    site                  TEXT NOT NULL,
    jev_model             TEXT NOT NULL,
    big_model             TEXT NOT NULL,
    question_version      INTEGER NOT NULL,
    verify_prompt_version INTEGER NOT NULL,
    label_pass_version    INTEGER NOT NULL DEFAULT 0,
    threshold             REAL NOT NULL,
    tune_runs             INTEGER NOT NULL,
    confirm_runs          INTEGER NOT NULL,
    confirm_positives     INTEGER NOT NULL,
    settled               INTEGER NOT NULL,
    misses                INTEGER NOT NULL,
    recall_cp_lower       REAL NOT NULL,
    recall_boot_lower     REAL NOT NULL,
    wrong_settle_upper    REAL NOT NULL,
    skip_share_lower      REAL NOT NULL,
    beats_baselines       INTEGER NOT NULL,
    passed                INTEGER NOT NULL
);
";

/// The six-part key index (074 D6), replacing 073's five-part one.
const KEY_INDEX: &str = "
DROP INDEX IF EXISTS jev_confirm_looks_key;
CREATE UNIQUE INDEX IF NOT EXISTS jev_confirm_looks_key_v2
    ON jev_confirm_looks (site, jev_model, big_model, question_version,
                          verify_prompt_version, label_pass_version);
";

/// Creates the table, adds `label_pass_version` to a table 073 created, and
/// replaces 073's key index with the six-part one; idempotent, run at startup.
///
/// # Errors
///
/// [`AppError::Storage`] when a statement fails.
pub async fn migrate(pool: &SqlitePool) -> Result<(), AppError> {
    sqlx::raw_sql(JEV_CONFIRM_LOOK_MIGRATION)
        .execute(pool)
        .await
        .map_err(storage_err("migration"))?;
    let has = sqlx::query("PRAGMA table_info(jev_confirm_looks)")
        .fetch_all(pool)
        .await
        .map_err(storage_err("migration"))?
        .iter()
        .any(|row| row.get::<String, _>("name") == "label_pass_version");
    if !has {
        sqlx::query(
            "ALTER TABLE jev_confirm_looks
             ADD COLUMN label_pass_version INTEGER NOT NULL DEFAULT 0",
        )
        .execute(pool)
        .await
        .map_err(storage_err("migration"))?;
    }
    sqlx::raw_sql(KEY_INDEX)
        .execute(pool)
        .await
        .map_err(storage_err("migration"))?;
    Ok(())
}

/// The key a confirmation look is pinned to (spec FR-012).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmKey {
    /// The Jev site.
    pub site: JevSite,
    /// The Jev model.
    pub jev_model: String,
    /// The verify ensemble's model.
    pub big_model: String,
    /// The Jev question version.
    pub question_version: u32,
    /// The verify prompt version.
    pub verify_prompt_version: u32,
}

/// The key a look is stored under: 073's key plus the label-pass version
/// (074 D6; 0 for 073's two-pass labels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookKey {
    /// The five-part key 073 pinned looks to.
    pub confirm: ConfirmKey,
    /// The label construction the look measured against.
    pub label_pass_version: u32,
}

/// One stored confirmation look; see the schema for each field's meaning.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // one field per column, documented in the schema file
pub struct JevConfirmLook {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub key: LookKey,
    pub threshold: f64,
    pub tune_runs: u32,
    pub confirm_runs: u32,
    pub confirm_positives: u32,
    pub settled: u32,
    pub misses: u32,
    pub recall_cp_lower: f64,
    pub recall_boot_lower: f64,
    pub wrong_settle_upper: f64,
    pub skip_share_lower: f64,
    pub beats_baselines: bool,
    pub passed: bool,
}

/// What an insert did.
#[derive(Debug, Clone, PartialEq)]
pub enum LookInsert {
    /// The look was written.
    Inserted,
    /// A look for the same key already exists; nothing was written.
    AlreadyLooked(Box<JevConfirmLook>),
}

fn storage_err(what: &str) -> impl Fn(sqlx::Error) -> AppError + '_ {
    move |e| AppError::Storage(format!("jev_confirm_looks {what}: {e}"))
}

fn bad(column: &str, value: &str) -> AppError {
    AppError::Storage(format!("jev_confirm_looks {column} unreadable: {value}"))
}

fn to_u32(row: &SqliteRow, column: &str) -> Result<u32, AppError> {
    let value: i64 = row.get(column);
    u32::try_from(value).map_err(|_| bad(column, &value.to_string()))
}

/// Write one look, unless a look for its key already exists.
///
/// # Errors
///
/// [`AppError::Storage`] when the write or the read fails, or when the insert
/// was refused (for example a reused id) and no look exists for the key.
pub async fn insert(pool: &SqlitePool, look: &JevConfirmLook) -> Result<LookInsert, AppError> {
    let written = sqlx::query(
        "INSERT INTO jev_confirm_looks (id, created_at, site, jev_model, big_model,
            question_version, verify_prompt_version, label_pass_version, threshold,
            tune_runs, confirm_runs, confirm_positives, settled, misses, recall_cp_lower,
            recall_boot_lower, wrong_settle_upper, skip_share_lower, beats_baselines, passed)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(&look.id)
    .bind(look.created_at.to_rfc3339())
    .bind(look.key.confirm.site.as_str())
    .bind(&look.key.confirm.jev_model)
    .bind(&look.key.confirm.big_model)
    .bind(i64::from(look.key.confirm.question_version))
    .bind(i64::from(look.key.confirm.verify_prompt_version))
    .bind(i64::from(look.key.label_pass_version))
    .bind(look.threshold)
    .bind(i64::from(look.tune_runs))
    .bind(i64::from(look.confirm_runs))
    .bind(i64::from(look.confirm_positives))
    .bind(i64::from(look.settled))
    .bind(i64::from(look.misses))
    .bind(look.recall_cp_lower)
    .bind(look.recall_boot_lower)
    .bind(look.wrong_settle_upper)
    .bind(look.skip_share_lower)
    .bind(i64::from(look.beats_baselines))
    .bind(i64::from(look.passed))
    .execute(pool)
    .await
    .map_err(storage_err("insert"))?
    .rows_affected();
    if written == 1 {
        return Ok(LookInsert::Inserted);
    }
    find(pool, &look.key).await?.map_or_else(
        || {
            Err(AppError::Storage(format!(
                "jev_confirm_looks insert refused for id {} and no look exists for its key",
                look.id
            )))
        },
        |earlier| Ok(LookInsert::AlreadyLooked(Box::new(earlier))),
    )
}

/// The look for exactly `key`, if any.
///
/// # Errors
///
/// [`AppError::Storage`] when the read fails or a value is unreadable.
pub async fn find(pool: &SqlitePool, key: &LookKey) -> Result<Option<JevConfirmLook>, AppError> {
    let row = sqlx::query(
        "SELECT * FROM jev_confirm_looks
         WHERE site = ? AND jev_model = ? AND big_model = ? AND question_version = ?
           AND verify_prompt_version = ? AND label_pass_version = ?
         LIMIT 1",
    )
    .bind(key.confirm.site.as_str())
    .bind(&key.confirm.jev_model)
    .bind(&key.confirm.big_model)
    .bind(i64::from(key.confirm.question_version))
    .bind(i64::from(key.confirm.verify_prompt_version))
    .bind(i64::from(key.label_pass_version))
    .fetch_optional(pool)
    .await
    .map_err(storage_err("read"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let created: String = row.get("created_at");
    let site: String = row.get("site");
    Ok(Some(JevConfirmLook {
        id: row.get("id"),
        created_at: DateTime::parse_from_rfc3339(&created)
            .map_err(|_| bad("created_at", &created))?
            .with_timezone(&Utc),
        key: LookKey {
            confirm: ConfirmKey {
                site: JevSite::ALL
                    .into_iter()
                    .find(|s| s.as_str() == site)
                    .ok_or_else(|| bad("site", &site))?,
                jev_model: row.get("jev_model"),
                big_model: row.get("big_model"),
                question_version: to_u32(&row, "question_version")?,
                verify_prompt_version: to_u32(&row, "verify_prompt_version")?,
            },
            label_pass_version: to_u32(&row, "label_pass_version")?,
        },
        threshold: row.get("threshold"),
        tune_runs: to_u32(&row, "tune_runs")?,
        confirm_runs: to_u32(&row, "confirm_runs")?,
        confirm_positives: to_u32(&row, "confirm_positives")?,
        settled: to_u32(&row, "settled")?,
        misses: to_u32(&row, "misses")?,
        recall_cp_lower: row.get("recall_cp_lower"),
        recall_boot_lower: row.get("recall_boot_lower"),
        wrong_settle_upper: row.get("wrong_settle_upper"),
        skip_share_lower: row.get("skip_share_lower"),
        beats_baselines: row.get::<i64, _>("beats_baselines") != 0,
        passed: row.get::<i64, _>("passed") != 0,
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{find, insert, migrate, ConfirmKey, JevConfirmLook, LookInsert, LookKey};
    use crate::traits::classifier::JevSite;
    use chrono::{TimeZone, Utc};
    use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};
    use sqlx::Row;
    use std::collections::BTreeSet;

    fn schema() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../specs/074-jev-claim-labels/contracts/jev-confirm-look.schema.json"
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

    /// `(name, notnull)` for every column of a fresh `jev_confirm_looks` table.
    async fn columns() -> Vec<(String, bool)> {
        sqlx::query("PRAGMA table_info(jev_confirm_looks)")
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

    // 073 T005: every column is a schema property and every property a column.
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

    // 073 T005: the required properties are exactly the not-null columns.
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

    fn key() -> LookKey {
        LookKey {
            confirm: confirm_key(),
            label_pass_version: 0,
        }
    }

    fn confirm_key() -> ConfirmKey {
        ConfirmKey {
            site: JevSite::ResearchClaims,
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-opus-4-8".into(),
            question_version: 1,
            verify_prompt_version: 1,
        }
    }

    fn look(id: &str, key: LookKey) -> JevConfirmLook {
        JevConfirmLook {
            id: id.into(),
            created_at: Utc.with_ymd_and_hms(2026, 12, 4, 12, 0, 0).unwrap(),
            key,
            threshold: 0.95,
            tune_runs: 55,
            confirm_runs: 16,
            confirm_positives: 61,
            settled: 900,
            misses: 0,
            recall_cp_lower: 0.952,
            recall_boot_lower: 0.951,
            wrong_settle_upper: 0.004,
            skip_share_lower: 0.71,
            beats_baselines: true,
            passed: true,
        }
    }

    // 073 T005 (FR-011): a look round-trips, a second look at the same key is
    // refused with the earlier look, and other keys find nothing.
    #[tokio::test]
    async fn a_second_look_at_the_same_key_is_refused_with_the_earlier_look() {
        let pool = pool().await;
        let first = look("look-1", key());
        assert_eq!(find(&pool, &key()).await.unwrap(), None);
        assert_eq!(insert(&pool, &first).await.unwrap(), LookInsert::Inserted);
        assert_eq!(find(&pool, &key()).await.unwrap(), Some(first.clone()));
        let mut second = look("look-2", key());
        second.passed = false;
        assert_eq!(
            insert(&pool, &second).await.unwrap(),
            LookInsert::AlreadyLooked(Box::new(first.clone()))
        );
        assert_eq!(find(&pool, &key()).await.unwrap(), Some(first));
        for other in [
            LookKey {
                confirm: ConfirmKey {
                    site: JevSite::TurnReview,
                    ..confirm_key()
                },
                label_pass_version: 0,
            },
            LookKey {
                confirm: ConfirmKey {
                    jev_model: "jev-1.15.0".into(),
                    ..confirm_key()
                },
                label_pass_version: 0,
            },
            LookKey {
                confirm: ConfirmKey {
                    big_model: "claude-sonnet-5-5".into(),
                    ..confirm_key()
                },
                label_pass_version: 0,
            },
            LookKey {
                confirm: ConfirmKey {
                    question_version: 2,
                    ..confirm_key()
                },
                label_pass_version: 0,
            },
            LookKey {
                confirm: ConfirmKey {
                    verify_prompt_version: 2,
                    ..confirm_key()
                },
                label_pass_version: 0,
            },
            LookKey {
                label_pass_version: 1,
                ..key()
            },
        ] {
            assert_eq!(find(&pool, &other).await.unwrap(), None);
        }
    }

    // 074 T001 (FR-007): a 074 look (label-pass version 1) is a different key
    // from 073's look at the same five-part key, so both are written.
    #[tokio::test]
    async fn a_074_look_is_written_beside_a_073_look_at_the_same_five_part_key() {
        let pool = pool().await;
        let old = look("look-073", key());
        let new_key = LookKey {
            label_pass_version: 1,
            ..key()
        };
        let new = look("look-074", new_key.clone());
        assert_eq!(insert(&pool, &old).await.unwrap(), LookInsert::Inserted);
        assert_eq!(insert(&pool, &new).await.unwrap(), LookInsert::Inserted);
        assert_eq!(find(&pool, &key()).await.unwrap(), Some(old));
        assert_eq!(find(&pool, &new_key).await.unwrap(), Some(new));
    }

    /// 073's table and key index as 073 created them.
    const TABLE_073: &str = "
CREATE TABLE jev_confirm_looks (
    id TEXT PRIMARY KEY, created_at TEXT NOT NULL, site TEXT NOT NULL,
    jev_model TEXT NOT NULL, big_model TEXT NOT NULL,
    question_version INTEGER NOT NULL, verify_prompt_version INTEGER NOT NULL,
    threshold REAL NOT NULL, tune_runs INTEGER NOT NULL, confirm_runs INTEGER NOT NULL,
    confirm_positives INTEGER NOT NULL, settled INTEGER NOT NULL, misses INTEGER NOT NULL,
    recall_cp_lower REAL NOT NULL, recall_boot_lower REAL NOT NULL,
    wrong_settle_upper REAL NOT NULL, skip_share_lower REAL NOT NULL,
    beats_baselines INTEGER NOT NULL, passed INTEGER NOT NULL
);
CREATE UNIQUE INDEX jev_confirm_looks_key
    ON jev_confirm_looks (site, jev_model, big_model, question_version, verify_prompt_version);
INSERT INTO jev_confirm_looks VALUES ('look-073', '2026-12-04T12:00:00+00:00',
    'research_claims', 'jev-1.14.0', 'claude-opus-4-8', 1, 1, 0.95, 55, 16, 61, 900, 0,
    0.952, 0.951, 0.004, 0.71, 1, 1);
";

    // 074 T001 (D6): migrating a table 073 created, twice, adds the column,
    // reads 073's look at label-pass version 0, replaces the five-part index
    // with the six-part one, and lets a 074 look share the five-part key.
    #[tokio::test]
    async fn migrating_a_073_table_keeps_its_look_and_adds_the_six_part_key() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(TABLE_073).execute(&pool).await.unwrap();
        migrate(&pool).await.unwrap();
        migrate(&pool).await.unwrap();
        assert_eq!(
            find(&pool, &key()).await.unwrap(),
            Some(look("look-073", key()))
        );
        let indexes: BTreeSet<String> = sqlx::query("PRAGMA index_list(jev_confirm_looks)")
            .fetch_all(&pool)
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<String, _>("name"))
            .filter(|name| name.starts_with("jev_confirm_looks_key"))
            .collect();
        assert_eq!(
            indexes,
            BTreeSet::from(["jev_confirm_looks_key_v2".to_string()])
        );
        let new_key = LookKey {
            label_pass_version: 1,
            ..key()
        };
        let new = look("look-074", new_key);
        assert_eq!(insert(&pool, &new).await.unwrap(), LookInsert::Inserted);
        let again = look("look-073-again", key());
        assert!(matches!(
            insert(&pool, &again).await.unwrap(),
            LookInsert::AlreadyLooked(_)
        ));
    }
}

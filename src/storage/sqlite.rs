//! SQLite implementation of the [`Storage`] seam via `sqlx`.
//!
//! Append-only SQLite is the design-sanctioned observability sink (design
//! §6.6). The migration is idempotent and runs at startup; a bad database
//! path fails boot, not the first call. (The sqlite-vec extension caveat does
//! not apply here — no extensions are loaded in this feature.)

use crate::checkpoint::{Boundary, CheckpointRecord, ReviewSkippedBy, Signal, SignalKind, Verdict};
use crate::error::{AppError, Outcome};
use crate::memory::consolidate::{ConsolidationAction, ConsolidationRecord};
use crate::memory::push::PushRecord;
use crate::memory::{Kind, Memory, Status, Trust};
use crate::storage::invocation_texts::InvocationText;
use crate::telemetry::{InvocationRecord, ModelUsage};
use crate::traits::storage::Storage;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use std::str::FromStr;

const MIGRATION: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id   TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS memories (
    id              TEXT PRIMARY KEY,
    content         TEXT NOT NULL,
    kind            TEXT NOT NULL,
    origin          TEXT NOT NULL,
    external        INTEGER NOT NULL,
    trust           TEXT NOT NULL,
    tags            TEXT NOT NULL,
    embedding       BLOB NOT NULL,
    embedding_model TEXT NOT NULL,
    created_at      TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS invocation_records (
    id            TEXT PRIMARY KEY,
    session_id    TEXT NOT NULL,
    tool          TEXT NOT NULL,
    model         TEXT NOT NULL,
    input_tokens  INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cost_usd      REAL NOT NULL,
    latency_ms    INTEGER NOT NULL,
    outcome       TEXT NOT NULL,
    created_at    TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS checkpoint_records (
    id                TEXT PRIMARY KEY,
    session_id        TEXT NOT NULL,
    boundary          TEXT NOT NULL,
    signals_evaluated TEXT NOT NULL,
    signals_fired     TEXT NOT NULL,
    delivered_keys    TEXT NOT NULL,
    review_ran        INTEGER NOT NULL,
    verdict           TEXT NOT NULL,
    suppressed        INTEGER NOT NULL,
    fail_open         INTEGER NOT NULL,
    latency_ms        INTEGER NOT NULL,
    cost_usd          REAL NOT NULL,
    created_at        TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS consolidation_records (
    id         TEXT PRIMARY KEY,
    session_id TEXT,
    action     TEXT NOT NULL,
    source_id  TEXT NOT NULL,
    target_id  TEXT,
    basis      TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS push_records (
    id           TEXT PRIMARY KEY,
    session_id   TEXT NOT NULL,
    surfaced_ids TEXT NOT NULL,
    latency_ms   INTEGER NOT NULL,
    fail_open    INTEGER NOT NULL,
    input_tokens INTEGER NOT NULL,
    created_at   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS invocation_texts (
    invocation_id TEXT PRIMARY KEY,
    tool          TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    arguments     TEXT NOT NULL,
    result        TEXT NOT NULL
);
";

/// SQLite-backed [`Storage`].
#[derive(Clone)]
pub struct SqliteStorage {
    pool: SqlitePool,
}

impl SqliteStorage {
    /// Open (creating if missing) the database at `path` and run the
    /// idempotent migration. Use `":memory:"` for an in-memory store (tests).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Storage`] when the file cannot be opened/created or
    /// the migration fails.
    pub async fn connect(path: &str) -> Result<Self, AppError> {
        let options = if path == ":memory:" {
            SqliteConnectOptions::from_str("sqlite::memory:")
                .map_err(|e| AppError::Storage(format!("invalid memory database: {e}")))?
        } else {
            // filename() takes the path verbatim — no URL parsing, so Windows
            // backslashes, spaces, and '?'/'#' are safe.
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
        };

        // One connection: correct for :memory: (each pool connection would
        // otherwise get its own empty database) and ample for a single-user
        // stdio server.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .map_err(|e| AppError::Storage(format!("cannot open database '{path}': {e}")))?;

        sqlx::raw_sql(MIGRATION)
            .execute(&pool)
            .await
            .map_err(|e| AppError::Storage(format!("migration failed: {e}")))?;
        Self::migrate_memory_columns(&pool).await?;
        Self::migrate_invocation_columns(&pool).await?;
        Self::migrate_jev_cost_columns(&pool).await?;
        sqlx::raw_sql(super::jev::JEV_MIGRATION)
            .execute(&pool)
            .await
            .map_err(|e| AppError::Storage(format!("jev_records migration failed: {e}")))?;
        Self::migrate_review_skipped_by(&pool).await?;
        Self::migrate_label_cost_column(&pool).await?;
        Self::migrate_cooldown_column(&pool).await?;
        Self::migrate_skip_decision_column(&pool).await?;
        sqlx::raw_sql(super::jev_revert::JEV_REVERT_MIGRATION)
            .execute(&pool)
            .await
            .map_err(|e| AppError::Storage(format!("jev_reverts migration failed: {e}")))?;
        sqlx::raw_sql(super::jev_signal_revert::JEV_SIGNAL_REVERT_MIGRATION)
            .execute(&pool)
            .await
            .map_err(|e| AppError::Storage(format!("jev_signal_reverts migration failed: {e}")))?;
        super::jev_confirm_look::migrate(&pool).await?;
        super::jev_tune_mark::migrate(&pool).await?;
        sqlx::raw_sql(super::jev_claim_revert::JEV_CLAIM_REVERT_MIGRATION)
            .execute(&pool)
            .await
            .map_err(|e| AppError::Storage(format!("jev_claim_reverts migration failed: {e}")))?;
        // Retention: a failed cleanup (another process holding the database)
        // must not stop the server; the next start tries again.
        if let Err(e) = super::invocation_texts::purge_expired(&pool, Utc::now()).await {
            tracing::warn!(error = %e, "expired call texts not deleted");
        }

        Ok(Self { pool })
    }

    /// 071: `skip_decision` on `jev_records`, added when missing.
    async fn migrate_skip_decision_column(pool: &SqlitePool) -> Result<(), AppError> {
        let has = sqlx::query("PRAGMA table_info(jev_records)")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Storage(format!("cannot inspect columns: {e}")))?
            .iter()
            .any(|row| row.get::<String, _>("name") == "skip_decision");
        if !has {
            sqlx::query("ALTER TABLE jev_records ADD COLUMN skip_decision TEXT")
                .execute(pool)
                .await
                .map_err(|e| AppError::Storage(format!("skip_decision migration failed: {e}")))?;
        }
        Ok(())
    }

    /// 068: `cooldown_suppressed` on `jev_records`, added when missing.
    async fn migrate_cooldown_column(pool: &SqlitePool) -> Result<(), AppError> {
        let has = sqlx::query("PRAGMA table_info(jev_records)")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Storage(format!("cannot inspect columns: {e}")))?
            .iter()
            .any(|row| row.get::<String, _>("name") == "cooldown_suppressed");
        if !has {
            sqlx::query("ALTER TABLE jev_records ADD COLUMN cooldown_suppressed TEXT")
                .execute(pool)
                .await
                .map_err(|e| {
                    AppError::Storage(format!("cooldown_suppressed migration failed: {e}"))
                })?;
        }
        Ok(())
    }

    /// 067: `label_cost_usd` on `jev_records`, added when missing.
    async fn migrate_label_cost_column(pool: &SqlitePool) -> Result<(), AppError> {
        let has = sqlx::query("PRAGMA table_info(jev_records)")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Storage(format!("cannot inspect columns: {e}")))?
            .iter()
            .any(|row| row.get::<String, _>("name") == "label_cost_usd");
        if !has {
            sqlx::query("ALTER TABLE jev_records ADD COLUMN label_cost_usd REAL")
                .execute(pool)
                .await
                .map_err(|e| AppError::Storage(format!("label_cost_usd migration failed: {e}")))?;
        }
        Ok(())
    }

    /// 066: `review_skipped_by` on `checkpoint_records`, added when missing.
    async fn migrate_review_skipped_by(pool: &SqlitePool) -> Result<(), AppError> {
        let has = sqlx::query("PRAGMA table_info(checkpoint_records)")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Storage(format!("cannot inspect columns: {e}")))?
            .iter()
            .any(|row| row.get::<String, _>("name") == "review_skipped_by");
        if !has {
            sqlx::query("ALTER TABLE checkpoint_records ADD COLUMN review_skipped_by TEXT")
                .execute(pool)
                .await
                .map_err(|e| {
                    AppError::Storage(format!("review_skipped_by migration failed: {e}"))
                })?;
        }
        Ok(())
    }

    /// The connection pool, read-only (073: the research-claims confirm
    /// command records its look through it).
    #[must_use]
    pub const fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Read back every Jev record, oldest first (064; the back-test harness
    /// reads these). Not part of the [`Storage`] seam.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Storage`] when the read fails.
    pub async fn load_jev_records(&self) -> Result<Vec<super::jev::JevRecord>, AppError> {
        super::jev::load(&self.pool).await
    }

    /// Read back all invocation records, newest first. Not part of the
    /// [`Storage`] trait — an implementation-level inspection surface used by
    /// tests and operators.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Storage`] on read failure or a row that violates
    /// the record contract (unknown outcome, unparseable timestamp).
    pub async fn list_invocations(&self) -> Result<Vec<InvocationRecord>, AppError> {
        let rows = sqlx::query(
            "SELECT id, session_id, tool, model, input_tokens, output_tokens,
                    cost_usd, latency_ms, outcome, created_at,
                    models, usage_by_model, depth, effort, passes, search_cost_usd,
                    cost_basis, pages_fetched, pages_kept, jev_cost_usd,
                    label_input_tokens, label_output_tokens, label_cost_usd,
                    outside_text_calls, outside_text_chars
             FROM invocation_records ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("read failed: {e}")))?;

        rows.into_iter()
            .map(|row| {
                let outcome_text: String = row.get("outcome");
                let outcome = Outcome::parse(&outcome_text).ok_or_else(|| {
                    AppError::Storage(format!("unknown outcome in store: {outcome_text}"))
                })?;
                let created_text: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_text)
                    .map_err(|e| AppError::Storage(format!("bad created_at: {e}")))?
                    .with_timezone(&Utc);
                // A negative count is the same class of contract violation as
                // an unknown outcome — loud, never coerced to zero.
                let unsigned = |field: &str, value: i64| {
                    u64::try_from(value).map_err(|_| {
                        AppError::Storage(format!("negative {field} in store: {value}"))
                    })
                };
                let input_tokens = unsigned("input_tokens", row.get("input_tokens"))?;
                let output_tokens = unsigned("output_tokens", row.get("output_tokens"))?;
                let latency_ms = unsigned("latency_ms", row.get("latency_ms"))?;
                let model: String = row.get("model");
                // A row written before the 018 migration has NULL here and
                // reads back as the single-model record it was (D4).
                let usage_by_model = decode_usage_by_model(
                    row.get::<Option<String>, _>("usage_by_model").as_deref(),
                    &model,
                    input_tokens,
                    output_tokens,
                );
                let models = row
                    .get::<Option<String>, _>("models")
                    .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
                    .unwrap_or_else(|| usage_by_model.models());
                let cost_estimated = usage_by_model.cost_estimated();
                Ok(InvocationRecord {
                    id: row.get("id"),
                    session_id: row.get("session_id"),
                    tool: row.get("tool"),
                    model,
                    input_tokens,
                    output_tokens,
                    cost_usd: row.get("cost_usd"),
                    models,
                    usage_by_model,
                    cost_estimated,
                    // NULL for every non-research tool and for every research
                    // row written before the 019 migration (D-019a).
                    depth: row.get::<Option<String>, _>("depth"),
                    // NULL when the caller supplied no override — the
                    // configured layers applied (028 FR-007a). Also NULL for
                    // every row written before the 028 migration, which is the
                    // truthful answer: no override could have been supplied.
                    effort: row.get::<Option<String>, _>("effort"),
                    passes: row
                        .get::<Option<i64>, _>("passes")
                        .and_then(|n| u32::try_from(n).ok()),
                    // 059: NULL for other tools, for a run where an Exa call
                    // reported no cost, and for rows written before the column.
                    search_cost_usd: row.get::<Option<f64>, _>("search_cost_usd"),
                    // 064: NULL when no Jev call, and on older rows.
                    jev_cost_usd: row.get::<Option<f64>, _>("jev_cost_usd"),
                    // 074: research runs that measured only; NULL elsewhere.
                    label_input_tokens: row
                        .get::<Option<i64>, _>("label_input_tokens")
                        .and_then(|n| u64::try_from(n).ok()),
                    label_output_tokens: row
                        .get::<Option<i64>, _>("label_output_tokens")
                        .and_then(|n| u64::try_from(n).ok()),
                    label_cost_usd: row.get::<Option<f64>, _>("label_cost_usd"),
                    // 060: NULL only on rows written before the column.
                    cost_basis: row
                        .get::<Option<String>, _>("cost_basis")
                        .as_deref()
                        .and_then(crate::telemetry::CostBasis::parse),
                    // 061: research only; NULL elsewhere and on older rows.
                    pages_fetched: row
                        .get::<Option<i64>, _>("pages_fetched")
                        .and_then(|n| u32::try_from(n).ok()),
                    pages_kept: row
                        .get::<Option<i64>, _>("pages_kept")
                        .and_then(|n| u32::try_from(n).ok()),
                    // NULL when no call got hook text, and on older rows.
                    outside_text_calls: row
                        .get::<Option<i64>, _>("outside_text_calls")
                        .and_then(|n| u32::try_from(n).ok()),
                    outside_text_chars: row
                        .get::<Option<i64>, _>("outside_text_chars")
                        .and_then(|n| u64::try_from(n).ok()),
                    latency_ms,
                    outcome,
                    created_at,
                })
            })
            .collect()
    }
}

impl SqliteStorage {
    /// 017 research D2: the project's first column migration — additive
    /// `ALTER TABLE` guarded by `PRAGMA table_info`, loud on failure.
    /// `last_reinforced_at` backfills to `created_at`.
    async fn migrate_memory_columns(pool: &SqlitePool) -> Result<(), AppError> {
        let rows = sqlx::query("PRAGMA table_info(memories)")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Storage(format!("pragma table_info failed: {e}")))?;
        let existing: Vec<String> = rows.iter().map(|r| r.get::<String, _>("name")).collect();
        let additions: [(&str, &str); 3] = [
            (
                "status",
                "ALTER TABLE memories ADD COLUMN status TEXT NOT NULL DEFAULT 'active'",
            ),
            (
                "replaced_by",
                "ALTER TABLE memories ADD COLUMN replaced_by TEXT",
            ),
            (
                "last_reinforced_at",
                "ALTER TABLE memories ADD COLUMN last_reinforced_at TEXT NOT NULL DEFAULT ''",
            ),
        ];
        let mut added_reinforced = false;
        for (column, ddl) in additions {
            if !existing.iter().any(|c| c == column) {
                sqlx::query(ddl)
                    .execute(pool)
                    .await
                    .map_err(|e| AppError::Storage(format!("migration ({column}) failed: {e}")))?;
                added_reinforced |= column == "last_reinforced_at";
            }
        }
        if added_reinforced {
            sqlx::query(
                "UPDATE memories SET last_reinforced_at = created_at
                 WHERE last_reinforced_at = ''",
            )
            .execute(pool)
            .await
            .map_err(|e| AppError::Storage(format!("migration backfill failed: {e}")))?;
        }
        Ok(())
    }

    /// 064: `jev_cost_usd` on both record tables, added when missing.
    async fn migrate_jev_cost_columns(pool: &SqlitePool) -> Result<(), AppError> {
        for (pragma, alter) in [
            (
                "PRAGMA table_info(invocation_records)",
                "ALTER TABLE invocation_records ADD COLUMN jev_cost_usd REAL",
            ),
            (
                "PRAGMA table_info(checkpoint_records)",
                "ALTER TABLE checkpoint_records ADD COLUMN jev_cost_usd REAL",
            ),
        ] {
            let has = sqlx::query(pragma)
                .fetch_all(pool)
                .await
                .map_err(|e| AppError::Storage(format!("cannot inspect columns: {e}")))?
                .iter()
                .any(|row| row.get::<String, _>("name") == "jev_cost_usd");
            if !has {
                sqlx::query(alter).execute(pool).await.map_err(|e| {
                    AppError::Storage(format!("jev_cost_usd migration failed: {e}"))
                })?;
            }
        }
        Ok(())
    }

    /// 018 D4 / 019: additive columns on `invocation_records`, same
    /// pragma-guarded shape as the 017 migration. All are nullable — a row
    /// written before a given feature has nothing to backfill. The 018 pair
    /// reads back as a single-model record from the `model` column; the 019
    /// `depth` stays NULL, which is the truthful answer for a run whose tier
    /// was never recorded (and is why the standard/deep budgets are not being
    /// re-tuned from the existing history).
    async fn migrate_invocation_columns(pool: &SqlitePool) -> Result<(), AppError> {
        let rows = sqlx::query("PRAGMA table_info(invocation_records)")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Storage(format!("pragma table_info failed: {e}")))?;
        let existing: Vec<String> = rows.iter().map(|r| r.get::<String, _>("name")).collect();
        let additions: [(&str, &str); 14] = [
            (
                "models",
                "ALTER TABLE invocation_records ADD COLUMN models TEXT",
            ),
            (
                "usage_by_model",
                "ALTER TABLE invocation_records ADD COLUMN usage_by_model TEXT",
            ),
            (
                "depth",
                "ALTER TABLE invocation_records ADD COLUMN depth TEXT",
            ),
            // 028: the caller's effort override. Nullable like the rest — a
            // row written before this column had no override to record.
            (
                "effort",
                "ALTER TABLE invocation_records ADD COLUMN effort TEXT",
            ),
            (
                "passes",
                "ALTER TABLE invocation_records ADD COLUMN passes INTEGER",
            ),
            // 059: the research run's Exa cost; nullable like the rest.
            (
                "search_cost_usd",
                "ALTER TABLE invocation_records ADD COLUMN search_cost_usd REAL",
            ),
            // 060: what cost_usd rests on (price table or the CLI's figure).
            (
                "cost_basis",
                "ALTER TABLE invocation_records ADD COLUMN cost_basis TEXT",
            ),
            // 061: research's page counts.
            (
                "pages_fetched",
                "ALTER TABLE invocation_records ADD COLUMN pages_fetched INTEGER",
            ),
            (
                "pages_kept",
                "ALTER TABLE invocation_records ADD COLUMN pages_kept INTEGER",
            ),
            // 074: label-pass usage, kept apart from the research totals.
            (
                "label_input_tokens",
                "ALTER TABLE invocation_records ADD COLUMN label_input_tokens INTEGER",
            ),
            (
                "label_output_tokens",
                "ALTER TABLE invocation_records ADD COLUMN label_output_tokens INTEGER",
            ),
            (
                "label_cost_usd",
                "ALTER TABLE invocation_records ADD COLUMN label_cost_usd REAL",
            ),
            // Text hooks added to `claude_cli` calls; figures only.
            (
                "outside_text_calls",
                "ALTER TABLE invocation_records ADD COLUMN outside_text_calls INTEGER",
            ),
            (
                "outside_text_chars",
                "ALTER TABLE invocation_records ADD COLUMN outside_text_chars INTEGER",
            ),
        ];
        for (column, ddl) in additions {
            if !existing.iter().any(|c| c == column) {
                sqlx::query(ddl)
                    .execute(pool)
                    .await
                    .map_err(|e| AppError::Storage(format!("migration ({column}) failed: {e}")))?;
            }
        }
        Ok(())
    }

    /// Every consolidation record, newest first (test/audit surface).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    pub async fn list_consolidations(&self) -> Result<Vec<ConsolidationRecord>, AppError> {
        let rows = sqlx::query(
            "SELECT id, session_id, action, source_id, target_id, basis, created_at
             FROM consolidation_records ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("consolidation read failed: {e}")))?;

        rows.into_iter()
            .map(|row| {
                let action_text: String = row.get("action");
                let action = ConsolidationAction::parse(&action_text).ok_or_else(|| {
                    AppError::Storage(format!("unknown consolidation action: {action_text}"))
                })?;
                let created_text: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_text)
                    .map_err(|e| AppError::Storage(format!("bad created_at: {e}")))?
                    .with_timezone(&Utc);
                Ok(ConsolidationRecord {
                    id: row.get("id"),
                    session_id: row.get("session_id"),
                    action,
                    source_id: row.get("source_id"),
                    target_id: row.get("target_id"),
                    basis: row.get("basis"),
                    created_at,
                })
            })
            .collect()
    }

    /// Every push evaluation record, newest first (test/audit surface).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    pub async fn list_pushes(&self) -> Result<Vec<PushRecord>, AppError> {
        let rows = sqlx::query(
            "SELECT id, session_id, surfaced_ids, latency_ms, fail_open,
                    input_tokens, created_at
             FROM push_records ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("push read failed: {e}")))?;

        rows.into_iter()
            .map(|row| {
                let surfaced_text: String = row.get("surfaced_ids");
                let surfaced_ids: Vec<String> = serde_json::from_str(&surfaced_text)
                    .map_err(|e| AppError::Storage(format!("surfaced_ids corrupt: {e}")))?;
                let created_text: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_text)
                    .map_err(|e| AppError::Storage(format!("bad created_at: {e}")))?
                    .with_timezone(&Utc);
                let latency: i64 = row.get("latency_ms");
                let latency_ms = u64::try_from(latency).map_err(|_| {
                    AppError::Storage(format!("negative latency_ms in store: {latency}"))
                })?;
                let tokens: i64 = row.get("input_tokens");
                let input_tokens = u64::try_from(tokens).map_err(|_| {
                    AppError::Storage(format!("negative input_tokens in store: {tokens}"))
                })?;
                let fail_open: i64 = row.get("fail_open");
                Ok(PushRecord {
                    id: row.get("id"),
                    session_id: row.get("session_id"),
                    surfaced_ids,
                    latency_ms,
                    fail_open: fail_open != 0,
                    input_tokens,
                    created_at,
                })
            })
            .collect()
    }

    /// Read back all checkpoint records, newest first. Implementation-level
    /// inspection surface (tests, operators, the acceptance harness — SC-005
    /// rates are plain SQL over this table).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Storage`] on read failure or a contract-violating
    /// row.
    pub async fn list_checkpoints(&self) -> Result<Vec<CheckpointRecord>, AppError> {
        let rows = sqlx::query(
            "SELECT id, session_id, boundary, signals_evaluated, signals_fired,
                    delivered_keys, review_ran, verdict, suppressed, fail_open,
                    latency_ms, cost_usd, created_at, jev_cost_usd, review_skipped_by
             FROM checkpoint_records ORDER BY created_at DESC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("checkpoint read failed: {e}")))?;

        rows.into_iter()
            .map(|row| {
                let boundary_text: String = row.get("boundary");
                let boundary = Boundary::parse(&boundary_text).ok_or_else(|| {
                    AppError::Storage(format!("unknown boundary in store: {boundary_text}"))
                })?;
                let verdict_text: String = row.get("verdict");
                let verdict = match verdict_text.as_str() {
                    "silence" => Verdict::Silence,
                    "flag" => Verdict::Flag,
                    "hold" => Verdict::Hold,
                    other => {
                        return Err(AppError::Storage(format!(
                            "unknown verdict in store: {other}"
                        )))
                    }
                };
                let evaluated_text: String = row.get("signals_evaluated");
                let evaluated_names: Vec<String> = serde_json::from_str(&evaluated_text)
                    .map_err(|e| AppError::Storage(format!("signals_evaluated corrupt: {e}")))?;
                let signals_evaluated = evaluated_names
                    .iter()
                    .map(|name| {
                        serde_json::from_value::<SignalKind>(serde_json::Value::String(
                            name.clone(),
                        ))
                        .map_err(|_| {
                            AppError::Storage(format!("unknown signal kind in store: {name}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let fired_text: String = row.get("signals_fired");
                let signals_fired: Vec<Signal> = serde_json::from_str(&fired_text)
                    .map_err(|e| AppError::Storage(format!("signals_fired corrupt: {e}")))?;
                let delivered_text: String = row.get("delivered_keys");
                let delivered_keys: Vec<String> = serde_json::from_str(&delivered_text)
                    .map_err(|e| AppError::Storage(format!("delivered_keys corrupt: {e}")))?;
                let created_text: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_text)
                    .map_err(|e| AppError::Storage(format!("bad created_at: {e}")))?
                    .with_timezone(&Utc);
                let latency: i64 = row.get("latency_ms");
                let latency_ms = u64::try_from(latency).map_err(|_| {
                    AppError::Storage(format!("negative latency_ms in store: {latency}"))
                })?;
                let review_ran: i64 = row.get("review_ran");
                let suppressed: i64 = row.get("suppressed");
                let fail_open: i64 = row.get("fail_open");
                Ok(CheckpointRecord {
                    id: row.get("id"),
                    session_id: row.get("session_id"),
                    boundary,
                    signals_evaluated,
                    signals_fired,
                    delivered_keys,
                    review_ran: review_ran != 0,
                    verdict,
                    suppressed: suppressed != 0,
                    fail_open: fail_open != 0,
                    latency_ms,
                    cost_usd: row.get("cost_usd"),
                    jev_cost_usd: row.get::<Option<f64>, _>("jev_cost_usd"),
                    review_skipped_by: row
                        .get::<Option<String>, _>("review_skipped_by")
                        .map(|v| {
                            ReviewSkippedBy::parse(&v).ok_or_else(|| {
                                AppError::Storage(format!("unknown review_skipped_by '{v}'"))
                            })
                        })
                        .transpose()?,
                    created_at,
                })
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl Storage for SqliteStorage {
    async fn save_session(&self, id: &str, data: &Value) -> Result<(), AppError> {
        sqlx::query("INSERT INTO sessions (id, data) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET data = excluded.data")
            .bind(id)
            .bind(data.to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| AppError::Storage(format!("session write failed: {e}")))?;
        Ok(())
    }

    async fn load_session(&self, id: &str) -> Result<Option<Value>, AppError> {
        let row = sqlx::query("SELECT data FROM sessions WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| AppError::Storage(format!("session read failed: {e}")))?;
        row.map(|r| {
            let text: String = r.get("data");
            serde_json::from_str(&text)
                .map_err(|e| AppError::Storage(format!("session blob corrupt: {e}")))
        })
        .transpose()
    }

    async fn save_memory(&self, memory: &Memory) -> Result<(), AppError> {
        let tags = serde_json::to_string(&memory.tags)
            .map_err(|e| AppError::Storage(format!("tags serialization: {e}")))?;
        sqlx::query(
            "INSERT INTO memories
                (id, content, kind, origin, external, trust, tags,
                 embedding, embedding_model, created_at, status,
                 replaced_by, last_reinforced_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&memory.id)
        .bind(&memory.content)
        .bind(memory.kind.as_str())
        .bind(&memory.origin)
        .bind(i64::from(memory.external))
        .bind(memory.trust.as_str())
        .bind(tags)
        .bind(embedding_to_blob(&memory.embedding))
        .bind(&memory.embedding_model)
        .bind(memory.created_at.to_rfc3339())
        .bind(memory.status.as_str())
        .bind(&memory.replaced_by)
        .bind(memory.last_reinforced_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("memory write failed: {e}")))?;
        Ok(())
    }

    async fn load_memories(&self) -> Result<Vec<Memory>, AppError> {
        let rows = sqlx::query(
            "SELECT id, content, kind, origin, external, trust, tags,
                    embedding, embedding_model, created_at, status,
                    replaced_by, last_reinforced_at
             FROM memories",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("memory read failed: {e}")))?;

        rows.into_iter()
            .map(|row| {
                let id: String = row.get("id");
                // A misaligned BLOB is the same class of contract violation as
                // an unknown enum — loud, never silently truncated.
                let blob: &[u8] = row.get("embedding");
                if !blob.len().is_multiple_of(4) {
                    return Err(AppError::Storage(format!(
                        "embedding blob length {} is not a multiple of 4 for memory {id}",
                        blob.len()
                    )));
                }
                let kind_text: String = row.get("kind");
                let kind = Kind::parse(&kind_text).ok_or_else(|| {
                    AppError::Storage(format!("unknown memory kind in store: {kind_text}"))
                })?;
                let trust_text: String = row.get("trust");
                let trust = Trust::parse(&trust_text).ok_or_else(|| {
                    AppError::Storage(format!("unknown trust in store: {trust_text}"))
                })?;
                let tags_text: String = row.get("tags");
                let tags: Vec<String> = serde_json::from_str(&tags_text)
                    .map_err(|e| AppError::Storage(format!("tags corrupt: {e}")))?;
                let created_text: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_text)
                    .map_err(|e| AppError::Storage(format!("bad created_at: {e}")))?
                    .with_timezone(&Utc);
                let external: i64 = row.get("external");
                let status_text: String = row.get("status");
                let status = Status::parse(&status_text).ok_or_else(|| {
                    AppError::Storage(format!("unknown status in store: {status_text}"))
                })?;
                let reinforced_text: String = row.get("last_reinforced_at");
                let last_reinforced_at = DateTime::parse_from_rfc3339(&reinforced_text)
                    .map_err(|e| AppError::Storage(format!("bad last_reinforced_at: {e}")))?
                    .with_timezone(&Utc);
                Ok(Memory {
                    id,
                    content: row.get("content"),
                    kind,
                    origin: row.get("origin"),
                    external: external != 0,
                    trust,
                    tags,
                    embedding: embedding_from_blob(blob),
                    embedding_model: row.get("embedding_model"),
                    created_at,
                    status,
                    replaced_by: row.get("replaced_by"),
                    last_reinforced_at,
                })
            })
            .collect()
    }

    async fn delete_memory(&self, id: &str) -> Result<bool, AppError> {
        let result = sqlx::query("DELETE FROM memories WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| AppError::Storage(format!("memory delete failed: {e}")))?;
        Ok(result.rows_affected() > 0)
    }

    async fn record_jev(&self, records: &[super::jev::JevRecord]) -> Result<(), AppError> {
        super::jev::insert(&self.pool, records).await
    }

    async fn update_jev_label(
        &self,
        id: &str,
        update: &super::jev::JevLabelUpdate,
    ) -> Result<(), AppError> {
        super::jev::update_label(&self.pool, id, update).await
    }

    async fn set_checkpoint_jev_cost(
        &self,
        eval_id: &str,
        jev_cost_usd: f64,
    ) -> Result<(), AppError> {
        sqlx::query("UPDATE checkpoint_records SET jev_cost_usd = ? WHERE id = ?")
            .bind(jev_cost_usd)
            .bind(eval_id)
            .execute(&self.pool)
            .await
            .map_err(|e| AppError::Storage(format!("checkpoint jev_cost_usd update: {e}")))?;
        Ok(())
    }

    async fn add_checkpoint_jev_cost(
        &self,
        eval_id: &str,
        jev_cost_usd: f64,
    ) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE checkpoint_records SET jev_cost_usd = COALESCE(jev_cost_usd, 0) + ? \
             WHERE id = ?",
        )
        .bind(jev_cost_usd)
        .bind(eval_id)
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("checkpoint jev_cost_usd addition: {e}")))?;
        Ok(())
    }

    async fn turn_signal_yes_kinds_since(
        &self,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<String>, AppError> {
        super::jev::turn_signal_yes_kinds_since(&self.pool, session_id, since).await
    }

    async fn turn_signal_delivered_kinds_since(
        &self,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<String>, AppError> {
        super::jev::turn_signal_delivered_kinds_since(&self.pool, session_id, since).await
    }

    async fn mark_jev_applied(&self, ids: &[String]) -> Result<(), AppError> {
        super::jev::mark_applied(&self.pool, ids).await
    }

    async fn last_turn_note_only(&self, session_id: &str) -> Result<bool, AppError> {
        super::jev::last_turn_note_only(&self.pool, session_id).await
    }

    async fn record_jev_revert(
        &self,
        revert: &super::jev_revert::JevRevert,
    ) -> Result<(), AppError> {
        super::jev_revert::insert(&self.pool, revert).await
    }

    async fn jev_revert_for(
        &self,
        key: &super::jev_revert::JevKey,
    ) -> Result<Option<super::jev_revert::JevRevert>, AppError> {
        super::jev_revert::find(&self.pool, key).await
    }

    async fn turn_drift_window(
        &self,
        key: &super::jev_revert::JevKey,
        limit: u32,
    ) -> Result<Vec<super::jev::StoredSkipDecision>, AppError> {
        super::jev_revert::drift_window(&self.pool, key, limit).await
    }

    async fn claim_drift_window(
        &self,
        key: &super::jev_confirm_look::ConfirmKey,
        limit: u32,
    ) -> Result<Vec<super::jev::StoredSkipDecision>, AppError> {
        super::jev_revert::claims_drift_window(&self.pool, key, limit).await
    }

    async fn record_claim_revert(
        &self,
        revert: &super::jev_claim_revert::ClaimRevert,
    ) -> Result<(), AppError> {
        super::jev_claim_revert::insert(&self.pool, revert).await
    }

    async fn claim_revert_for(
        &self,
        key: &super::jev_claim_revert::ClaimRevertKey,
    ) -> Result<Option<super::jev_claim_revert::ClaimRevert>, AppError> {
        super::jev_claim_revert::find(&self.pool, key).await
    }

    async fn confirm_look_for(
        &self,
        key: &super::jev_confirm_look::LookKey,
    ) -> Result<Option<super::jev_confirm_look::JevConfirmLook>, AppError> {
        super::jev_confirm_look::find(&self.pool, key).await
    }

    async fn record_signal_revert(
        &self,
        revert: &super::jev_signal_revert::SignalRevert,
    ) -> Result<(), AppError> {
        super::jev_signal_revert::insert(&self.pool, revert).await
    }

    async fn signal_revert_for(
        &self,
        key: &super::jev_signal_revert::SignalKey,
    ) -> Result<Option<super::jev_signal_revert::SignalRevert>, AppError> {
        super::jev_signal_revert::find(&self.pool, key).await
    }

    async fn signal_drift_window(
        &self,
        key: &super::jev_signal_revert::SignalKey,
        label_source: &str,
        limit: u32,
    ) -> Result<Vec<bool>, AppError> {
        super::jev_signal_revert::drift_window(&self.pool, key, label_source, limit).await
    }

    async fn record_checkpoint(&self, record: &CheckpointRecord) -> Result<(), AppError> {
        let signals_evaluated: Vec<&str> = record
            .signals_evaluated
            .iter()
            .map(|k| k.as_str())
            .collect();
        let evaluated = serde_json::to_string(&signals_evaluated)
            .map_err(|e| AppError::Storage(format!("signals_evaluated serialization: {e}")))?;
        let fired = serde_json::to_string(&record.signals_fired)
            .map_err(|e| AppError::Storage(format!("signals_fired serialization: {e}")))?;
        #[allow(clippy::cast_possible_wrap)] // latency far below i64::MAX
        sqlx::query(
            "INSERT INTO checkpoint_records
                (id, session_id, boundary, signals_evaluated, signals_fired,
                 delivered_keys, review_ran, verdict, suppressed, fail_open,
                 latency_ms, cost_usd, created_at, jev_cost_usd, review_skipped_by)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&record.session_id)
        .bind(record.boundary.as_str())
        .bind(evaluated)
        .bind(fired)
        .bind(
            serde_json::to_string(&record.delivered_keys)
                .map_err(|e| AppError::Storage(format!("delivered_keys serialization: {e}")))?,
        )
        .bind(i64::from(record.review_ran))
        .bind(record.verdict.as_str())
        .bind(i64::from(record.suppressed))
        .bind(i64::from(record.fail_open))
        .bind(record.latency_ms as i64)
        .bind(record.cost_usd)
        .bind(record.created_at.to_rfc3339())
        .bind(record.jev_cost_usd)
        .bind(record.review_skipped_by.map(ReviewSkippedBy::as_str))
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("checkpoint record write failed: {e}")))?;
        Ok(())
    }

    async fn delivered_signal_keys_since(
        &self,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<String>, AppError> {
        let rows = sqlx::query(
            "SELECT delivered_keys FROM checkpoint_records
             WHERE session_id = ? AND created_at >= ?",
        )
        .bind(session_id)
        .bind(since.to_rfc3339())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("cooldown read failed: {e}")))?;

        let mut keys = Vec::new();
        for row in rows {
            let delivered_text: String = row.get("delivered_keys");
            let delivered: Vec<String> = serde_json::from_str(&delivered_text)
                .map_err(|e| AppError::Storage(format!("delivered_keys corrupt: {e}")))?;
            keys.extend(delivered);
        }
        Ok(keys)
    }

    async fn record_push(&self, record: &PushRecord) -> Result<(), AppError> {
        let surfaced = serde_json::to_string(&record.surfaced_ids)
            .map_err(|e| AppError::Storage(format!("surfaced_ids serialization: {e}")))?;
        #[allow(clippy::cast_possible_wrap)] // latency/token counts far below i64::MAX
        sqlx::query(
            "INSERT INTO push_records
                (id, session_id, surfaced_ids, latency_ms, fail_open,
                 input_tokens, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&record.session_id)
        .bind(surfaced)
        .bind(record.latency_ms as i64)
        .bind(i64::from(record.fail_open))
        .bind(record.input_tokens as i64)
        .bind(record.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("push record write failed: {e}")))?;
        Ok(())
    }

    async fn pushed_memory_ids(&self, session_id: &str) -> Result<Vec<String>, AppError> {
        let rows = sqlx::query("SELECT surfaced_ids FROM push_records WHERE session_id = ?")
            .bind(session_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| AppError::Storage(format!("push suppression read failed: {e}")))?;

        let mut ids = Vec::new();
        for row in rows {
            let surfaced_text: String = row.get("surfaced_ids");
            let surfaced: Vec<String> = serde_json::from_str(&surfaced_text)
                .map_err(|e| AppError::Storage(format!("surfaced_ids corrupt: {e}")))?;
            ids.extend(surfaced);
        }
        Ok(ids)
    }

    async fn record_consolidation(&self, record: &ConsolidationRecord) -> Result<(), AppError> {
        sqlx::query(
            "INSERT INTO consolidation_records
                (id, session_id, action, source_id, target_id, basis, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&record.session_id)
        .bind(record.action.as_str())
        .bind(&record.source_id)
        .bind(&record.target_id)
        .bind(&record.basis)
        .bind(record.created_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("consolidation record write failed: {e}")))?;
        Ok(())
    }

    async fn captures_in_session(&self, session_id: &str) -> Result<u32, AppError> {
        let row = sqlx::query(
            "SELECT COUNT(*) AS n FROM consolidation_records
             WHERE session_id = ? AND action = 'capture_proposed'",
        )
        .bind(session_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("capture count read failed: {e}")))?;
        let n: i64 = row.get("n");
        u32::try_from(n).map_err(|_| AppError::Storage(format!("negative capture count: {n}")))
    }

    async fn update_memory_status(
        &self,
        id: &str,
        status: Status,
        replaced_by: Option<String>,
    ) -> Result<(), AppError> {
        // Status columns ONLY — content columns are never written after
        // admission (017 FR-010).
        sqlx::query("UPDATE memories SET status = ?, replaced_by = ? WHERE id = ?")
            .bind(status.as_str())
            .bind(replaced_by)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| AppError::Storage(format!("memory status update failed: {e}")))?;
        Ok(())
    }

    async fn touch_reinforcement(
        &self,
        ids: &[String],
        now: DateTime<Utc>,
    ) -> Result<(), AppError> {
        for id in ids {
            sqlx::query("UPDATE memories SET last_reinforced_at = ? WHERE id = ?")
                .bind(now.to_rfc3339())
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(|e| AppError::Storage(format!("reinforcement update failed: {e}")))?;
        }
        Ok(())
    }

    async fn record_call_text(&self, text: &InvocationText) -> Result<(), AppError> {
        super::invocation_texts::insert(&self.pool, text).await
    }

    async fn record_invocation(&self, record: &InvocationRecord) -> Result<(), AppError> {
        #[allow(clippy::cast_possible_wrap)] // token/latency counts are far below i64::MAX
        sqlx::query(
            "INSERT INTO invocation_records
                (id, session_id, tool, model, input_tokens, output_tokens,
                 cost_usd, latency_ms, outcome, created_at,
                 models, usage_by_model, depth, effort, passes, search_cost_usd,
                 cost_basis, pages_fetched, pages_kept, jev_cost_usd,
                 label_input_tokens, label_output_tokens, label_cost_usd,
                 outside_text_calls, outside_text_chars)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&record.session_id)
        .bind(&record.tool)
        .bind(&record.model)
        .bind(record.input_tokens as i64)
        .bind(record.output_tokens as i64)
        .bind(record.cost_usd)
        .bind(record.latency_ms as i64)
        .bind(record.outcome.as_str())
        .bind(record.created_at.to_rfc3339())
        .bind(encode_models(&record.models))
        .bind(encode_usage_by_model(&record.usage_by_model))
        .bind(record.depth.clone())
        .bind(record.effort.clone())
        .bind(record.passes.map(i64::from))
        .bind(record.search_cost_usd)
        .bind(record.cost_basis.map(crate::telemetry::CostBasis::as_str))
        .bind(record.pages_fetched.map(i64::from))
        .bind(record.pages_kept.map(i64::from))
        .bind(record.jev_cost_usd)
        .bind(
            record
                .label_input_tokens
                .and_then(|n| i64::try_from(n).ok()),
        )
        .bind(
            record
                .label_output_tokens
                .and_then(|n| i64::try_from(n).ok()),
        )
        .bind(record.label_cost_usd)
        .bind(record.outside_text_calls.map(i64::from))
        .bind(
            record
                .outside_text_chars
                .and_then(|n| i64::try_from(n).ok()),
        )
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::Storage(format!("record write failed: {e}")))?;
        Ok(())
    }
}

/// f32 slice → little-endian BLOB (bit-exact round trip; spike S1).
fn embedding_to_blob(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// Little-endian BLOB → f32 vector. Callers must reject misaligned blobs
/// first (`load_memories` does, loudly, with the row id).
fn embedding_from_blob(blob: &[u8]) -> Vec<f32> {
    // `as_chunks` over `chunks_exact` (clippy 1.98): the chunk size is a
    // constant and the ignored tail is identical — callers must reject
    // misaligned blobs first (see the doc comment).
    blob.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

/// 018 D4: `models` as a JSON array of ids.
fn encode_models(models: &[String]) -> Option<String> {
    serde_json::to_string(models).ok()
}

/// 018 D4: `usage_by_model` as a JSON array of per-model rows. `pricing_known`
/// is stored alongside each entry so an operator reading history can tell a
/// looked-up price from the conservative fallback without re-deriving it from
/// a price table that may since have changed.
fn encode_usage_by_model(usage: &ModelUsage) -> Option<String> {
    let rows: Vec<serde_json::Value> = usage
        .iter()
        .map(|(model, u)| {
            serde_json::json!({
                "model": model,
                "input_tokens": u.input_tokens,
                "output_tokens": u.output_tokens,
                "pricing_known": crate::telemetry::pricing_known(model),
            })
        })
        .collect();
    serde_json::to_string(&rows).ok()
}

/// Rebuild per-model usage from storage. A pre-018 row (NULL) reads back as
/// the single-model record it was, from the `model` column and the summed
/// token counts — no backfill, no invented history.
fn decode_usage_by_model(
    json: Option<&str>,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
) -> ModelUsage {
    let Some(json) = json else {
        return ModelUsage::single(model, input_tokens, output_tokens);
    };
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return ModelUsage::single(model, input_tokens, output_tokens);
    };
    let mut usage = ModelUsage::default();
    for row in rows {
        if let Some(id) = row.get("model").and_then(serde_json::Value::as_str) {
            usage.add(
                id,
                row.get("input_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                row.get("output_tokens")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
            );
        }
    }
    if usage.is_empty() {
        return ModelUsage::single(model, input_tokens, output_tokens);
    }
    usage
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(outcome: Outcome) -> InvocationRecord {
        InvocationRecord {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: "session-1".into(),
            tool: "verify".into(),
            model: "claude-opus-4-8".into(),
            input_tokens: 300,
            output_tokens: 30,
            cost_usd: 0.00225,
            models: vec!["claude-opus-4-8".into()],
            usage_by_model: ModelUsage::single("claude-opus-4-8", 300, 30),
            cost_estimated: false,
            depth: None,
            effort: None,
            passes: None,
            search_cost_usd: None,
            jev_cost_usd: None,
            label_input_tokens: None,
            label_output_tokens: None,
            label_cost_usd: None,
            cost_basis: Some(crate::telemetry::CostBasis::PriceTable),
            pages_fetched: None,
            pages_kept: None,
            outside_text_calls: None,
            outside_text_chars: None,
            latency_ms: 1200,
            outcome,
            created_at: DateTime::parse_from_rfc3339("2026-06-11T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[tokio::test]
    async fn migration_is_idempotent() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        // Re-running the migration on a live store must not fail or wipe data.
        storage
            .record_invocation(&sample(Outcome::Success))
            .await
            .unwrap();
        sqlx::raw_sql(MIGRATION)
            .execute(&storage.pool)
            .await
            .unwrap();
        assert_eq!(storage.list_invocations().await.unwrap().len(), 1);
    }

    // 068 T005: a jev_records table written before 068 gains
    // `cooldown_suppressed`, and re-running the migration changes nothing.
    #[tokio::test]
    async fn jev_records_gain_cooldown_suppressed_when_missing() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        sqlx::raw_sql("DROP TABLE jev_records; CREATE TABLE jev_records (id TEXT PRIMARY KEY);")
            .execute(&storage.pool)
            .await
            .unwrap();
        SqliteStorage::migrate_cooldown_column(&storage.pool)
            .await
            .unwrap();
        SqliteStorage::migrate_cooldown_column(&storage.pool)
            .await
            .unwrap();
        let has = sqlx::query("PRAGMA table_info(jev_records)")
            .fetch_all(&storage.pool)
            .await
            .unwrap()
            .iter()
            .any(|row| row.get::<String, _>("name") == "cooldown_suppressed");
        assert!(has);
    }

    // 071 T001 (research R3): a jev_records table written before 071 gains
    // `skip_decision`, and re-running the migration changes nothing.
    #[tokio::test]
    async fn an_old_jev_records_table_gains_skip_decision_on_open() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        sqlx::raw_sql("DROP TABLE jev_records; CREATE TABLE jev_records (id TEXT PRIMARY KEY);")
            .execute(&storage.pool)
            .await
            .unwrap();
        SqliteStorage::migrate_skip_decision_column(&storage.pool)
            .await
            .unwrap();
        SqliteStorage::migrate_skip_decision_column(&storage.pool)
            .await
            .unwrap();
        let has = sqlx::query("PRAGMA table_info(jev_records)")
            .fetch_all(&storage.pool)
            .await
            .unwrap()
            .iter()
            .any(|row| row.get::<String, _>("name") == "skip_decision");
        assert!(has);
    }

    // 067: a jev_records table written before 067 gains `label_cost_usd`,
    // and re-running the migration changes nothing.
    #[tokio::test]
    async fn jev_records_gain_label_cost_usd_when_missing() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        sqlx::raw_sql("DROP TABLE jev_records; CREATE TABLE jev_records (id TEXT PRIMARY KEY);")
            .execute(&storage.pool)
            .await
            .unwrap();
        SqliteStorage::migrate_label_cost_column(&storage.pool)
            .await
            .unwrap();
        SqliteStorage::migrate_label_cost_column(&storage.pool)
            .await
            .unwrap();
        let has = sqlx::query("PRAGMA table_info(jev_records)")
            .fetch_all(&storage.pool)
            .await
            .unwrap()
            .iter()
            .any(|row| row.get::<String, _>("name") == "label_cost_usd");
        assert!(has);
    }

    // 064 T015: the Jev cost round-trips on both record types; absent reads None.
    #[tokio::test]
    async fn jev_cost_round_trips_on_invocation_and_checkpoint_records() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        for (id, cost) in [("with", Some(0.000_04)), ("without", None)] {
            storage
                .record_invocation(&InvocationRecord {
                    id: id.to_string(),
                    jev_cost_usd: cost,
                    ..sample(Outcome::Success)
                })
                .await
                .unwrap();
        }
        let records = storage.list_invocations().await.unwrap();
        let cost = |id: &str| records.iter().find(|r| r.id == id).unwrap().jev_cost_usd;
        assert_eq!(cost("with"), Some(0.000_04));
        assert_eq!(cost("without"), None);

        let checkpoint = CheckpointRecord {
            jev_cost_usd: Some(0.000_02),
            ..sample_checkpoint("c-jev", "2026-11-24T12:00:00Z", Verdict::Silence, false)
        };
        storage.record_checkpoint(&checkpoint).await.unwrap();
        assert_eq!(storage.list_checkpoints().await.unwrap(), vec![checkpoint]);
    }

    // 066 T011: a database from before 066 gains review_skipped_by on
    // checkpoint_records on open.
    #[tokio::test]
    async fn a_pre_066_database_gains_review_skipped_by() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre066.db").to_string_lossy().to_string();
        {
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
                        .unwrap()
                        .create_if_missing(true),
                )
                .await
                .unwrap();
            sqlx::raw_sql(
                "CREATE TABLE checkpoint_records (
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, boundary TEXT NOT NULL,
                    signals_evaluated TEXT NOT NULL, signals_fired TEXT NOT NULL,
                    delivered_keys TEXT NOT NULL, review_ran INTEGER NOT NULL,
                    verdict TEXT NOT NULL, suppressed INTEGER NOT NULL,
                    fail_open INTEGER NOT NULL, latency_ms INTEGER NOT NULL,
                    cost_usd REAL NOT NULL, created_at TEXT NOT NULL,
                    jev_cost_usd REAL
                );",
            )
            .execute(&pool)
            .await
            .unwrap();
            pool.close().await;
        }
        let storage = SqliteStorage::connect(&path).await.unwrap();
        let names = |rows: Vec<sqlx::sqlite::SqliteRow>| -> Vec<String> {
            rows.iter()
                .map(|row| row.get::<String, _>("name"))
                .collect()
        };
        let checkpoint = sqlx::query("PRAGMA table_info(checkpoint_records)")
            .fetch_all(&storage.pool)
            .await
            .unwrap();
        assert!(names(checkpoint).contains(&"review_skipped_by".to_string()));
        // Reopening runs the migration again without error.
        drop(storage);
        SqliteStorage::connect(&path).await.unwrap();
    }

    // 064 T015/T016: a database from before 064 gains jev_cost_usd on open
    // and accepts both record types.
    #[tokio::test]
    async fn a_pre_064_database_gains_jev_cost_columns_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre064.db").to_string_lossy().to_string();
        {
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
                        .unwrap()
                        .create_if_missing(true),
                )
                .await
                .unwrap();
            sqlx::raw_sql(
                "CREATE TABLE invocation_records (
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, tool TEXT NOT NULL,
                    model TEXT NOT NULL, input_tokens INTEGER NOT NULL,
                    output_tokens INTEGER NOT NULL, cost_usd REAL NOT NULL,
                    latency_ms INTEGER NOT NULL, outcome TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                CREATE TABLE checkpoint_records (
                    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, boundary TEXT NOT NULL,
                    signals_evaluated TEXT NOT NULL, signals_fired TEXT NOT NULL,
                    delivered_keys TEXT NOT NULL, review_ran INTEGER NOT NULL,
                    verdict TEXT NOT NULL, suppressed INTEGER NOT NULL,
                    fail_open INTEGER NOT NULL, latency_ms INTEGER NOT NULL,
                    cost_usd REAL NOT NULL, created_at TEXT NOT NULL
                );",
            )
            .execute(&pool)
            .await
            .unwrap();
            pool.close().await;
        }
        let storage = SqliteStorage::connect(&path).await.unwrap();
        storage
            .record_invocation(&InvocationRecord {
                id: "inv".to_string(),
                jev_cost_usd: Some(0.000_04),
                ..sample(Outcome::Success)
            })
            .await
            .unwrap();
        let checkpoint = CheckpointRecord {
            jev_cost_usd: Some(0.000_02),
            ..sample_checkpoint("cp", "2026-11-24T12:00:00Z", Verdict::Silence, false)
        };
        storage.record_checkpoint(&checkpoint).await.unwrap();
        assert_eq!(
            storage.list_invocations().await.unwrap()[0].jev_cost_usd,
            Some(0.000_04)
        );
        assert_eq!(storage.list_checkpoints().await.unwrap(), vec![checkpoint]);
    }

    // 059 T015: the Exa cost written is the cost read; a row without one —
    // another tool, or one written before the column — reads back as None.
    #[tokio::test]
    async fn search_cost_round_trips_and_old_rows_read_none() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let research = InvocationRecord {
            id: "r-research".to_string(),
            tool: "research".to_string(),
            search_cost_usd: Some(0.019),
            cost_basis: Some(crate::telemetry::CostBasis::PriceTable),
            pages_fetched: None,
            pages_kept: None,
            ..sample(Outcome::Success)
        };
        storage.record_invocation(&research).await.unwrap();
        storage
            .record_invocation(&InvocationRecord {
                id: "r-verify".to_string(),
                ..sample(Outcome::Success)
            })
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO invocation_records
                (id, session_id, tool, model, input_tokens, output_tokens,
                 cost_usd, latency_ms, outcome, created_at)
             VALUES ('old', 's', 'research', 'claude-opus-4-8', 1, 1, 0.0, 1,
                     'success', '2026-06-11T12:00:00+00:00')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        SqliteStorage::migrate_invocation_columns(&storage.pool)
            .await
            .unwrap();

        let records = storage.list_invocations().await.unwrap();
        let cost = |id: &str| records.iter().find(|r| r.id == id).unwrap().search_cost_usd;
        assert_eq!(cost("r-research"), Some(0.019));
        assert_eq!(cost("r-verify"), None);
        assert_eq!(cost("old"), None);
    }

    // 061 T013: the page counts written are the counts read; other tools and
    // rows written before the columns read back as None.
    #[tokio::test]
    async fn page_counts_round_trip_and_old_rows_read_none() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let research = InvocationRecord {
            id: "r-research".to_string(),
            tool: "research".to_string(),
            pages_fetched: Some(25),
            pages_kept: Some(15),
            ..sample(Outcome::Success)
        };
        storage.record_invocation(&research).await.unwrap();
        storage
            .record_invocation(&InvocationRecord {
                id: "r-verify".to_string(),
                ..sample(Outcome::Success)
            })
            .await
            .unwrap();
        let records = storage.list_invocations().await.unwrap();
        let pages = |id: &str| {
            let r = records.iter().find(|r| r.id == id).unwrap();
            (r.pages_fetched, r.pages_kept)
        };
        assert_eq!(pages("r-research"), (Some(25), Some(15)));
        assert_eq!(pages("r-verify"), (None, None));
    }

    // 019: the tier written is the tier read. Paired with the NULL case above,
    // this is the whole contract of the column — present when the tool has a
    // tier, absent when it does not, never inferred either way.
    #[tokio::test]
    async fn invocation_depth_round_trips_and_is_absent_for_untiered_tools() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let tiered = InvocationRecord {
            id: "r-deep".to_string(),
            tool: "research".to_string(),
            depth: Some("deep".to_string()),
            ..sample(Outcome::Success)
        };
        let untiered = InvocationRecord {
            id: "r-verify".to_string(),
            ..sample(Outcome::Success)
        };
        storage.record_invocation(&tiered).await.unwrap();
        storage.record_invocation(&untiered).await.unwrap();

        let records = storage.list_invocations().await.unwrap();
        let by_id = |id: &str| {
            records
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.depth.clone())
                .unwrap()
        };
        assert_eq!(by_id("r-deep"), Some("deep".to_string()));
        assert_eq!(by_id("r-verify"), None);
    }

    // 028 T008 / FR-007a: NULL in `effort` means *no override was supplied*,
    // not "some default level". The distinction matters because the whole
    // point of the column is to explain spend that configuration cannot
    // predict — a NULL that could mean either would explain nothing. A row
    // written before the column reads back the same way, which is the truthful
    // answer for it: no override could have been supplied.
    #[tokio::test]
    async fn a_record_without_an_override_reads_back_as_no_override() {
        use crate::traits::clock::TimeProvider;

        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let clock = crate::traits::clock::SystemClock;
        let started = clock.now();

        let plain = InvocationRecord::create(
            &clock,
            "s",
            "verify",
            "claude-opus-4-8",
            &ModelUsage::default(),
            Outcome::Success,
            started,
        );
        let overridden = InvocationRecord::create(
            &clock,
            "s",
            "decide",
            "claude-opus-4-8",
            &ModelUsage::default(),
            Outcome::Success,
            started,
        )
        .with_effort(Some(crate::routing::Effort::Low));

        storage.record_invocation(&plain).await.unwrap();
        storage.record_invocation(&overridden).await.unwrap();

        let records = storage.list_invocations().await.unwrap();
        let effort_of = |tool: &str| {
            records
                .iter()
                .find(|r| r.tool == tool)
                .map(|r| r.effort.clone())
                .unwrap()
        };
        assert_eq!(effort_of("decide"), Some("low".to_string()));
        assert_eq!(
            effort_of("verify"),
            None,
            "no override must read back as None, never as a level"
        );

        // A row written before the 028 column exists reads back identically.
        sqlx::query(
            "INSERT INTO invocation_records
                (id, session_id, tool, model, input_tokens, output_tokens,
                 cost_usd, latency_ms, outcome, created_at)
             VALUES ('pre028', 's', 'unstick', 'claude-opus-4-8', 10, 5,
                     0.0, 5, 'success', '2026-06-11T12:00:00+00:00')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        let records = storage.list_invocations().await.unwrap();
        let old = records.iter().find(|r| r.id == "pre028").unwrap();
        assert_eq!(old.effort, None);
    }

    // T023 / 018 D4: the additive columns survive re-running the migration,
    // and a row written before them reads back as the single-model record it
    // was — no backfill, no invented history.
    #[tokio::test]
    async fn invocation_columns_migrate_idempotently_and_old_rows_still_read() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();

        // Simulate a pre-018 row: the columns exist (the migration ran at
        // connect) but carry NULL, exactly as a row written before it would.
        sqlx::query(
            "INSERT INTO invocation_records
                (id, session_id, tool, model, input_tokens, output_tokens,
                 cost_usd, latency_ms, outcome, created_at, models, usage_by_model)
             VALUES ('old', 's', 'verify', 'claude-opus-4-8', 300, 30,
                     0.00225, 1200, 'success', '2026-06-11T12:00:00+00:00', NULL, NULL)",
        )
        .execute(&storage.pool)
        .await
        .unwrap();

        // Re-running the migration must not fail or disturb the row.
        SqliteStorage::migrate_invocation_columns(&storage.pool)
            .await
            .unwrap();

        let records = storage.list_invocations().await.unwrap();
        let old = records.iter().find(|r| r.id == "old").unwrap();
        assert_eq!(old.models, vec!["claude-opus-4-8".to_string()]);
        assert_eq!(old.usage_by_model.totals(), (300, 30));
        assert_eq!(old.usage_by_model.dominant(), Some("claude-opus-4-8"));
        assert!(!old.cost_estimated);
        // 019: a row written before the depth column has no tier, and reads
        // back as None rather than a guessed default — an invented "standard"
        // here would be exactly the bad data that makes a budget re-tune wrong.
        assert_eq!(old.depth, None);

        // And a new multi-model row round-trips its per-model detail.
        let mut usage = ModelUsage::default();
        usage.add("claude-opus-5", 100, 20);
        usage.add("claude-haiku-4-5", 900, 80);
        let mut record = sample(Outcome::Success);
        record.id = "new".into();
        record.models = usage.models();
        record.cost_usd = usage.cost_usd();
        record.cost_estimated = usage.cost_estimated();
        record.usage_by_model = usage.clone();
        storage.record_invocation(&record).await.unwrap();

        let records = storage.list_invocations().await.unwrap();
        let new = records.iter().find(|r| r.id == "new").unwrap();
        assert_eq!(new.usage_by_model, usage);
        assert_eq!(
            new.models,
            vec!["claude-haiku-4-5".to_string(), "claude-opus-5".to_string()]
        );
    }

    #[tokio::test]
    async fn every_recordable_outcome_round_trips() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        // 057 review: every recordable outcome, from the generated list — the
        // hand-written one had fallen behind (no provider, search or
        // embedding outcomes). `config_error` never reaches a record.
        let outcomes: Vec<Outcome> = Outcome::ALL
            .iter()
            .copied()
            .filter(|o| *o != Outcome::ConfigError)
            .collect();
        for outcome in outcomes.iter().copied() {
            storage.record_invocation(&sample(outcome)).await.unwrap();
        }

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), outcomes.len());
        for outcome in outcomes {
            assert!(
                records.iter().any(|r| r.outcome == outcome),
                "{outcome:?} missing"
            );
        }
        // Field fidelity on one record.
        let any = &records[0];
        assert_eq!(any.tool, "verify");
        assert_eq!(any.input_tokens, 300);
        assert!((any.cost_usd - 0.00225).abs() < 1e-12);
    }

    #[tokio::test]
    async fn one_row_per_record_id() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let record = sample(Outcome::Success);
        storage.record_invocation(&record).await.unwrap();
        // Same id again violates the primary key — surfaced, not silent.
        let err = storage.record_invocation(&record).await.unwrap_err();
        assert!(matches!(err, AppError::Storage(_)));
        assert_eq!(storage.list_invocations().await.unwrap().len(), 1);
    }

    fn sample_memory(id: &str, trust: Trust) -> Memory {
        Memory {
            id: id.to_string(),
            content: format!("content for {id}"),
            kind: Kind::Lesson,
            origin: "test".into(),
            external: trust == Trust::Untrusted,
            trust,
            tags: vec!["alpha".into(), "beta".into()],
            embedding: vec![0.25, -1.5, 3.0e-7, 42.0],
            embedding_model: "voyage-4".into(),
            created_at: DateTime::parse_from_rfc3339("2026-06-11T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            status: crate::memory::Status::Active,
            replaced_by: None,
            last_reinforced_at: DateTime::parse_from_rfc3339("2026-06-11T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[tokio::test]
    async fn every_trust_value_round_trips_bit_exact() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let trusts = [Trust::FirstHand, Trust::Verified, Trust::Untrusted];
        for (i, trust) in trusts.into_iter().enumerate() {
            storage
                .save_memory(&sample_memory(&format!("m{i}"), trust))
                .await
                .unwrap();
        }

        let loaded = storage.load_memories().await.unwrap();
        assert_eq!(loaded.len(), trusts.len());
        for (i, trust) in trusts.into_iter().enumerate() {
            let expected = sample_memory(&format!("m{i}"), trust);
            let got = loaded.iter().find(|m| m.id == expected.id).unwrap();
            // Full struct fidelity including the bit-exact f32 embedding (spike S1).
            assert_eq!(got, &expected);
        }
    }

    #[tokio::test]
    async fn forget_deletes_by_id_and_reports_unknown() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        storage
            .save_memory(&sample_memory("keep", Trust::FirstHand))
            .await
            .unwrap();
        storage
            .save_memory(&sample_memory("drop", Trust::Untrusted))
            .await
            .unwrap();

        assert!(storage.delete_memory("drop").await.unwrap());
        assert!(!storage.delete_memory("drop").await.unwrap()); // already gone
        assert!(!storage.delete_memory("never-existed").await.unwrap());

        let remaining = storage.load_memories().await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "keep");
    }

    #[tokio::test]
    async fn migration_rerun_preserves_memories() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        storage
            .save_memory(&sample_memory("m", Trust::Verified))
            .await
            .unwrap();
        sqlx::raw_sql(MIGRATION)
            .execute(&storage.pool)
            .await
            .unwrap();
        assert_eq!(storage.load_memories().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn misaligned_embedding_blob_is_a_loud_error_not_a_truncation() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        sqlx::query(
            "INSERT INTO memories
                (id, content, kind, origin, external, trust, tags,
                 embedding, embedding_model, created_at)
             VALUES ('bad', 'c', 'fact', 'o', 0, 'first_hand', '[]',
                     ?, 'voyage-4', '2026-06-11T12:00:00+00:00')",
        )
        .bind(vec![0_u8; 5]) // not a multiple of 4
        .execute(&storage.pool)
        .await
        .unwrap();

        let err = storage.load_memories().await.unwrap_err();
        assert!(matches!(err, AppError::Storage(_)));
        assert!(
            err.to_string().contains("not a multiple of 4") && err.to_string().contains("bad"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn duplicate_memory_id_is_a_loud_error() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let memory = sample_memory("m", Trust::FirstHand);
        storage.save_memory(&memory).await.unwrap();
        let err = storage.save_memory(&memory).await.unwrap_err();
        assert!(matches!(err, AppError::Storage(_)));
    }

    fn sample_checkpoint(
        id: &str,
        at: &str,
        verdict: Verdict,
        suppressed: bool,
    ) -> CheckpointRecord {
        CheckpointRecord {
            id: id.to_string(),
            session_id: "cs1".into(),
            boundary: Boundary::Batch,
            signals_evaluated: vec![SignalKind::Repetition, SignalKind::RepeatedFailure],
            signals_fired: if verdict == Verdict::Silence && !suppressed {
                vec![]
            } else {
                vec![Signal::new(
                    SignalKind::Repetition,
                    "the action `bash cargo test` was invoked 4 times".into(),
                    "bash cargo test",
                )]
            },
            delivered_keys: if verdict == Verdict::Silence {
                vec![]
            } else {
                vec![
                    Signal::new(SignalKind::Repetition, String::new(), "bash cargo test")
                        .signal_key,
                ]
            },
            review_ran: false,
            verdict,
            suppressed,
            fail_open: false,
            latency_ms: 12,
            cost_usd: 0.0,
            jev_cost_usd: None,
            review_skipped_by: None,
            created_at: DateTime::parse_from_rfc3339(at)
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[tokio::test]
    async fn checkpoint_records_round_trip_with_full_fidelity() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let record = sample_checkpoint("c1", "2026-06-12T10:00:00Z", Verdict::Flag, false);
        storage.record_checkpoint(&record).await.unwrap();

        let loaded = storage.list_checkpoints().await.unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], record);
    }

    // 068 plan D7a: each turn-signal row's cost is added to the checkpoint's
    // Jev cost; a record with none starts from zero, one with a turn-review
    // cost keeps it.
    #[tokio::test]
    async fn checkpoint_jev_cost_additions_accumulate() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let empty = sample_checkpoint("c-none", "2026-06-12T10:00:00Z", Verdict::Silence, false);
        let mut reviewed =
            sample_checkpoint("c-review", "2026-06-12T10:00:00Z", Verdict::Silence, false);
        reviewed.jev_cost_usd = Some(0.5);
        storage.record_checkpoint(&empty).await.unwrap();
        storage.record_checkpoint(&reviewed).await.unwrap();
        for id in ["c-none", "c-review"] {
            storage.add_checkpoint_jev_cost(id, 0.25).await.unwrap();
            storage.add_checkpoint_jev_cost(id, 0.125).await.unwrap();
        }
        let loaded = storage.list_checkpoints().await.unwrap();
        let cost = |id: &str| loaded.iter().find(|r| r.id == id).unwrap().jev_cost_usd;
        assert_eq!(cost("c-none"), Some(0.375));
        assert_eq!(cost("c-review"), Some(0.875));
    }

    #[tokio::test]
    async fn cooldown_lookup_honors_the_window_edge_and_delivery_rules() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        // Delivered flag inside the window.
        storage
            .record_checkpoint(&sample_checkpoint(
                "inside",
                "2026-06-12T10:00:00Z",
                Verdict::Flag,
                false,
            ))
            .await
            .unwrap();
        // Delivered flag before the window.
        storage
            .record_checkpoint(&sample_checkpoint(
                "before",
                "2026-06-12T08:00:00Z",
                Verdict::Flag,
                false,
            ))
            .await
            .unwrap();
        // Suppressed inside the window — not a delivery, never extends cooldown.
        storage
            .record_checkpoint(&sample_checkpoint(
                "suppressed",
                "2026-06-12T10:30:00Z",
                Verdict::Silence,
                true,
            ))
            .await
            .unwrap();

        let since = DateTime::parse_from_rfc3339("2026-06-12T09:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let keys = storage
            .delivered_signal_keys_since("cs1", since)
            .await
            .unwrap();
        assert_eq!(keys.len(), 1, "{keys:?}");
        assert!(keys[0].starts_with("repetition:"));

        // Window edge: a query from exactly the delivery instant includes it.
        let at_edge = DateTime::parse_from_rfc3339("2026-06-12T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            storage
                .delivered_signal_keys_since("cs1", at_edge)
                .await
                .unwrap()
                .len(),
            1
        );

        // Another session sees nothing.
        assert!(storage
            .delivered_signal_keys_since("other", since)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn checkpoint_rates_are_plain_sql_aggregates() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        storage
            .record_checkpoint(&sample_checkpoint(
                "a",
                "2026-06-12T10:00:00Z",
                Verdict::Flag,
                false,
            ))
            .await
            .unwrap();
        storage
            .record_checkpoint(&sample_checkpoint(
                "b",
                "2026-06-12T10:01:00Z",
                Verdict::Silence,
                false,
            ))
            .await
            .unwrap();
        // SC-005: flag rate computable from records alone.
        let row = sqlx::query(
            "SELECT COUNT(*) AS total, SUM(verdict != 'silence') AS fired FROM checkpoint_records",
        )
        .fetch_one(&storage.pool)
        .await
        .unwrap();
        let total: i64 = row.get("total");
        let fired: i64 = row.get("fired");
        assert_eq!((total, fired), (2, 1));
    }

    #[tokio::test]
    async fn sessions_round_trip() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        assert!(storage.load_session("missing").await.unwrap().is_none());
        storage
            .save_session("s1", &json!({ "k": 1 }))
            .await
            .unwrap();
        storage
            .save_session("s1", &json!({ "k": 2 }))
            .await
            .unwrap(); // overwrite
        assert_eq!(
            storage.load_session("s1").await.unwrap(),
            Some(json!({ "k": 2 }))
        );
    }

    // 017 research D2: the first column migration, proven against a
    // pre-017 database file.
    #[tokio::test]
    async fn pre_017_database_migrates_with_rows_intact_and_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre017.db").to_string_lossy().to_string();

        // Create the OLD schema by hand and insert one memory row.
        {
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(
                    sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
                        .unwrap()
                        .create_if_missing(true),
                )
                .await
                .unwrap();
            sqlx::raw_sql(
                "CREATE TABLE memories (
                    id TEXT PRIMARY KEY, content TEXT NOT NULL, kind TEXT NOT NULL,
                    origin TEXT NOT NULL, external INTEGER NOT NULL, trust TEXT NOT NULL,
                    tags TEXT NOT NULL, embedding BLOB NOT NULL,
                    embedding_model TEXT NOT NULL, created_at TEXT NOT NULL
                );",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO memories VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
                .bind("pre017-1")
                .bind("a fact stored before the migration")
                .bind("fact")
                .bind("test")
                .bind(0_i64)
                .bind("first_hand")
                .bind("[]")
                .bind(embedding_to_blob(&[1.0, 0.0]))
                .bind("voyage-4")
                .bind("2026-07-01T00:00:00+00:00")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }

        // Connect (runs the migration) — twice, proving idempotence.
        for _ in 0..2 {
            let storage = SqliteStorage::connect(&path).await.unwrap();
            let memories = storage.load_memories().await.unwrap();
            assert_eq!(memories.len(), 1);
            let m = &memories[0];
            assert_eq!(m.id, "pre017-1");
            assert_eq!(m.content, "a fact stored before the migration");
            assert_eq!(m.status, Status::Active);
            assert_eq!(m.replaced_by, None);
            // Backfill: last_reinforced_at == created_at.
            assert_eq!(m.last_reinforced_at, m.created_at);
            drop(storage);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn status_updates_touch_only_status_columns_and_round_trip() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let memory = test_memory_017("m1");
        storage.save_memory(&memory).await.unwrap();
        storage
            .update_memory_status("m1", Status::Superseded, Some("m2".to_string()))
            .await
            .unwrap();
        let loaded = storage.load_memories().await.unwrap();
        assert_eq!(loaded[0].status, Status::Superseded);
        assert_eq!(loaded[0].replaced_by.as_deref(), Some("m2"));
        // Content untouched (FR-010).
        assert_eq!(loaded[0].content, memory.content);

        // Reinforcement round trip.
        let later = chrono::DateTime::parse_from_rfc3339("2026-08-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        storage
            .touch_reinforcement(&["m1".to_string()], later)
            .await
            .unwrap();
        let loaded = storage.load_memories().await.unwrap();
        assert_eq!(loaded[0].last_reinforced_at, later);
        assert_eq!(loaded[0].created_at, memory.created_at);
    }

    #[tokio::test]
    async fn consolidation_records_round_trip_and_capture_count() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-07-23T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let row = |id: &str, session: Option<&str>, action: ConsolidationAction| {
            crate::memory::consolidate::ConsolidationRecord {
                id: id.into(),
                session_id: session.map(str::to_string),
                action,
                source_id: "src".into(),
                target_id: Some("dst".into()),
                basis: "test basis".into(),
                created_at: now,
            }
        };
        storage
            .record_consolidation(&row("c1", None, ConsolidationAction::Supersede))
            .await
            .unwrap();
        storage
            .record_consolidation(&row(
                "c2",
                Some("s-1"),
                ConsolidationAction::CaptureProposed,
            ))
            .await
            .unwrap();
        storage
            .record_consolidation(&row("c3", Some("s-1"), ConsolidationAction::CaptureDropped))
            .await
            .unwrap();

        let listed = storage.list_consolidations().await.unwrap();
        assert_eq!(listed.len(), 3);
        // The cap counts only proposals (017 data-model §4).
        assert_eq!(storage.captures_in_session("s-1").await.unwrap(), 1);
        assert_eq!(storage.captures_in_session("s-none").await.unwrap(), 0);
    }

    fn test_memory_017(id: &str) -> Memory {
        Memory {
            id: id.into(),
            content: format!("content of {id}"),
            kind: Kind::Fact,
            origin: "test".into(),
            external: false,
            trust: Trust::FirstHand,
            tags: vec![],
            embedding: vec![1.0, 0.0],
            embedding_model: "voyage-4".into(),
            created_at: chrono::DateTime::parse_from_rfc3339("2026-07-23T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            status: Status::Active,
            replaced_by: None,
            last_reinforced_at: chrono::DateTime::parse_from_rfc3339("2026-07-23T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    fn push_record(id: &str, session: &str, surfaced: &[&str], fail_open: bool) -> PushRecord {
        PushRecord {
            id: id.into(),
            session_id: session.into(),
            surfaced_ids: surfaced.iter().map(|s| (*s).to_string()).collect(),
            latency_ms: 42,
            fail_open,
            input_tokens: 7,
            created_at: chrono::DateTime::parse_from_rfc3339("2026-07-23T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    #[tokio::test]
    async fn push_records_round_trip_and_suppression_unions_per_session() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        storage
            .record_push(&push_record("p1", "s-a", &["m1", "m2"], false))
            .await
            .unwrap();
        storage
            .record_push(&push_record("p2", "s-a", &["m3"], false))
            .await
            .unwrap();
        // A silence row and a fail-open row round-trip too.
        storage
            .record_push(&push_record("p3", "s-a", &[], false))
            .await
            .unwrap();
        storage
            .record_push(&push_record("p4", "s-b", &["m9"], true))
            .await
            .unwrap();

        // Suppression is the per-session union (016 FR-005/research D4).
        let mut ids = storage.pushed_memory_ids("s-a").await.unwrap();
        ids.sort();
        assert_eq!(ids, ["m1", "m2", "m3"]);
        assert_eq!(storage.pushed_memory_ids("s-b").await.unwrap(), ["m9"]);
        assert!(storage
            .pushed_memory_ids("s-none")
            .await
            .unwrap()
            .is_empty());

        // Full-fidelity read-back (FR-008/SC-005).
        let pushes = storage.list_pushes().await.unwrap();
        assert_eq!(pushes.len(), 4);
        let p4 = pushes.iter().find(|p| p.id == "p4").unwrap();
        assert!(p4.fail_open);
        assert_eq!(p4.input_tokens, 7);
        let p3 = pushes.iter().find(|p| p.id == "p3").unwrap();
        assert!(p3.surfaced_ids.is_empty());
    }

    // 074 T020: the label-pass usage written is the usage read; a row without
    // it (another tool, or one written before the columns) reads back as None.
    #[tokio::test]
    async fn label_usage_round_trips_and_old_rows_read_none() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let measured = InvocationRecord {
            id: "r-measured".to_string(),
            tool: "research".to_string(),
            label_input_tokens: Some(60),
            label_output_tokens: Some(30),
            label_cost_usd: Some(0.002),
            ..sample(Outcome::Success)
        };
        storage.record_invocation(&measured).await.unwrap();
        storage
            .record_invocation(&InvocationRecord {
                id: "r-plain".to_string(),
                ..sample(Outcome::Success)
            })
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO invocation_records
                (id, session_id, tool, model, input_tokens, output_tokens,
                 cost_usd, latency_ms, outcome, created_at)
             VALUES ('old', 's', 'research', 'claude-opus-4-8', 1, 1, 0.0, 1,
                     'success', '2026-06-11T12:00:00+00:00')",
        )
        .execute(&storage.pool)
        .await
        .unwrap();
        SqliteStorage::migrate_invocation_columns(&storage.pool)
            .await
            .unwrap();
        let records = storage.list_invocations().await.unwrap();
        let usage = |id: &str| {
            let r = records.iter().find(|r| r.id == id).unwrap();
            (
                r.label_input_tokens,
                r.label_output_tokens,
                r.label_cost_usd,
            )
        };
        assert_eq!(usage("r-measured"), (Some(60), Some(30), Some(0.002)));
        assert_eq!(usage("r-plain"), (None, None, None));
        assert_eq!(usage("old"), (None, None, None));
    }
}

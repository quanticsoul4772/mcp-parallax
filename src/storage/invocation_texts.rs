//! `invocation_texts`: what each reasoning call was asked and answered, kept
//! locally so an answer can be checked later.
//!
//! Rows arrive here already redacted and capped (`server::texts`). Nothing in
//! this module is exported: the text never reaches telemetry, Jev, Voyage or
//! the logs.

use super::sqlite::SqliteStorage;
use crate::error::AppError;
use chrono::{DateTime, Duration, Utc};
use sqlx::{Row, SqlitePool};

/// How long a row is kept. Older rows are deleted when the database is opened.
pub const RETENTION_DAYS: i64 = 30;

/// One call's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvocationText {
    /// The id of the call's `invocation_records` row.
    pub invocation_id: String,
    /// The tool called.
    pub tool: String,
    /// The record's creation time.
    pub created_at: DateTime<Utc>,
    /// The tool arguments as JSON, redacted and capped.
    pub arguments: String,
    /// The structured result, or `{"error": ...}`, as JSON, redacted and
    /// capped.
    pub result: String,
}

/// Delete the rows older than [`RETENTION_DAYS`].
pub(super) async fn purge_expired(pool: &SqlitePool, now: DateTime<Utc>) -> Result<(), AppError> {
    let cutoff = now - Duration::days(RETENTION_DAYS);
    // julianday compares instants, not the strings' spelling.
    sqlx::query("DELETE FROM invocation_texts WHERE julianday(created_at) < julianday(?)")
        .bind(cutoff.to_rfc3339())
        .execute(pool)
        .await
        .map_err(|e| AppError::Storage(format!("invocation_texts cleanup failed: {e}")))?;
    Ok(())
}

pub(super) async fn insert(pool: &SqlitePool, text: &InvocationText) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO invocation_texts (invocation_id, tool, created_at, arguments, result)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&text.invocation_id)
    .bind(&text.tool)
    .bind(text.created_at.to_rfc3339())
    .bind(&text.arguments)
    .bind(&text.result)
    .execute(pool)
    .await
    .map_err(|e| AppError::Storage(format!("invocation text write failed: {e}")))?;
    Ok(())
}

impl SqliteStorage {
    /// Read back every kept call text, oldest first. An inspection surface for
    /// tests and operators, not part of the [`crate::traits::storage::Storage`]
    /// seam.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Storage`] on read failure or an unparseable
    /// timestamp.
    pub async fn list_invocation_texts(&self) -> Result<Vec<InvocationText>, AppError> {
        let rows = sqlx::query(
            "SELECT invocation_id, tool, created_at, arguments, result
             FROM invocation_texts ORDER BY julianday(created_at)",
        )
        .fetch_all(self.pool())
        .await
        .map_err(|e| AppError::Storage(format!("invocation text read failed: {e}")))?;

        rows.into_iter()
            .map(|row| {
                let created_text: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_text)
                    .map_err(|e| AppError::Storage(format!("bad created_at: {e}")))?
                    .with_timezone(&Utc);
                Ok(InvocationText {
                    invocation_id: row.get("invocation_id"),
                    tool: row.get("tool"),
                    created_at,
                    arguments: row.get("arguments"),
                    result: row.get("result"),
                })
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::traits::storage::Storage;

    fn text(id: &str, created_at: DateTime<Utc>) -> InvocationText {
        InvocationText {
            invocation_id: id.into(),
            tool: "verify".into(),
            created_at,
            arguments: r#"{"claim":"c"}"#.into(),
            result: r#"{"verdict":"supported"}"#.into(),
        }
    }

    #[tokio::test]
    async fn a_row_reads_back_as_written() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let row = text("a", Utc::now());
        storage.record_call_text(&row).await.unwrap();
        assert_eq!(storage.list_invocation_texts().await.unwrap(), vec![row]);
    }

    #[tokio::test]
    async fn only_rows_older_than_the_retention_are_deleted() {
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let now = Utc::now();
        let old = text("old", now - Duration::days(RETENTION_DAYS + 1));
        let recent = text("recent", now - Duration::days(RETENTION_DAYS - 1));
        storage.record_call_text(&old).await.unwrap();
        storage.record_call_text(&recent).await.unwrap();
        purge_expired(storage.pool(), now).await.unwrap();
        assert_eq!(storage.list_invocation_texts().await.unwrap(), vec![recent]);
    }

    #[tokio::test]
    async fn connecting_again_deletes_the_expired_rows() {
        let dir = std::env::temp_dir().join(format!("parallax-texts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("texts.db").display().to_string();
        let first = SqliteStorage::connect(&path).await.unwrap();
        let old = text("old", Utc::now() - Duration::days(RETENTION_DAYS + 1));
        first.record_call_text(&old).await.unwrap();
        first.pool().close().await;
        let second = SqliteStorage::connect(&path).await.unwrap();
        assert!(second.list_invocation_texts().await.unwrap().is_empty());
        second.pool().close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! The persistence boundary. SQLite-backed in production; mocked in tests.

use crate::checkpoint::CheckpointRecord;
use crate::error::AppError;
use crate::memory::consolidate::ConsolidationRecord;
use crate::memory::push::PushRecord;
use crate::memory::{Memory, Status};
use crate::storage::invocation_texts::InvocationText;
use crate::storage::jev::JevRecord;
use crate::telemetry::InvocationRecord;
use chrono::{DateTime, Utc};
use serde_json::Value;

/// Durable storage for sessions, accumulated state, and invocation records.
#[cfg_attr(test, mockall::automock)]
#[async_trait::async_trait]
pub trait Storage: Send + Sync {
    /// Persist a session blob under `id`, overwriting any prior value.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn save_session(&self, id: &str, data: &Value) -> Result<(), AppError>;

    /// Load a session blob by `id`, or `None` if no such session exists.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the read fails.
    async fn load_session(&self, id: &str) -> Result<Option<Value>, AppError>;

    /// Persist one invocation record. Called exactly once per invocation, on
    /// every exit path (FR-010).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_invocation(&self, record: &InvocationRecord) -> Result<(), AppError>;

    /// Persist one call's redacted text, keyed by its invocation record's id.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_call_text(&self, text: &InvocationText) -> Result<(), AppError>;

    /// Persist one memory (memory capability).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn save_memory(&self, memory: &Memory) -> Result<(), AppError>;

    /// Load every stored memory (ranking happens in process — research.md 003
    /// S1: brute force at v1 scale).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn load_memories(&self) -> Result<Vec<Memory>, AppError>;

    /// Permanently delete a memory by id; returns whether it existed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the delete fails.
    async fn delete_memory(&self, id: &str) -> Result<bool, AppError>;

    /// Persist one checkpoint evaluation record (checkpoint layer, FR-006 —
    /// exactly one per evaluation).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_checkpoint(&self, record: &CheckpointRecord) -> Result<(), AppError>;

    /// Persist Jev records (064) in one transaction: all or none.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if any write fails; nothing is kept.
    async fn record_jev(&self, records: &[JevRecord]) -> Result<(), AppError>;

    /// Fill a tool-risk row's label fields once its label call ends (067).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails or no row has `id`.
    async fn update_jev_label(
        &self,
        id: &str,
        update: &crate::storage::jev::JevLabelUpdate,
    ) -> Result<(), AppError>;

    /// Set a checkpoint record's Jev cost once its off-path tool-risk row is
    /// written (067).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn set_checkpoint_jev_cost(
        &self,
        eval_id: &str,
        jev_cost_usd: f64,
    ) -> Result<(), AppError>;

    /// Add to a checkpoint record's Jev cost once an off-path turn-signal row
    /// is written (068 plan D7a); a record with no Jev cost starts from zero.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn add_checkpoint_jev_cost(
        &self,
        eval_id: &str,
        jev_cost_usd: f64,
    ) -> Result<(), AppError>;

    /// The turn-signal kinds this session's Jev answered yes (probability
    /// 0.5 or more) at or after `since` (068 plan D3, FR-007). Only rows whose
    /// turn call wrote its checkpoint record count; a cancelled call delivered
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn turn_signal_yes_kinds_since(
        &self,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<String>, AppError>;

    /// The turn-signal kinds delivered to this session since `since` (072
    /// plan D6): only `on` rows marked applied count.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn turn_signal_delivered_kinds_since(
        &self,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<String>, AppError>;

    /// Mark these Jev rows applied (072: a delivered turn signal).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if an update fails.
    async fn mark_jev_applied(&self, ids: &[String]) -> Result<(), AppError>;

    /// Whether the session's newest turn record had a silent verdict and an
    /// applied turn-signal row: the continuation after it came from a note,
    /// not a review block (072 review finding 1).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure.
    async fn last_turn_note_only(&self, session_id: &str) -> Result<bool, AppError>;

    /// Persist one drift-check revert (071 research R4).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_jev_revert(
        &self,
        revert: &crate::storage::jev_revert::JevRevert,
    ) -> Result<(), AppError>;

    /// The newest stored revert for exactly `key`, if any (071 clarify 5).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn jev_revert_for(
        &self,
        key: &crate::storage::jev_revert::JevKey,
    ) -> Result<Option<crate::storage::jev_revert::JevRevert>, AppError>;

    /// The skip decisions of the last `limit` eligible positive `on`
    /// turn-review rows for `key`, newest first (071 data model, drift window).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn turn_drift_window(
        &self,
        key: &crate::storage::jev_revert::JevKey,
        limit: u32,
    ) -> Result<Vec<crate::storage::jev::StoredSkipDecision>, AppError>;

    /// The skip decisions of the last `limit` positive `on` research-claim
    /// rows for `key`, newest first (073 data model section 7).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn claim_drift_window(
        &self,
        key: &crate::storage::jev_confirm_look::ConfirmKey,
        limit: u32,
    ) -> Result<Vec<crate::storage::jev::StoredSkipDecision>, AppError>;

    /// Persist one research-claims drift revert (073).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_claim_revert(
        &self,
        revert: &crate::storage::jev_claim_revert::ClaimRevert,
    ) -> Result<(), AppError>;

    /// The newest research-claims drift revert for exactly `key` (073).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or an unreadable row.
    async fn claim_revert_for(
        &self,
        key: &crate::storage::jev_claim_revert::ClaimRevertKey,
    ) -> Result<Option<crate::storage::jev_claim_revert::ClaimRevert>, AppError>;

    /// The confirmation look for exactly `key` (073; label-pass version 074).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or an unreadable row.
    async fn confirm_look_for(
        &self,
        key: &crate::storage::jev_confirm_look::LookKey,
    ) -> Result<Option<crate::storage::jev_confirm_look::JevConfirmLook>, AppError>;

    /// Persist one turn-signal drift-check revert (072 plan D5).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_signal_revert(
        &self,
        revert: &crate::storage::jev_signal_revert::SignalRevert,
    ) -> Result<(), AppError>;

    /// The newest stored turn-signal revert for exactly `key`, if any (072
    /// plan D5).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn signal_revert_for(
        &self,
        key: &crate::storage::jev_signal_revert::SignalKey,
    ) -> Result<Option<crate::storage::jev_signal_revert::SignalRevert>, AppError>;

    /// The review model's labels (`true` for correct) of the last `limit` delivered
    /// turn-signal rows for `key`, newest first (072 plan D5).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn signal_drift_window(
        &self,
        key: &crate::storage::jev_signal_revert::SignalKey,
        label_source: &str,
        limit: u32,
    ) -> Result<Vec<bool>, AppError>;

    /// Signal keys delivered (verdict ≠ silence, not suppressed) in this
    /// session since `since` — the FR-010 cooldown lookup.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn delivered_signal_keys_since(
        &self,
        session_id: &str,
        since: DateTime<Utc>,
    ) -> Result<Vec<String>, AppError>;

    /// Persist one push evaluation record (016 FR-008 — exactly one per
    /// evaluation; the audit trail is also the suppression source).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_push(&self, record: &PushRecord) -> Result<(), AppError>;

    /// Memory ids already surfaced in this session — the 016 FR-005
    /// once-per-session suppression lookup (union of the session's
    /// `push_records.surfaced_ids`).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure or a contract-violating row.
    async fn pushed_memory_ids(&self, session_id: &str) -> Result<Vec<String>, AppError>;

    /// Persist one consolidation audit record (017 FR-009 — exactly one per
    /// applied action / capture proposal / cap drop).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn record_consolidation(&self, record: &ConsolidationRecord) -> Result<(), AppError>;

    /// Count of capture proposals already recorded for this session — the
    /// 017 `CAPTURE_SESSION_CAP` lookup.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] on read failure.
    async fn captures_in_session(&self, session_id: &str) -> Result<u32, AppError>;

    /// Update ONLY a memory's status columns (017 FR-010 — content columns
    /// are never written after admission).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn update_memory_status(
        &self,
        id: &str,
        status: Status,
        replaced_by: Option<String>,
    ) -> Result<(), AppError>;

    /// Refresh `last_reinforced_at` for the given memories (017 research
    /// D5 — retrieval reinforcement; fire-and-forget at call sites).
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] if the write fails.
    async fn touch_reinforcement(&self, ids: &[String], now: DateTime<Utc>)
        -> Result<(), AppError>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn mock_storage_honors_the_load_contract() {
        let mut mock = MockStorage::new();
        mock.expect_load_session()
            .returning(|_| Ok(Some(json!({ "seen": true }))));

        let got = mock.load_session("s1").await.unwrap();
        assert_eq!(got, Some(json!({ "seen": true })));
    }
}

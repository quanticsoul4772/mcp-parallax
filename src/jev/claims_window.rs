//! 074 D4: whether a research run measures, adding label passes and the
//! version 2 claim question, until both 074 confirmation looks are recorded.

use crate::jev::policy::settle::{CLAIMS_074_LABEL_PASS_VERSION, CLAIMS_074_QUESTION_VERSIONS};
use crate::storage::jev_confirm_look::{ConfirmKey, LookKey};
use crate::traits::classifier::JevSite;
use crate::traits::storage::Storage;

/// Whether this research run measures for 074 (spec FR-001a).
///
/// It measures when research claims are in
/// shadow with the key (`jev_model` is the claim Jev's model, `None` when the
/// site is off or keyless; `claims_on` when it is on), and the 074 looks for
/// both question versions are not both recorded for the configured models. A
/// failed lookup counts as measuring, since the extra work only adds rows.
/// `enabled` is false under `PARALLAX_JEV_074_MEASURE=off`.
pub async fn claims_measuring(
    storage: &dyn Storage,
    enabled: bool,
    jev_model: Option<&str>,
    claims_on: bool,
    big_model: &str,
    verify_prompt_version: u32,
) -> bool {
    let Some(jev_model) = jev_model else {
        return false;
    };
    if !enabled || claims_on {
        return false;
    }
    for question_version in CLAIMS_074_QUESTION_VERSIONS {
        let key = LookKey {
            confirm: ConfirmKey {
                site: JevSite::ResearchClaims,
                jev_model: jev_model.to_string(),
                big_model: big_model.to_string(),
                question_version,
                verify_prompt_version,
            },
            label_pass_version: CLAIMS_074_LABEL_PASS_VERSION,
        };
        match storage.confirm_look_for(&key).await {
            Ok(Some(_)) => {}
            Ok(None) => return true,
            Err(e) => {
                tracing::warn!(error = %e, question_version, "074 confirmation-look lookup failed; this run measures");
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::claims_measuring;
    use crate::error::AppError;
    use crate::storage::jev_confirm_look::{ConfirmKey, JevConfirmLook, LookKey};
    use crate::traits::classifier::JevSite;
    use crate::traits::storage::MockStorage;
    use chrono::{TimeZone, Utc};

    fn look(key: &LookKey) -> JevConfirmLook {
        JevConfirmLook {
            id: format!("look-{}", key.confirm.question_version),
            created_at: Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap(),
            key: key.clone(),
            threshold: 0.95,
            tune_runs: 30,
            confirm_runs: 20,
            confirm_positives: 60,
            settled: 500,
            misses: 0,
            recall_cp_lower: 0.95,
            recall_boot_lower: 0.95,
            wrong_settle_upper: 0.01,
            skip_share_lower: 0.5,
            beats_baselines: true,
            passed: true,
        }
    }

    /// Storage holding 074 looks for the given question versions of the
    /// configured key; any other key finds nothing.
    fn storage_with(versions: &'static [u32]) -> MockStorage {
        let mut storage = MockStorage::new();
        storage.expect_confirm_look_for().returning(move |key| {
            let ours = key.label_pass_version == 1
                && key.confirm
                    == ConfirmKey {
                        site: JevSite::ResearchClaims,
                        jev_model: "jev-1.14.0".into(),
                        big_model: "claude-sonnet-5-5".into(),
                        question_version: key.confirm.question_version,
                        verify_prompt_version: 1,
                    };
            Ok((ours && versions.contains(&key.confirm.question_version)).then(|| look(key)))
        });
        storage
    }

    async fn measuring(storage: &MockStorage, jev_model: Option<&str>, claims_on: bool) -> bool {
        claims_measuring(storage, true, jev_model, claims_on, "claude-sonnet-5-5", 1).await
    }

    // 074 T004 (FR-001a): in shadow with the key, a run measures until both
    // question versions' 074 looks are recorded.
    #[tokio::test]
    async fn a_shadow_run_measures_until_both_looks_are_recorded() {
        assert!(measuring(&storage_with(&[]), Some("jev-1.14.0"), false).await);
        assert!(measuring(&storage_with(&[1]), Some("jev-1.14.0"), false).await);
        assert!(measuring(&storage_with(&[2]), Some("jev-1.14.0"), false).await);
        assert!(!measuring(&storage_with(&[1, 2]), Some("jev-1.14.0"), false).await);
    }

    // 074 T004 (D4): with research claims off or keyless (no claim Jev) or on,
    // a run never measures, and storage is not read.
    #[tokio::test]
    async fn off_keyless_or_on_never_measures_and_reads_nothing() {
        let mut storage = MockStorage::new();
        storage.expect_confirm_look_for().times(0);
        assert!(!measuring(&storage, None, false).await);
        assert!(!measuring(&storage, None, true).await);
        assert!(!measuring(&storage, Some("jev-1.14.0"), true).await);
    }

    // 074 T004a (FR-001a): with `PARALLAX_JEV_074_MEASURE=off`, a shadow run
    // with no looks recorded does not measure, and storage is not read.
    #[tokio::test]
    async fn the_off_switch_stops_measuring_and_reads_nothing() {
        let mut storage = MockStorage::new();
        storage.expect_confirm_look_for().times(0);
        let off = claims_measuring(
            &storage,
            false,
            Some("jev-1.14.0"),
            false,
            "claude-sonnet-5-5",
            1,
        );
        assert!(!off.await);
    }

    // 074 T004 (D4): a failed lookup counts as measuring.
    #[tokio::test]
    async fn a_failed_lookup_measures() {
        let mut storage = MockStorage::new();
        storage
            .expect_confirm_look_for()
            .returning(|_| Err(AppError::Storage("read failed".into())));
        assert!(measuring(&storage, Some("jev-1.14.0"), false).await);
    }

    // 074 T004: the run's Jev accumulator carries the flag, unset by default.
    #[test]
    fn the_accumulator_flag_is_unset_until_set() {
        let rows = crate::telemetry::JevShadow::default();
        assert!(!rows.claims_measuring());
        rows.set_claims_measuring();
        assert!(rows.claims_measuring());
    }

    // 074 T018 (FR-001a): against the real storage, the window stays open
    // after one version's 074 look, closes after both, and a 073 look
    // (label-pass version 0) does not count.
    #[tokio::test]
    async fn the_window_closes_only_after_both_074_looks_in_real_storage() {
        use crate::storage::jev_confirm_look;
        use crate::storage::SqliteStorage;
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let measuring = || {
            claims_measuring(
                &storage,
                true,
                Some("jev-1.14.0"),
                false,
                "claude-sonnet-5-5",
                1,
            )
        };
        let key = |question_version: u32, label_pass_version: u32| LookKey {
            confirm: ConfirmKey {
                site: JevSite::ResearchClaims,
                jev_model: "jev-1.14.0".into(),
                big_model: "claude-sonnet-5-5".into(),
                question_version,
                verify_prompt_version: 1,
            },
            label_pass_version,
        };
        let stored = |question_version: u32, label_pass_version: u32| {
            let mut stored = look(&key(question_version, label_pass_version));
            stored.id = format!("look-{question_version}-{label_pass_version}");
            stored
        };
        assert!(measuring().await);
        jev_confirm_look::insert(storage.pool(), &stored(1, 0))
            .await
            .unwrap();
        assert!(measuring().await, "a 073 look does not count");
        jev_confirm_look::insert(storage.pool(), &stored(1, 1))
            .await
            .unwrap();
        assert!(measuring().await, "one version's look keeps it open");
        jev_confirm_look::insert(storage.pool(), &stored(2, 1))
            .await
            .unwrap();
        assert!(!measuring().await, "both versions' looks close it");
    }
}

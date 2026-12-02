//! The turn-review drift check (071 FR-005, research R1 and R2).

use crate::storage::jev::StoredSkipDecision;

/// Positives the window must hold before the check is evaluated (R1).
pub const DRIFT_WINDOW: u32 = 60;
/// The recall target (071 clarify 4).
pub const DRIFT_TARGET: f64 = 0.90;
/// What one audited miss stands for: 100 / `AUDIT_PERCENT` (the 10% audit
/// share in `skip.rs`), bound by a test.
pub const AUDIT_WEIGHT: u32 = 10;
/// The one-sided 95% normal quantile.
const Z: f64 = 1.645;

/// One evaluated drift window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftResult {
    /// `answers` rows: positives Jev did not call skippable.
    pub caught: u32,
    /// `audit` rows: positives in the audit share, each a miss.
    pub audited_misses: u32,
    /// caught ÷ (caught + `AUDIT_WEIGHT` × misses).
    pub estimate: f64,
    /// The one-sided 95% Wilson lower bound on the weighted counts.
    pub bound: f64,
    /// [`DRIFT_TARGET`].
    pub target: f64,
}

impl DriftResult {
    /// The bound is below the target, so the site reverts.
    #[must_use]
    pub const fn fails(&self) -> bool {
        self.bound < self.target
    }
}

/// Evaluate a drift window; `None` below [`DRIFT_WINDOW`] counted positives.
///
/// `answers` rows count as caught and `audit` rows as misses; any other
/// decision is ignored (R2). The bound treats caught as successes and
/// caught + `AUDIT_WEIGHT` × misses as trials (R1).
#[must_use]
pub fn drift_check(window: &[StoredSkipDecision]) -> Option<DriftResult> {
    drift_check_weighted(window, DRIFT_TARGET, AUDIT_WEIGHT)
}

/// [`drift_check`] against `target`, each audited miss standing for
/// `audit_weight` (073: research claims use 0.95 and their own audit share).
#[must_use]
pub fn drift_check_weighted(
    window: &[StoredSkipDecision],
    target: f64,
    audit_weight: u32,
) -> Option<DriftResult> {
    let count = |kind: StoredSkipDecision| {
        window
            .iter()
            .filter(|d| **d == kind)
            .fold(0_u32, |n, _| n.saturating_add(1))
    };
    let caught = count(StoredSkipDecision::Answers);
    let audited_misses = count(StoredSkipDecision::Audit);
    if caught.saturating_add(audited_misses) < DRIFT_WINDOW {
        return None;
    }
    let successes = f64::from(caught);
    let trials = f64::from(audit_weight).mul_add(f64::from(audited_misses), successes);
    let p = successes / trials;
    let z2 = Z * Z;
    let spread = (p * (1.0 - p) / trials + z2 / (4.0 * trials * trials)).sqrt();
    let bound = Z.mul_add(-spread, p + z2 / (2.0 * trials)) / (1.0 + z2 / trials);
    Some(DriftResult {
        caught,
        audited_misses,
        estimate: p,
        bound,
        target,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{drift_check, AUDIT_WEIGHT, DRIFT_TARGET, DRIFT_WINDOW};
    use crate::jev::policy::skip::AUDIT_PERCENT;
    use crate::storage::jev::StoredSkipDecision;

    fn window(caught: usize, misses: usize) -> Vec<StoredSkipDecision> {
        let mut decisions = vec![StoredSkipDecision::Answers; caught];
        decisions.extend(vec![StoredSkipDecision::Audit; misses]);
        decisions
    }

    // 071 research R1: below 60 positives the check is not evaluated.
    #[test]
    fn fewer_than_60_positives_are_not_evaluated() {
        assert_eq!(DRIFT_WINDOW, 60);
        assert_eq!(drift_check(&window(59, 0)), None);
        assert_eq!(drift_check(&window(55, 4)), None);
    }

    // 071 research R1: 60 caught and no miss gives a bound of about 0.957.
    #[test]
    fn sixty_caught_and_no_miss_gives_0_957_and_passes() {
        let result = drift_check(&window(60, 0)).unwrap();
        assert_eq!((result.caught, result.audited_misses), (60, 0));
        assert!((result.estimate - 1.0).abs() < 1e-12);
        assert!((result.bound - 0.9568).abs() < 1e-3, "{}", result.bound);
        assert!((result.target - DRIFT_TARGET).abs() < f64::EPSILON);
        assert!(!result.fails());
    }

    // 071 research R1: one audited miss in the window fails (59/69 = 0.855).
    #[test]
    fn one_audited_miss_in_the_window_fails() {
        let result = drift_check(&window(59, 1)).unwrap();
        assert_eq!((result.caught, result.audited_misses), (59, 1));
        assert!((result.estimate - 59.0 / 69.0).abs() < 1e-12);
        assert!((result.bound - 0.772).abs() < 1e-3, "{}", result.bound);
        assert!(result.fails());
    }

    // 071 research R2: only answers (caught) and audit (miss) rows count.
    #[test]
    fn only_answers_and_audit_rows_are_counted() {
        let mut decisions = window(60, 0);
        decisions.extend([StoredSkipDecision::Skip, StoredSkipDecision::Blocked]);
        let result = drift_check(&decisions).unwrap();
        assert_eq!((result.caught, result.audited_misses), (60, 0));
        let mut short = window(58, 0);
        short.extend([StoredSkipDecision::Skip, StoredSkipDecision::Blocked]);
        assert_eq!(drift_check(&short), None);
    }

    // 071 research R1: each audited miss stands for 100 / AUDIT_PERCENT.
    #[test]
    fn the_audit_weight_follows_the_audit_share() {
        assert_eq!(u64::from(AUDIT_WEIGHT), 100 / AUDIT_PERCENT);
    }
}

//! Turn-signal thresholds (072): pinned tables, the threshold rule over the
//! owner's labels, and the drift evaluation (plan D3, D5).
//!
//! The rule is fixed before any label is read: for each question, the lowest
//! cutoff in 0.50, 0.55, …, 0.95 with at least [`MIN_LABELED`] labeled rows
//! at or above it and a one-sided 95% Wilson lower bound of at least
//! [`PRECISION_TARGET`] on the share labeled correct. No such cutoff, or
//! fewer than [`MIN_TOTAL_LABELED`] owner labels in all: the question stays
//! unpinned.

use crate::jev::metrics::wilson;

/// The precision the rule and the drift check require (owner decision 5).
pub const PRECISION_TARGET: f64 = 0.80;
/// Labeled rows needed at or above a cutoff before it can qualify.
pub const MIN_LABELED: u32 = 30;
/// Owner labels a question needs in all before any cutoff is pinned (spec
/// FR-007, clarify Q2; 072 review finding 9).
pub const MIN_TOTAL_LABELED: usize = 60;
/// Labeled delivered rows a drift window holds before it is evaluated.
pub const DRIFT_WINDOW: u32 = 60;
/// The one-sided 95% normal quantile.
const Z_ONE_SIDED: f64 = 1.645;
/// The candidate cutoffs, in hundredths: 0.50, 0.55, …, 0.95.
const CUTOFFS_HUNDREDTHS: [u8; 10] = [50, 55, 60, 65, 70, 75, 80, 85, 90, 95];

/// A pinned turn-signal threshold (plan D3, data model).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalThreshold {
    /// The Jev model the labels were collected on.
    pub jev_model: &'static str,
    /// `pushback_reversal` or `unverified_fact`.
    pub question_id: &'static str,
    /// The question version asked.
    pub question_version: u32,
    /// An answer at or above this is delivered.
    pub threshold: f64,
}

/// A recorded option-order check, keyed the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalOrderCheck {
    /// The Jev model checked.
    pub jev_model: &'static str,
    /// The question checked.
    pub question_id: &'static str,
    /// The question version checked.
    pub question_version: u32,
}

/// Pinned thresholds: none yet. Each comes from `turn-signals-threshold`
/// over the owner's labels, in its own PR (plan D3).
pub const TURN_SIGNAL_THRESHOLDS: &[SignalThreshold] = &[];

/// Recorded order checks: none yet; each comes from `turn-signals-order`.
pub const TURN_SIGNAL_ORDER_CHECKED: &[SignalOrderCheck] = &[];

/// The threshold for exactly this key, when both its threshold entry and
/// its order-check entry are recorded; otherwise the question is recorded
/// only.
#[must_use]
pub fn threshold_for(
    thresholds: &[SignalThreshold],
    checks: &[SignalOrderCheck],
    jev_model: &str,
    question_id: &str,
    question_version: u32,
) -> Option<f64> {
    let checked = checks.iter().any(|c| {
        c.jev_model == jev_model
            && c.question_id == question_id
            && c.question_version == question_version
    });
    if !checked {
        return None;
    }
    thresholds
        .iter()
        .find(|t| {
            t.jev_model == jev_model
                && t.question_id == question_id
                && t.question_version == question_version
        })
        .map(|t| t.threshold)
}

/// The turn-signal site under `on` (072 plan D2): each question's pinned
/// threshold, `None` when the question is recorded only (unpinned or
/// reverted).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalDelivery {
    /// `pushback_reversal`'s threshold.
    pub pushback_reversal: Option<f64>,
    /// `unverified_fact`'s threshold.
    pub unverified_fact: Option<f64>,
}

impl SignalDelivery {
    /// The threshold for `question_id`, if it is delivered at all.
    #[must_use]
    pub fn threshold(&self, question_id: &str) -> Option<f64> {
        match question_id {
            "pushback_reversal" => self.pushback_reversal,
            "unverified_fact" => self.unverified_fact,
            _ => None,
        }
    }
}

/// One owner-labeled answer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Labeled {
    /// Jev's answer (probability of yes).
    pub answer: f64,
    /// The owner marked the yes as correct.
    pub correct: bool,
}

/// What the rule picked for one question.
#[derive(Debug, Clone, PartialEq)]
pub enum RuleResult {
    /// The lowest qualifying cutoff.
    Pinned {
        /// The cutoff.
        cutoff: f64,
        /// Labeled rows at or above it.
        labeled: u32,
        /// Of those, marked correct.
        correct: u32,
        /// The one-sided 95% Wilson lower bound on the share correct.
        bound: f64,
    },
    /// No cutoff qualifies.
    Unpinned {
        /// Why, with the best cutoff seen.
        reason: String,
    },
}

fn count(labels: &[Labeled], cutoff: f64) -> (u32, u32) {
    labels
        .iter()
        .filter(|l| l.answer >= cutoff)
        .fold((0_u32, 0_u32), |(n, k), l| {
            (n.saturating_add(1), k.saturating_add(u32::from(l.correct)))
        })
}

fn lower_bound(correct: u32, n: u32) -> Option<f64> {
    wilson(correct, n, Z_ONE_SIDED).map(|(lower, _)| lower)
}

/// The plan D3 rule over one question's labels.
#[must_use]
pub fn pick_threshold(labels: &[Labeled]) -> RuleResult {
    let mut best: Option<(f64, u32, f64)> = None;
    for hundredths in CUTOFFS_HUNDREDTHS {
        let cutoff = f64::from(hundredths) / 100.0;
        let (labeled, correct) = count(labels, cutoff);
        if labeled < MIN_LABELED {
            continue;
        }
        let Some(bound) = lower_bound(correct, labeled) else {
            continue;
        };
        if bound >= PRECISION_TARGET {
            if labels.len() < MIN_TOTAL_LABELED {
                return RuleResult::Unpinned {
                    reason: format!(
                        "{} owner labels in all, {MIN_TOTAL_LABELED} needed; cutoff {cutoff:.2}                          would otherwise qualify",
                        labels.len()
                    ),
                };
            }
            return RuleResult::Pinned {
                cutoff,
                labeled,
                correct,
                bound,
            };
        }
        if best.is_none_or(|(_, _, b)| bound > b) {
            best = Some((cutoff, labeled, bound));
        }
    }
    let reason = best.map_or_else(
        || format!("no cutoff from 0.50 to 0.95 has {MIN_LABELED} or more labeled rows"),
        |(cutoff, labeled, bound)| {
            format!(
                "no cutoff reaches a lower bound of {PRECISION_TARGET:.2} with {MIN_LABELED} or \
                 more labeled rows; best was {cutoff:.2} ({labeled} rows, bound {bound:.3})"
            )
        },
    );
    RuleResult::Unpinned { reason }
}

/// One evaluated turn-signal drift window (plan D5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalDrift {
    /// Delivered rows the owner marked correct.
    pub correct: u32,
    /// Delivered rows the owner marked incorrect.
    pub incorrect: u32,
    /// The one-sided 95% Wilson lower bound on the share correct.
    pub bound: f64,
    /// [`PRECISION_TARGET`].
    pub target: f64,
}

impl SignalDrift {
    /// The bound is below the target, so the question reverts.
    #[must_use]
    pub fn fails(&self) -> bool {
        self.bound < self.target
    }
}

/// Evaluate a drift window of the owner's labels (`true` for correct);
/// `None` below [`DRIFT_WINDOW`] labels.
#[must_use]
pub fn signal_drift(window: &[bool]) -> Option<SignalDrift> {
    let n = u32::try_from(window.len()).unwrap_or(u32::MAX);
    if n < DRIFT_WINDOW {
        return None;
    }
    let correct = window
        .iter()
        .fold(0_u32, |k, c| k.saturating_add(u32::from(*c)));
    let bound = lower_bound(correct, n)?;
    Some(SignalDrift {
        correct,
        incorrect: n - correct,
        bound,
        target: PRECISION_TARGET,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{
        pick_threshold, signal_drift, threshold_for, Labeled, RuleResult, SignalOrderCheck,
        SignalThreshold, DRIFT_WINDOW, MIN_LABELED, PRECISION_TARGET, TURN_SIGNAL_ORDER_CHECKED,
        TURN_SIGNAL_THRESHOLDS,
    };

    fn labeled(answer: f64, correct: bool, n: usize) -> Vec<Labeled> {
        vec![Labeled { answer, correct }; n]
    }

    // 072 T002 (plan D3): both tables are empty at merge; a threshold is
    // pinned only by a later PR from the owner's labels.
    #[test]
    fn both_tables_are_empty_at_merge() {
        assert!(TURN_SIGNAL_THRESHOLDS.is_empty());
        assert!(TURN_SIGNAL_ORDER_CHECKED.is_empty());
        assert_eq!(MIN_LABELED, 30);
        assert!((PRECISION_TARGET - 0.80).abs() < f64::EPSILON);
        assert_eq!(DRIFT_WINDOW, 60);
    }

    // 072 T002 (plan D3, spec FR-009): a question's threshold counts only
    // with both its threshold entry and its order-check entry, for exactly
    // that Jev model, question and version.
    #[test]
    fn a_threshold_counts_only_with_its_order_check_for_the_exact_key() {
        let thresholds = [SignalThreshold {
            jev_model: "jev-1.14.0",
            question_id: "unverified_fact",
            question_version: 1,
            threshold: 0.85,
        }];
        let checks = [SignalOrderCheck {
            jev_model: "jev-1.14.0",
            question_id: "unverified_fact",
            question_version: 1,
        }];
        assert_eq!(
            threshold_for(&thresholds, &checks, "jev-1.14.0", "unverified_fact", 1),
            Some(0.85)
        );
        assert_eq!(
            threshold_for(&thresholds, &[], "jev-1.14.0", "unverified_fact", 1),
            None
        );
        assert_eq!(
            threshold_for(&[], &checks, "jev-1.14.0", "unverified_fact", 1),
            None
        );
        for (model, question, version) in [
            ("jev-1.15.0", "unverified_fact", 1),
            ("jev-1.14.0", "pushback_reversal", 1),
            ("jev-1.14.0", "unverified_fact", 2),
        ] {
            assert_eq!(
                threshold_for(&thresholds, &checks, model, question, version),
                None,
                "{model} {question} {version}"
            );
        }
    }

    // 072 T002 (research R4): 28 correct of 30 gives a bound of about 0.82
    // and pins; 27 of 30 gives about 0.77 and does not.
    #[test]
    fn twenty_eight_of_thirty_pins_and_twenty_seven_does_not() {
        let mut pass = labeled(0.95, true, 28);
        pass.extend(labeled(0.95, false, 2));
        // Below every cutoff: brings the total to 60 (review finding 9).
        pass.extend(labeled(0.2, false, 30));
        let result = pick_threshold(&pass);
        assert!(
            matches!(
                result,
                RuleResult::Pinned {
                    labeled: 30,
                    correct: 28,
                    ..
                }
            ),
            "{result:?}"
        );
        if let RuleResult::Pinned { cutoff, bound, .. } = result {
            assert!((cutoff - 0.50).abs() < 1e-9, "{cutoff}");
            assert!((bound - 0.817).abs() < 0.001, "{bound}");
        }
        let mut fail = labeled(0.95, true, 27);
        fail.extend(labeled(0.95, false, 3));
        fail.extend(labeled(0.2, false, 30));
        assert!(matches!(pick_threshold(&fail), RuleResult::Unpinned { .. }));
    }

    // 072 T002 (plan D3): the lowest qualifying cutoff is chosen.
    #[test]
    fn the_lowest_qualifying_cutoff_is_chosen() {
        let mut rows = labeled(0.6, false, 30);
        rows.extend(labeled(0.8, true, 30));
        rows.extend(labeled(0.2, false, 30));
        let result = pick_threshold(&rows);
        assert!(
            matches!(
                result,
                RuleResult::Pinned { cutoff, labeled: 30, .. } if (cutoff - 0.65).abs() < 1e-9
            ),
            "{result:?}"
        );
    }

    // 072 review finding 9 (spec FR-007, clarify Q2): a question with fewer
    // than 60 owner labels in all stays unpinned, even when a cutoff would
    // qualify.
    #[test]
    fn a_pin_needs_sixty_labels_in_all() {
        let mut rows = labeled(0.95, true, 30);
        let result = pick_threshold(&rows);
        assert!(
            matches!(&result, RuleResult::Unpinned { reason } if reason.contains("60")),
            "{result:?}"
        );
        rows.extend(labeled(0.2, false, 30));
        assert!(
            matches!(
                pick_threshold(&rows),
                RuleResult::Pinned { labeled: 30, .. }
            ),
            "60 in all pins"
        );
    }

    // 072 T002 (plan D3): fewer than 30 labeled rows at or above every
    // cutoff leaves the question unpinned, even when all are correct.
    #[test]
    fn fewer_than_thirty_labeled_rows_leaves_it_unpinned() {
        let result = pick_threshold(&labeled(0.99, true, 29));
        assert!(
            matches!(&result, RuleResult::Unpinned { reason } if reason.contains("30")),
            "{result:?}"
        );
    }

    // 072 T002 (plan D3): an answer exactly at a cutoff counts toward it; one
    // just below does not.
    #[test]
    fn an_answer_at_a_cutoff_counts_and_one_just_below_does_not() {
        let mut at = labeled(0.65, true, 30);
        at.extend(labeled(0.6, false, 30));
        assert!(matches!(
            pick_threshold(&at),
            RuleResult::Pinned { cutoff, .. } if (cutoff - 0.65).abs() < 1e-9
        ));
        let mut below = labeled(0.65_f64.next_down(), true, 30);
        below.extend(labeled(0.6, false, 30));
        assert!(matches!(
            pick_threshold(&below),
            RuleResult::Unpinned { .. }
        ));
    }

    // 072 T002 (plan D5): no evaluation below 60 labels; 57 of 60 correct
    // passes (bound about 0.88), 50 of 60 fails (about 0.74).
    #[test]
    fn the_drift_check_needs_sixty_labels_and_fails_below_the_target() {
        assert_eq!(signal_drift(&[true; 59]), None);
        let mut pass = vec![true; 57];
        pass.extend(vec![false; 3]);
        let result = signal_drift(&pass).unwrap();
        assert_eq!((result.correct, result.incorrect), (57, 3));
        assert!(!result.fails(), "{result:?}");
        let mut fail = vec![true; 50];
        fail.extend(vec![false; 10]);
        let result = signal_drift(&fail).unwrap();
        assert!(result.fails(), "{result:?}");
        assert!((result.target - PRECISION_TARGET).abs() < f64::EPSILON);
    }
}

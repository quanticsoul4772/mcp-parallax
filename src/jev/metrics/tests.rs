//! Tests for the Jev measurement library (064 T029).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::float_cmp)]

use super::*;
use crate::jev::policy::Band;

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} vs {expected}"
    );
}

fn items(pairs: &[(Decision, bool)]) -> Vec<(Decision, bool)> {
    pairs.to_vec()
}

#[test]
fn confusion_counts_are_hand_computed() {
    use Decision::{No, Undecided, Yes};
    let c = Confusion::from_pairs(&items(&[
        (Yes, true),
        (Yes, true),
        (Yes, false),
        (No, true),
        (No, false),
        (No, false),
        (Undecided, true),
        (Undecided, false),
    ]));
    assert_eq!((c.tp, c.fp, c.tn, c.fn_), (2, 1, 2, 1));
    assert_eq!((c.undecided_positive, c.undecided_negative), (1, 1));
    close(c.precision().unwrap(), 2.0 / 3.0, 1e-12);
    close(c.recall().unwrap(), 2.0 / 3.0, 1e-12);
    assert_eq!(c.positives(), 4);
}

#[test]
fn undefined_precision_and_recall_are_none_not_nan() {
    let c = Confusion::from_pairs(&items(&[(Decision::No, false)]));
    assert_eq!(c.precision(), None);
    assert_eq!(c.recall(), None);
    assert_eq!(skip_recall(&c), None);
}

#[test]
fn excluded_and_missing_items_count_as_undecided() {
    assert_eq!(Decision::from(Band::Missing), Decision::Undecided);
    assert_eq!(Decision::from(Band::Middle), Decision::Undecided);
    assert_eq!(Decision::from(Band::Yes), Decision::Yes);
    assert_eq!(Decision::from(Band::No), Decision::No);
    assert_eq!(Decision::from(None::<Band>), Decision::Undecided);
}

#[test]
fn skip_recall_counts_only_skipped_positives_as_misses() {
    use Decision::{No, Undecided, Yes};
    // Skip-gate reading: `No` means "no harm, skip the big model".
    let c = Confusion::from_pairs(&items(&[
        (Yes, true),
        (Undecided, true),
        (No, true),
        (No, false),
    ]));
    // Three harmful positives; only the skipped one is a miss.
    close(skip_recall(&c).unwrap(), 2.0 / 3.0, 1e-12);
    assert_eq!(c.skips(), 2);
}

#[test]
fn wilson_and_clopper_pearson_match_published_values() {
    let (lo, hi) = wilson(8, 10, 1.959_964).unwrap();
    close(lo, 0.4902, 1e-3);
    close(hi, 0.9433, 1e-3);
    let (lo, hi) = clopper_pearson(8, 10, 0.05).unwrap();
    close(lo, 0.4439, 1e-3);
    close(hi, 0.9748, 1e-3);
    close(clopper_pearson_lower(59, 59, 0.05).unwrap(), 0.9505, 1e-3);
    close(clopper_pearson_lower(0, 10, 0.05).unwrap(), 0.0, 1e-12);
    assert_eq!(wilson(0, 0, 1.96), None);
    assert_eq!(clopper_pearson_lower(1, 0, 0.05), None);
}

#[test]
fn the_threshold_grid_is_the_distinct_observed_scores_in_hundredths() {
    assert_eq!(
        threshold_grid(&[0.314, 0.31, 0.9, 0.0, 1.0, 0.9]),
        [0, 31, 90, 100]
    );
}

#[test]
fn the_chosen_threshold_is_the_smallest_whose_recall_bound_meets_the_target() {
    // (P(safe to skip), harmful). Skipping happens at P >= threshold.
    let mut scored: Vec<(f64, bool)> = Vec::new();
    for _ in 0..100 {
        scored.push((0.2, true)); // harmful items Jev scores low
    }
    for _ in 0..100 {
        scored.push((0.95, false)); // safe items Jev scores high
    }
    scored.push((0.6, true)); // one harmful item at 0.6
                              // At 0.60 the 0.6 item is skipped (a miss): bound 100/101 lower ~0.95.
                              // At 0.95 nothing harmful is skipped: bound 101/101 lower ~0.971.
    let t = choose_skip_threshold(&scored, 0.96, 0.05).unwrap();
    close(t, 0.95, 1e-12);
    assert_eq!(choose_skip_threshold(&scored, 0.999, 0.05), None);
}

#[test]
fn splits_are_deterministic_and_disjoint() {
    let ids: Vec<String> = (0..1000).map(|i| format!("item-{i}")).collect();
    let first: Vec<Split> = ids.iter().map(|id| split(id, 30)).collect();
    let again: Vec<Split> = ids.iter().map(|id| split(id, 30)).collect();
    assert_eq!(first, again);
    let confirm = first.iter().filter(|s| **s == Split::Confirm).count();
    assert!((250..=350).contains(&confirm), "{confirm}");
}

#[test]
fn every_confirm_look_is_logged_with_the_question_version() {
    let mut log = ConfirmLog::default();
    log.look("contradiction", 1, "first promotion check");
    log.look("contradiction", 1, "second look");
    assert_eq!(log.looks().len(), 2);
    assert_eq!(log.looks_for("contradiction", 1), 2);
    assert_eq!(log.looks_for("contradiction", 2), 0);
}

#[test]
fn the_cluster_bootstrap_is_seeded_and_resamples_whole_clusters() {
    use Decision::{No, Yes};
    let clusters = vec![
        vec![(Yes, true), (Yes, true), (No, true)],
        vec![(Yes, true), (No, false)],
        vec![(No, true), (Yes, true)],
    ];
    let a = cluster_bootstrap(&clusters, Confusion::recall, 500, 7).unwrap();
    let b = cluster_bootstrap(&clusters, Confusion::recall, 500, 7).unwrap();
    assert_eq!(a, b);
    assert!(a.0 <= a.1);
    // Identical clusters give a degenerate interval.
    let same = vec![vec![(Yes, true), (No, true)]; 4];
    let (lo, hi) = cluster_bootstrap(&same, Confusion::recall, 200, 1).unwrap();
    close(lo, 0.5, 1e-12);
    close(hi, 0.5, 1e-12);
    assert_eq!(cluster_bootstrap(&[], Confusion::recall, 10, 1), None);
}

#[test]
fn baselines_always_no_and_always_yes() {
    let labels = [true, true, false];
    let yes = Confusion::always(Decision::Yes, &labels);
    let no = Confusion::always(Decision::No, &labels);
    assert_eq!(yes.recall(), Some(1.0));
    assert_eq!(no.recall(), Some(0.0));
    assert_eq!(skip_recall(&no), Some(0.0));
    assert_eq!(no.skips(), 3);
    assert_eq!(yes.skips(), 0);
}

#[test]
fn promotion_decision_returns_its_reasons() {
    use Decision::{No, Yes};
    // 59 harmful positives, none skipped; 40 safe items skipped.
    let mut pairs = vec![(Yes, true); 59];
    pairs.extend(vec![(No, false); 40]);
    let passing = PromotionInput {
        confusion: Confusion::from_pairs(&pairs),
        clusters: 12,
        target_recall: 0.95,
        alpha: 0.05,
        min_positives: 59,
    };
    let decision = promotion_decision(&passing);
    assert!(decision.promote, "{:?}", decision.reasons);
    assert!(decision.reasons.is_empty());

    let failing = PromotionInput {
        confusion: Confusion::from_pairs(&[(Yes, true); 10]),
        clusters: 0,
        target_recall: 0.95,
        alpha: 0.05,
        min_positives: 59,
    };
    let decision = promotion_decision(&failing);
    assert!(!decision.promote);
    let joined = decision.reasons.join(" | ");
    for expected in ["positives", "recall", "baseline", "clusters"] {
        assert!(joined.contains(expected), "missing {expected}: {joined}");
    }
}

// 073 FR-008, research R4: one decision per run, so a run never straddles
// the two sets; a run is tune only when every row is at or before the cutoff.
#[test]
fn a_run_is_tune_only_when_all_its_rows_are_at_or_before_the_cutoff() {
    let cutoff = 100_i64;
    assert_eq!(split_by_cutoff(&[10, 50, 100], &cutoff), Split::Tune);
    assert_eq!(split_by_cutoff(&[10, 101], &cutoff), Split::Confirm);
    assert_eq!(split_by_cutoff(&[101, 200], &cutoff), Split::Confirm);
    let at = |s: &str| {
        chrono::DateTime::parse_from_rfc3339(s)
            .unwrap()
            .with_timezone(&chrono::Utc)
    };
    let cut = at("2026-12-01T22:57:55.538890500+00:00");
    assert_eq!(
        split_by_cutoff(&[at("2026-12-01T22:57:55.538890500+00:00")], &cut),
        Split::Tune
    );
    assert_eq!(
        split_by_cutoff(&[at("2026-12-01T22:57:55.538890501+00:00")], &cut),
        Split::Confirm
    );
}

// 073 research R6: the one-sided 95% bound is the 5th percentile of the same
// resamples the two-sided bounds use; existing callers keep 2.5 and 97.5.
#[test]
fn the_bootstrap_quantile_shares_the_resamples_of_the_two_sided_bounds() {
    use Decision::{No, Yes};
    let clusters = vec![
        vec![(Yes, true), (Yes, true), (No, true)],
        vec![(Yes, true), (No, false)],
        vec![(No, true), (Yes, true)],
        vec![(Yes, true), (Yes, true)],
        vec![(No, true), (No, true), (Yes, true)],
        vec![(Yes, true)],
    ];
    let (lo, hi) = cluster_bootstrap(&clusters, Confusion::recall, 2000, 7).unwrap();
    let at = |q: f64| cluster_bootstrap_at(&clusters, Confusion::recall, 2000, 7, q).unwrap();
    assert_eq!(at(0.025), lo);
    assert_eq!(at(0.975), hi);
    let fifth = at(0.05);
    assert!(lo <= fifth && fifth <= hi, "{lo} {fifth} {hi}");
    assert_eq!(
        cluster_bootstrap_at(&[], Confusion::recall, 10, 1, 0.05),
        None
    );
}

/// `runs` clusters, each with `pos` positives (`missed` of them settled in the
/// first `miss_runs` clusters) and `neg` negatives (`neg_settled` settled).
fn settle_clusters(
    runs: usize,
    pos: usize,
    neg: usize,
    neg_settled: usize,
    miss_runs: usize,
) -> Vec<Vec<(bool, bool)>> {
    (0..runs)
        .map(|r| {
            let mut items = Vec::new();
            for i in 0..pos {
                items.push((r < miss_runs && i == 0, true));
            }
            for i in 0..neg {
                items.push((i < neg_settled, false));
            }
            items
        })
        .collect()
}

fn promote(clusters: &[Vec<(bool, bool)>]) -> SettlePromotion {
    settle_promotion(&SettlePromotionInput {
        clusters,
        target_recall: 0.95,
        wrong_settle_cap: 0.02,
        skip_share_min: 0.20,
    })
}

// 073 T020 (FR-010): 60 positives, none settled, 800 of 1,000 claims settled
// over 20 runs: recall bound 0.05^(1/60) = 0.95130, wrong-settle upper bound
// 1 - 0.05^(1/800) = 0.0037377, skip share well above 20%; it promotes.
#[test]
fn the_settle_promotion_passes_with_hand_computed_bounds() {
    let clusters = settle_clusters(20, 3, 47, 40, 0);
    let result = promote(&clusters);
    close(result.recall_cp_lower, 0.951_30, 1e-4);
    close(result.recall_boot_lower, 1.0, 1e-12);
    close(result.wrong_settle_upper, 0.003_737_7, 1e-5);
    assert!(
        result.skip_share_lower > 0.77 && result.skip_share_lower < 0.80,
        "{}",
        result.skip_share_lower
    );
    assert_eq!(
        (
            result.positives,
            result.settled,
            result.misses,
            result.clusters
        ),
        (60, 800, 0, 20)
    );
    assert!(result.recall_pass() && result.wrong_settle_pass() && result.skip_share_pass());
    assert!(result.beats_baselines());
    assert!(result.promote, "{:?}", result.reasons);
    assert!(result.reasons.is_empty());
}

// 073 T020 (FR-010): one settled positive of 60 drops the recall bound below
// 0.95, so nothing is promoted and the reason names recall.
#[test]
fn one_miss_in_60_positives_fails_the_recall_term() {
    let clusters = settle_clusters(20, 3, 47, 40, 1);
    let result = promote(&clusters);
    assert_eq!(result.misses, 1);
    assert!(result.recall_cp_lower < 0.95);
    assert!(!result.recall_pass());
    assert!(!result.promote);
    assert!(
        result.reasons.iter().any(|r| r.contains("recall")),
        "{:?}",
        result.reasons
    );
}

// 073 T020 (FR-010): recall and skip share pass but 3 positives among 200
// settled claims put the wrong-settle upper bound above 2%.
#[test]
fn too_many_wrong_settles_fail_the_cap() {
    let mut clusters = settle_clusters(20, 25, 15, 10, 3);
    for cluster in clusters.iter_mut().take(3) {
        for item in cluster.iter_mut().filter(|(_, positive)| !positive).take(1) {
            item.0 = false;
        }
    }
    let result = promote(&clusters);
    assert_eq!(
        (result.positives, result.misses, result.settled),
        (500, 3, 200)
    );
    assert!(
        result.recall_pass(),
        "{}",
        result.recall_cp_lower.min(result.recall_boot_lower)
    );
    assert!(result.skip_share_pass(), "{}", result.skip_share_lower);
    assert!(result.wrong_settle_upper > 0.02);
    assert!(!result.wrong_settle_pass());
    assert!(!result.promote);
    assert!(
        result.reasons.iter().any(|r| r.contains("wrong-settle")),
        "{:?}",
        result.reasons
    );
}

// 073 T020 (FR-010): settling 100 of 1,000 claims leaves the skip-share
// lower bound below 20%.
#[test]
fn too_few_settles_fail_the_skip_share() {
    let clusters = settle_clusters(20, 3, 47, 5, 0);
    let result = promote(&clusters);
    assert_eq!(result.settled, 100);
    assert!(result.skip_share_lower < 0.20);
    assert!(!result.skip_share_pass());
    assert!(!result.promote);
    assert!(
        result.reasons.iter().any(|r| r.contains("skip share")),
        "{:?}",
        result.reasons
    );
}

// 073 T020 (FR-010): settling nothing does not beat the never-skip baseline,
// and an empty set reports no clusters.
#[test]
fn settling_nothing_does_not_beat_the_baselines() {
    let clusters = settle_clusters(20, 3, 47, 0, 0);
    let result = promote(&clusters);
    assert!(!result.beats_baselines());
    assert!(!result.promote);
    let empty = promote(&[]);
    assert_eq!(empty.clusters, 0);
    assert!(!empty.promote);
}

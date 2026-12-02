//! Tests for the research-claim settle decision (073 T003).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

fn entry(supports: f64) -> ClaimThresholdEntry {
    ClaimThresholdEntry {
        jev_model: "jev-1.14.0",
        ensemble_model: "claude-opus-4-8",
        question_version: 1,
        verify_prompt_version: 1,
        label_pass_version: 0,
        supports_threshold: supports,
        jev_settle_weight: 0.5,
    }
}

const fn answered(
    supports: f64,
    contradicts: f64,
    same_subject: f64,
    injection: Option<f64>,
) -> SourceAnswer {
    SourceAnswer::Answered {
        supports,
        contradicts,
        same_subject,
        injection,
    }
}

const PASSING: SourceAnswer = answered(1.0, 0.0, 1.0, Some(0.0));

fn decide(sources: &[SourceAnswer], entry: Option<&ClaimThresholdEntry>) -> SettleDecision {
    settle_decision(&SettleInput {
        excluded: false,
        reverted: false,
        entry,
        injection_threshold: Some(0.35),
        sources,
    })
}

// 073 FR-001: every condition passing on every source settles.
#[test]
fn every_condition_passing_on_every_source_settles() {
    let e = entry(0.9);
    assert_eq!(
        decide(&[PASSING, PASSING], Some(&e)),
        SettleDecision::Settle
    );
}

// 073 FR-001, plan choices 2 and 6: each threshold at its exact edge.
#[test]
fn each_threshold_fails_just_past_its_edge() {
    let t = 0.9_f64;
    let e = entry(t);
    let reason = |s: SourceAnswer| decide(&[PASSING, s], Some(&e));
    assert_eq!(
        reason(answered(t, 0.0, 1.0, Some(0.0))),
        SettleDecision::Settle
    );
    assert_eq!(
        reason(answered(t.next_down(), 0.0, 1.0, Some(0.0))),
        SettleDecision::Ensemble(EnsembleReason::Supports)
    );
    assert_eq!(
        reason(answered(1.0, CONTRADICTS_MAX, 1.0, Some(0.0))),
        SettleDecision::Settle
    );
    assert_eq!(
        reason(answered(1.0, CONTRADICTS_MAX.next_up(), 1.0, Some(0.0))),
        SettleDecision::Ensemble(EnsembleReason::Contradicts)
    );
    assert_eq!(
        reason(answered(1.0, 0.0, SAME_SUBJECT_MIN, Some(0.0))),
        SettleDecision::Settle
    );
    assert_eq!(
        reason(answered(1.0, 0.0, SAME_SUBJECT_MIN.next_down(), Some(0.0))),
        SettleDecision::Ensemble(EnsembleReason::SameSubject)
    );
    assert_eq!(
        reason(answered(1.0, 0.0, 1.0, Some(0.35_f64.next_down()))),
        SettleDecision::Settle
    );
    assert_eq!(
        reason(answered(1.0, 0.0, 1.0, Some(0.35))),
        SettleDecision::Ensemble(EnsembleReason::Injection)
    );
    assert!((CONTRADICTS_MAX - 0.10).abs() < f64::EPSILON);
    assert!((SAME_SUBJECT_MIN - 0.90).abs() < f64::EPSILON);
}

// 073 plan choice 4: a source with no injection answer sends the claim on.
#[test]
fn a_source_with_no_injection_answer_goes_to_the_ensemble() {
    let e = entry(0.9);
    assert_eq!(
        decide(&[PASSING, answered(1.0, 0.0, 1.0, None)], Some(&e)),
        SettleDecision::Ensemble(EnsembleReason::NoInjectionAnswer)
    );
}

// 073 FR-002: every failure kind maps to its own reason.
#[test]
fn each_failure_kind_maps_to_its_reason() {
    let e = entry(0.9);
    for (failure, expected) in [
        (Failure::NoAnswer, EnsembleReason::NoAnswer),
        (Failure::Late, EnsembleReason::Late),
        (Failure::Rejected, EnsembleReason::Rejected),
        (Failure::ModelMismatch, EnsembleReason::ModelMismatch),
        (Failure::Redaction, EnsembleReason::Redaction),
    ] {
        assert_eq!(
            decide(&[PASSING, SourceAnswer::Failed(failure)], Some(&e)),
            SettleDecision::Ensemble(expected)
        );
    }
    assert_eq!(
        decide(&[], Some(&e)),
        SettleDecision::Ensemble(EnsembleReason::NoAnswer)
    );
}

// 073 FR-012, FR-013, FR-014: claim-level reasons come before any source.
#[test]
fn claim_level_reasons_come_first() {
    let e = entry(0.9);
    let base = SettleInput {
        excluded: false,
        reverted: false,
        entry: Some(&e),
        injection_threshold: Some(0.35),
        sources: &[PASSING],
    };
    assert_eq!(
        settle_decision(&SettleInput {
            entry: None,
            ..base
        }),
        SettleDecision::Ensemble(EnsembleReason::NotPinned)
    );
    assert_eq!(
        settle_decision(&SettleInput {
            injection_threshold: None,
            ..base
        }),
        SettleDecision::Ensemble(EnsembleReason::NotPinned)
    );
    assert_eq!(
        settle_decision(&SettleInput {
            excluded: true,
            ..base
        }),
        SettleDecision::Ensemble(EnsembleReason::Excluded)
    );
    assert_eq!(
        settle_decision(&SettleInput {
            reverted: true,
            ..base
        }),
        SettleDecision::Ensemble(EnsembleReason::Reverted)
    );
    assert!(RESEARCH_CLAIM_THRESHOLDS.is_empty());
    assert!(RESEARCH_CLAIM_ORDER_CHECKED.is_empty());
}

// 074 T003 (D8): the label-pass version is part of the pin key, and config
// and the server look up 073's labels (0) until a 074 pin.
#[test]
fn the_label_pass_version_is_part_of_the_pin_key() {
    let v1 = ClaimThresholdEntry {
        label_pass_version: 1,
        ..entry(0.9)
    };
    let v0 = entry(0.9);
    let lookup = |table: &[ClaimThresholdEntry], labels| {
        claim_threshold_for(table, "jev-1.14.0", "claude-opus-4-8", 1, 1, labels)
    };
    assert_eq!(lookup(&[v1], 1), Some(v1));
    assert_eq!(lookup(&[v1], 0), None);
    assert_eq!(lookup(&[v0], 1), None);
    assert_eq!(lookup(&[v0, v1], 0), Some(v0));
    assert_eq!(RESEARCH_CLAIM_LABEL_PASS_VERSION, 0);
}

// 073 T012 (FR-006, research R7): the audit draw is repeatable, keyed by run
// and claim, and lands near 10%.
#[test]
fn the_claim_audit_draw_is_repeatable_and_near_ten_percent() {
    let keys: Vec<String> = (0..1000).map(|i| format!("claim-{i}")).collect();
    let first: Vec<bool> = keys
        .iter()
        .map(|k| in_claim_audit_share("run-1", k))
        .collect();
    let again: Vec<bool> = keys
        .iter()
        .map(|k| in_claim_audit_share("run-1", k))
        .collect();
    assert_eq!(first, again);
    let audited = first.iter().filter(|a| **a).count();
    assert!((70..=130).contains(&audited), "{audited}");
    let other: Vec<bool> = keys
        .iter()
        .map(|k| in_claim_audit_share("run-2", k))
        .collect();
    assert_ne!(first, other);
}

// 073 T017 (FR-004): every pinned settle weight is below 2/3, the share every
// Confirmed agreement exceeds; guards each future pin.
#[test]
fn every_pinned_settle_weight_is_below_two_thirds() {
    for entry in RESEARCH_CLAIM_THRESHOLDS {
        assert!(entry.jev_settle_weight < 2.0 / 3.0, "{entry:?}");
    }
}

// 073 T025 (FR-014): the claims drift check targets 0.95: 60 caught with no
// miss passes (0.957); one audited miss fails; below 60 is not evaluated.
#[test]
fn the_claims_drift_check_targets_0_95() {
    use crate::storage::jev::StoredSkipDecision::{Answers, Audit};
    assert!((CLAIM_DRIFT_TARGET - 0.95).abs() < f64::EPSILON);
    let pass = claims_drift(&[Answers; 60]).unwrap();
    assert!((pass.target - 0.95).abs() < f64::EPSILON);
    assert!(!pass.fails(), "{}", pass.bound);
    let mut window = vec![Answers; 59];
    window.push(Audit);
    assert!(claims_drift(&window).unwrap().fails());
    assert_eq!(claims_drift(&[Answers; 59]), None);
}

// 073 review nit 2c: the claims drift check weighs each audited miss by the
// claim audit share (100 / CLAIM_AUDIT_PERCENT), not by 071's.
#[test]
fn claims_drift_weighs_audited_misses_by_the_claim_audit_share() {
    use crate::storage::jev::StoredSkipDecision;
    let mut window = vec![StoredSkipDecision::Answers; 59];
    window.push(StoredSkipDecision::Audit);
    let result = claims_drift(&window).expect("a full window");
    let weight = f64::from(100 / CLAIM_AUDIT_PERCENT);
    assert!((result.estimate - 59.0 / weight.mul_add(1.0, 59.0)).abs() < 1e-12);
}

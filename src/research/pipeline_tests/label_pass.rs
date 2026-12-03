//! 074: label-only verify passes bring each claim to four votes while the
//! run measures, without changing the live result (FR-001, FR-008).

use super::label_support::*;
use super::*;
use crate::telemetry::{JevShadow, NonModelUsage, PageCounts, SearchCost};

// 074 T005 (FR-001): while measuring, each claim gets 4 - verify_k label
// passes beside its live passes: four verify calls at every depth.
#[tokio::test]
async fn each_depth_adds_label_passes_to_four_votes_per_claim() {
    for depth in DEPTHS {
        let ran = run_depth(depth, true).await;
        for claim in CLAIMS {
            assert_eq!(verify_calls(&ran.client, claim), 4, "{depth:?}: {claim}");
        }
    }
}

// 074 T005 (FR-008, SC-003): the live verdicts, supports, confidences,
// refutation rate and token totals are the same with and without label
// passes, although every label pass refutes.
#[tokio::test]
async fn label_passes_leave_the_live_result_unchanged() {
    for depth in DEPTHS {
        let measured = run_depth(depth, true).await;
        let plain = run_depth(depth, false).await;
        assert_eq!(measured.value, plain.value, "{depth:?}");
        // Review finding 4: every label pass did refute, so the comparison
        // above is not vacuous.
        let refuted_log = measured.refuted.lock().unwrap();
        for claim in CLAIMS {
            let refutes = refuted_log.iter().filter(|p| p.contains(claim)).count();
            assert_eq!(
                refutes,
                usize::from(4 - depth.tier().verify_k),
                "{depth:?}: {claim}"
            );
        }
    }
}

// 074 T005 (FR-001a): outside the measuring window no label pass runs.
#[tokio::test]
async fn outside_the_window_no_label_pass_runs() {
    for depth in DEPTHS {
        let ran = run_depth(depth, false).await;
        for claim in CLAIMS {
            assert_eq!(
                verify_calls(&ran.client, claim),
                usize::from(depth.tier().verify_k),
                "{depth:?}: {claim}"
            );
        }
    }
}

// 074 review finding 3: the research verify template has no lens slot, so a
// claim's label passes send the same prompt as its live passes; adding one
// would make label passes repeat the live passes' lenses.
#[test]
fn the_research_verify_template_has_no_lens_slot() {
    let mut registry = ModeRegistry::new();
    crate::modes::verify::register(&mut registry, 3).unwrap();
    let mode = research_verify_mode(registry.get(crate::modes::verify::VERIFY_ID).unwrap());
    assert!(!mode.prompt_template.contains("<<lens>>"));
}

// 074 review finding 5: label passes are sized from the live passes that
// completed, so a deep claim whose first live pass failed (2 of 3 completed)
// gets two label passes and still reaches four votes.
#[tokio::test]
async fn a_failed_live_pass_is_made_up_by_label_passes() {
    let case = Case {
        measuring: true,
        fail_first: true,
        ..Case::default()
    };
    let ran = run_with(Depth::Deep, case).await;
    for claim in CLAIMS {
        assert_eq!(verify_calls(&ran.client, claim), 5, "{claim}");
        let refutes = ran
            .refuted
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.contains(claim))
            .count();
        assert_eq!(refutes, 2, "{claim}");
    }
}

// 074 T009 (SC-003): label passes that fail leave the result identical to a
// run without label passes, at every depth.
#[tokio::test]
async fn failing_label_passes_leave_the_result_unchanged() {
    for depth in DEPTHS {
        let case = Case {
            measuring: true,
            fail_labels: true,
            ..Case::default()
        };
        let measured = run_with(depth, case).await;
        let plain = run_depth(depth, false).await;
        assert_eq!(measured.value, plain.value, "{depth:?}");
    }
}

// 074 T009 (SC-003): label passes abandoned at the 120 s wait leave the
// result identical to a run without label passes.
#[tokio::test(start_paused = true)]
async fn timed_out_label_passes_leave_the_result_unchanged() {
    let refuted: Refuted = Arc::default();
    let client = label_client(1, Case::default(), &refuted);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(claim_jev());
    deps.label_verify_client = Arc::new(HangingClient::default());
    let rows = JevShadow::with_run_id("run-label-1");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    let (result, _) = run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    )
    .await
    .unwrap();
    let mut measured = serde_json::to_value(&result).unwrap();
    measured["stats"]
        .as_object_mut()
        .unwrap()
        .remove("elapsed_ms");
    let plain = run_depth(Depth::Quick, false).await;
    assert_eq!(measured, plain.value);
}

// 074 review finding 3: label passes start only for claims whose Jev row is
// an answered call; a claim whose Jev call failed keeps its live votes only.
#[tokio::test]
async fn claims_without_an_answered_jev_row_get_no_label_passes() {
    let case = Case {
        measuring: true,
        jev_fails_on: Some("a solo claim"),
        ..Case::default()
    };
    let ran = run_with(Depth::Quick, case).await;
    assert_eq!(verify_calls(&ran.client, "the shared claim holds"), 4);
    assert_eq!(verify_calls(&ran.client, "a solo claim"), 1);
    let solo = label_of(&ran.rows, "a solo claim");
    assert!(solo.get("label_pass_version").is_none());
}

//! 074: label-only verify passes bring each claim to four votes while the
//! run measures, without changing the live result (FR-001, FR-008).

use super::*;
use crate::telemetry::{JevShadow, NonModelUsage, PageCounts, SearchCost};

const CLAIMS: [&str; 2] = ["the shared claim holds", "a solo claim"];

/// Refuted answers given, by prompt (074 review finding 4).
type Refuted = Arc<std::sync::Mutex<Vec<String>>>;

/// A claim's first `live` verify calls (the live passes) answer supported and
/// any later call refuted, so a label pass leaking into the live result would
/// change it; with `fail_first`, a claim's first call is an invalid refutation
/// (no named error), so that live pass fails. Refuted answers go to `refuted`.
fn label_client(live: usize, fail_first: bool, refuted_log: &Refuted) -> Arc<ScriptedClient> {
    let refuted_log = Arc::clone(refuted_log);
    scripted(
        scope_value(),
        |prompt| {
            if prompt.contains("example.com/a") {
                json!({ "claims": ["the shared claim holds"] })
            } else {
                json!({ "claims": ["the shared claim holds", "a solo claim"] })
            }
        },
        move |prompt, nth| {
            if fail_first && nth == 0 {
                json!({ "verdict": "refuted", "findings": [] })
            } else if nth < live {
                supported()
            } else {
                refuted_log.lock().unwrap().push(prompt.to_string());
                refuted("label pass")
            }
        },
        |_| json!({ "answer": "Shared holds [s1][s2]; solo noted [s2].", "gaps": [], "gap_targets": [] }),
    )
}

/// One run at `depth`, measuring or not; the result without its elapsed time,
/// the client that saw every prompt, and the refuted answers given.
async fn run_depth(depth: Depth, measuring: bool) -> (Value, Arc<ScriptedClient>, Refuted) {
    run_with(depth, measuring, false).await
}

async fn run_with(
    depth: Depth,
    measuring: bool,
    fail_first: bool,
) -> (Value, Arc<ScriptedClient>, Refuted) {
    let refuted_log: Refuted = Arc::default();
    let client = label_client(usize::from(depth.tier().verify_k), fail_first, &refuted_log);
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    let rows = JevShadow::with_run_id("run-label-1");
    if measuring {
        rows.set_claims_measuring();
    }
    let (result, _) = run_at(
        &deps,
        &params("does it hold?", Some(depth)),
        deps.concurrency,
        &SearchCost::default(),
        &PageCounts::default(),
        &NonModelUsage::default(),
        &rows,
    )
    .await
    .unwrap();
    let mut value = serde_json::to_value(&result).unwrap();
    value["stats"].as_object_mut().unwrap().remove("elapsed_ms");
    (value, client, refuted_log)
}

/// Verify calls made for `claim`.
fn verify_calls(client: &ScriptedClient, claim: &str) -> usize {
    client
        .prompts
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("adversarial fact-checker") && p.contains(claim))
        .count()
}

const DEPTHS: [Depth; 3] = [Depth::Quick, Depth::Standard, Depth::Deep];

// 074 T005 (FR-001): while measuring, each claim gets 4 - verify_k label
// passes beside its live passes: four verify calls at every depth.
#[tokio::test]
async fn each_depth_adds_label_passes_to_four_votes_per_claim() {
    for depth in DEPTHS {
        let (_, client, _) = run_depth(depth, true).await;
        for claim in CLAIMS {
            assert_eq!(verify_calls(&client, claim), 4, "{depth:?}: {claim}");
        }
    }
}

// 074 T005 (FR-008, SC-003): the live verdicts, supports, confidences,
// refutation rate and token totals are the same with and without label
// passes, although every label pass refutes.
#[tokio::test]
async fn label_passes_leave_the_live_result_unchanged() {
    for depth in DEPTHS {
        let (measured, _, refuted_log) = run_depth(depth, true).await;
        let (plain, _, _) = run_depth(depth, false).await;
        assert_eq!(measured, plain, "{depth:?}");
        // Review finding 4: every label pass did refute, so the comparison
        // above is not vacuous.
        let refuted_log = refuted_log.lock().unwrap();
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
        let (_, client, _) = run_depth(depth, false).await;
        for claim in CLAIMS {
            assert_eq!(
                verify_calls(&client, claim),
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
    let (_, client, refuted_log) = run_with(Depth::Deep, true, true).await;
    for claim in CLAIMS {
        assert_eq!(verify_calls(&client, claim), 5, "{claim}");
        let refutes = refuted_log
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.contains(claim))
            .count();
        assert_eq!(refutes, 2, "{claim}");
    }
}

//! 074: the claim rows and question versions a measuring run records (T007,
//! T008, T011, review findings 1, 4 and 10).

use super::label_support::*;
use super::*;
use crate::storage::jev::JevRecord;
use crate::telemetry::{JevShadow, NonModelUsage, PageCounts, SearchCost};
use std::time::Duration as StdDuration;

// 074 T007 (FR-001, data-model §1): a measuring run's claim rows carry the
// label-pass version and four-vote counts (live plus label votes), beside
// the unchanged live counts.
#[tokio::test]
async fn measuring_rows_carry_four_vote_counts() {
    for depth in DEPTHS {
        let live = u64::from(depth.tier().verify_k);
        let ran = run_depth(depth, true).await;
        for claim in CLAIMS {
            let label = label_of(&ran.rows, claim);
            assert_eq!(label["label_pass_version"], 1, "{depth:?}: {claim}");
            assert_eq!(label["label_votes_supported"], live, "{depth:?}: {claim}");
            assert_eq!(label["label_votes_refuted"], 4 - live, "{depth:?}: {claim}");
            assert_eq!(label["label_votes_completed"], 4, "{depth:?}: {claim}");
            assert_eq!(label["votes_completed"], live, "{depth:?}: {claim}");
            assert_eq!(label["votes_refuted"], 0, "{depth:?}: {claim}");
        }
    }
}

// 074 T007 (FR-003): label passes that fail leave the claim with only its
// live votes completed, so the measurement leaves it out.
#[tokio::test]
async fn failed_label_passes_leave_fewer_than_four_votes() {
    let case = Case {
        measuring: true,
        fail_labels: true,
        ..Case::default()
    };
    let ran = run_with(Depth::Quick, case).await;
    for claim in CLAIMS {
        let label = label_of(&ran.rows, claim);
        assert_eq!(label["label_pass_version"], 1, "{claim}");
        assert_eq!(label["label_votes_completed"], 1, "{claim}");
        assert_eq!(label["label_votes_supported"], 1, "{claim}");
    }
}

// 074 T007 (FR-001a): outside the measuring window the rows are 073's, with
// no label-vote fields.
#[tokio::test]
async fn rows_outside_the_window_have_no_label_vote_fields() {
    let ran = run_depth(Depth::Standard, false).await;
    for claim in CLAIMS {
        let label = label_of(&ran.rows, claim);
        for field in [
            "label_pass_version",
            "label_votes_supported",
            "label_votes_refuted",
            "label_votes_completed",
        ] {
            assert!(label.get(field).is_none(), "{claim}: {field}");
        }
    }
}

// 074 T007 review finding 1: a measuring run cancelled while it waits on its
// label passes still leaves exactly one row per verified claim in the run's
// accumulator (without label-vote fields), as before T007.
#[tokio::test]
async fn a_cancelled_measuring_run_keeps_its_claim_rows() {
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
    let hanging = Arc::new(HangingClient::default());
    deps.label_verify_client = hanging.clone();
    let rows = JevShadow::with_run_id("run-label-cancel");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    {
        let run = run_at(
            &deps,
            &query,
            deps.concurrency,
            &search_cost,
            &pages,
            &non_model,
            &rows,
        );
        tokio::pin!(run);
        let mut waiting = false;
        for _ in 0..10_000 {
            tokio::select! {
                biased;
                _ = &mut run => panic!("the run should wait on its label passes"),
                () = tokio::task::yield_now() => {}
            }
            let label_calls = hanging.calls.load(std::sync::atomic::Ordering::SeqCst);
            if label_calls >= 1 && client.count_containing("executive synthesis") > 0 {
                waiting = true;
                break;
            }
        }
        assert!(waiting, "the run never reached its label wait");
        for _ in 0..50 {
            tokio::select! {
                biased;
                _ = &mut run => panic!("the run should wait on its label passes"),
                () = tokio::task::yield_now() => {}
            }
        }
    }
    let kept = rows.take();
    for claim in CLAIMS {
        let label = label_of(&kept, claim);
        assert!(label.get("label_pass_version").is_none(), "{claim}");
    }
}

// 074 T008 (plan D1): label passes still running 120 s after the live result
// is ready are abandoned and aborted; the run returns, and each claim's row
// records only its live votes (fewer than four).
#[tokio::test(start_paused = true)]
async fn label_passes_past_the_wait_limit_are_abandoned() {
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
    let hanging = Arc::new(HangingClient::default());
    deps.label_verify_client = hanging.clone();
    let rows = JevShadow::with_run_id("run-label-wait");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    let started = tokio::time::Instant::now();
    let run = run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    );
    let returned = tokio::time::timeout(StdDuration::from_secs(600), run).await;
    assert!(returned.is_ok(), "the run waited past its label-pass limit");
    assert!(returned.unwrap().is_ok());
    let waited = started.elapsed();
    assert!(
        waited >= StdDuration::from_secs(120) && waited < StdDuration::from_secs(130),
        "{waited:?}"
    );
    tokio::task::yield_now().await;
    // Review finding 2: up to LABEL_CALLS_WAIT label calls once the live
    // result is ready; every one started is aborted at the limit.
    let started_calls = crate::research::label_pass::LABEL_CALLS_WAIT;
    assert_eq!(
        hanging.calls.load(std::sync::atomic::Ordering::SeqCst),
        started_calls
    );
    assert_eq!(
        hanging.dropped.load(std::sync::atomic::Ordering::SeqCst),
        started_calls
    );
    let kept = rows.take();
    for claim in CLAIMS {
        let label = label_of(&kept, claim);
        assert_eq!(label["label_pass_version"], 1, "{claim}");
        assert_eq!(label["label_votes_completed"], 1, "{claim}");
    }
}

// 074 T011 (FR-004, plan D3): while measuring, one Jev request per claim asks
// version 1 (relation_n, same_subject_n) and version 2 (relation2_n), each
// answer recorded with its version; outside the window the questions are
// 073's; the redacted state is the same either way.
#[tokio::test]
async fn measuring_requests_ask_both_question_versions() {
    let slow = |measuring| Case {
        measuring,
        verify_delay: Some(std::time::Duration::from_millis(20)),
        ..Case::default()
    };
    let measured = run_with(Depth::Standard, slow(true)).await;
    let plain = run_with(Depth::Standard, slow(false)).await;
    for claim in CLAIMS {
        let m = rows_of(&measured.rows, claim)[0];
        let p = rows_of(&plain.rows, claim)[0];
        let sources = m.source_ids.as_ref().unwrap().len();
        let mut v1: Vec<(String, u64, bool)> = Vec::new();
        for n in 1..=sources {
            v1.push((format!("relation_{n}"), 1, true));
            v1.push((format!("same_subject_{n}"), 1, true));
        }
        let mut both = v1.clone();
        for n in 1..=sources {
            both.push((format!("relation2_{n}"), 2, true));
        }
        assert_eq!(asked(p), v1, "{claim}: outside the window");
        assert_eq!(asked(m), both, "{claim}: measuring");
        assert_eq!(m.state_json, p.state_json, "{claim}: state");
        assert_eq!(m.redaction_count, p.redaction_count, "{claim}: redaction");
    }
}

// 074 review finding 10: while measuring, version 2 goes in its own Jev
// request; version 1's request is exactly the one a non-measuring run sends,
// and the row's input tokens cover both requests.
#[tokio::test]
async fn version_2_is_asked_in_its_own_request() {
    let (measured, measured_rows) = quick_requests(true).await;
    let (plain, plain_rows) = quick_requests(false).await;
    for claim in CLAIMS {
        let claim_json = format!("\"claim\":\"{claim}\"");
        let of = |log: &[(String, Vec<(String, u32)>)]| -> Vec<(String, Vec<(String, u32)>)> {
            log.iter()
                .filter(|(s, _)| s.contains(&claim_json))
                .cloned()
                .collect()
        };
        let (m, p) = (of(&measured), of(&plain));
        assert_eq!(p.len(), 1, "{claim}: one request outside the window");
        assert_eq!(m.len(), 2, "{claim}: two requests while measuring");
        let v1 = m
            .iter()
            .find(|(_, qs)| qs.iter().all(|(_, v)| *v == 1))
            .unwrap();
        let v2 = m
            .iter()
            .find(|(_, qs)| qs.iter().all(|(_, v)| *v == 2))
            .unwrap();
        assert_eq!(v1, &p[0], "{claim}: version 1's request is 073's");
        assert!(
            v2.1.iter().all(|(id, _)| id.starts_with("relation2_")),
            "{claim}"
        );
        assert_eq!(v2.0, p[0].0, "{claim}: same redacted state");
        let tokens = |rows: &[JevRecord]| rows_of(rows, claim)[0].input_tokens;
        assert_eq!(tokens(&plain_rows), Some(300), "{claim}");
        assert_eq!(tokens(&measured_rows), Some(600), "{claim}");
    }
}

// 074 review finding 4: a measuring run that fails returns its error at once,
// aborting its label passes instead of waiting for them; its claim rows keep
// their label fields with only the live votes.
#[tokio::test(start_paused = true)]
async fn a_failed_run_returns_without_waiting_on_label_passes() {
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
    let hanging = Arc::new(HangingClient::default());
    deps.label_verify_client = hanging.clone();
    deps.synth_client = Arc::new(FailingClient {
        label: hanging.clone(),
    });
    let rows = JevShadow::with_run_id("run-label-fail");
    rows.set_claims_measuring();
    let query = params("does it hold?", Some(Depth::Quick));
    let (search_cost, pages, non_model) = (
        SearchCost::default(),
        PageCounts::default(),
        NonModelUsage::default(),
    );
    let started = tokio::time::Instant::now();
    let run = run_at(
        &deps,
        &query,
        deps.concurrency,
        &search_cost,
        &pages,
        &non_model,
        &rows,
    );
    let returned = tokio::time::timeout(StdDuration::from_secs(600), run).await;
    assert!(returned.is_ok(), "the failed run never returned");
    assert!(
        returned.unwrap().is_err(),
        "the synthesis failure is the run's error"
    );
    let waited = started.elapsed();
    assert!(waited < StdDuration::from_secs(120), "{waited:?}");
    tokio::task::yield_now().await;
    let calls = hanging.calls.load(std::sync::atomic::Ordering::SeqCst);
    assert!(calls >= 1);
    assert_eq!(
        hanging.dropped.load(std::sync::atomic::Ordering::SeqCst),
        calls
    );
    let kept = rows.take();
    for claim in CLAIMS {
        let label = label_of(&kept, claim);
        assert_eq!(label["label_pass_version"], 1, "{claim}");
        assert_eq!(label["label_votes_completed"], 1, "{claim}");
    }
}

// 074 T020 (plan D1): a measuring run meters its label passes apart from the
// research totals: six label calls at quick depth (two claims, three passes
// each), 10 input and 5 output tokens each, priced by the research-verify
// model; outside the window there is no label usage.
#[tokio::test]
async fn label_passes_are_metered_apart_from_the_research_totals() {
    let measured = run_depth(Depth::Quick, true).await;
    let model = deps_with(
        label_client(1, Case::default(), &Refuted::default()),
        search_returning(&[]),
        Arc::new(SystemClock),
    )
    .routing
    .model_for(crate::routing::CallSite::ResearchVerify)
    .to_string();
    assert_eq!(
        measured.label_usage,
        Some(crate::telemetry::LabelUsage {
            input_tokens: 60,
            output_tokens: 30,
            cost_usd: Some(crate::telemetry::cost_usd(&model, 60, 30)),
        })
    );
    let plain = run_depth(Depth::Quick, false).await;
    assert_eq!(plain.label_usage, None);
    assert_eq!(
        measured.value["stats"]["tokens"],
        plain.value["stats"]["tokens"]
    );
}

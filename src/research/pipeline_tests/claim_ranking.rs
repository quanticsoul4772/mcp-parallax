//! The claim ranking inside a whole run; its rules are tested in
//! `claim_rank.rs`.

use super::*;
use crate::traits::rerank::{MockReranker, RerankResult};

/// Two pages of twelve claims each: 24 against quick's cap of 20.
fn two_full_pages() -> Arc<ScriptedClient> {
    scripted(
        scope_value(),
        |prompt| {
            assert!(prompt.contains("Question: does it hold?"), "{prompt}");
            let page = if prompt.contains("Content of https://example.com/u1.") {
                "first"
            } else {
                "second"
            };
            let claims: Vec<String> = (1..=12).map(|i| format!("{page} page claim {i}")).collect();
            json!({ "claims": claims })
        },
        |_, _| supported(),
        |_| json!({ "answer": "Holds [s2].", "gaps": [], "gap_targets": [] }),
    )
}

/// Only the best-scored claims are verified; the rest are reported as ranked
/// out, not as dropped, and the ranking's tokens reach the run's usage.
#[tokio::test]
async fn a_run_verifies_only_its_top_ranked_claims() {
    let low = [
        "first page claim 1",
        "first page claim 2",
        "first page claim 3",
        "first page claim 4",
    ];
    let client = two_full_pages();
    let mut deps = deps_with(
        Arc::clone(&client),
        search_returning(&EIGHT[..2]),
        Arc::new(SystemClock),
    );
    let mut reranker = MockReranker::new();
    reranker
        .expect_rerank()
        .withf(|query, documents| {
            query == "does it hold?\ndoes it hold?\nsince when?" && documents.len() == 24
        })
        .times(1)
        .returning(move |_, documents| {
            let score = |d: &String| if low.contains(&d.as_str()) { 0.1 } else { 0.9 };
            Ok(RerankResult {
                scores: documents.iter().map(score).collect(),
                total_tokens: 321,
            })
        });
    reranker
        .expect_model_id()
        .return_const("rerank-3".to_string());
    deps.reranker = Some(Arc::new(reranker));

    let (result, usage) = run(&deps, &params("does it hold?", Some(Depth::Quick)))
        .await
        .unwrap();

    assert_eq!(client.count_containing("adversarial fact-checker"), 20);
    assert_eq!(result.key_findings.len(), 20);
    assert!(!result
        .key_findings
        .iter()
        .any(|f| low.contains(&f.claim.as_str())));
    assert_eq!(result.stats.claims_after_dedup, 24);
    assert_eq!(result.stats.claims_verified, 20);
    assert_eq!(result.stats.claims_ranked_out, 4);
    assert_eq!(result.stats.claims_dropped, 0);
    assert_eq!(result.stats.claim_rerank_skipped, None);
    assert!(!result.stats.stopped_early);
    let rerank_tokens: Vec<u64> = usage
        .iter()
        .filter(|(model, _)| *model == "rerank-3")
        .map(|(_, used)| used.input_tokens)
        .collect();
    assert_eq!(rerank_tokens, [321]);
}

/// A run already out of budget verifies nothing, so it pays for no ranking.
#[tokio::test]
async fn a_run_out_of_budget_does_not_rank() {
    let mut client = two_full_pages();
    Arc::get_mut(&mut client).unwrap().usage = (400, 0);
    let mut deps = deps_with(client, search_returning(&EIGHT[..2]), Arc::new(SystemClock));
    // No expectations: a call would panic.
    deps.reranker = Some(Arc::new(MockReranker::new()));
    let p = ResearchParams {
        constraints: Some(Constraints {
            budget_tokens: Some(1_000),
            ..Constraints::default()
        }),
        ..params("does it hold?", Some(Depth::Quick))
    };
    // Scope and both extractions spend 1200 of 1000.
    let (result, _) = run(&deps, &p).await.unwrap();
    assert!(result.stats.stopped_early);
    assert_eq!(result.stats.claims_after_dedup, 24);
    assert_eq!(result.stats.claims_verified, 0);
    assert_eq!(result.stats.claims_ranked_out, 0);
    assert_eq!(result.stats.claims_dropped, 24);
}

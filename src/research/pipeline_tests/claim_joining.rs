//! The same-meaning check inside a whole run; its rules are tested in
//! `same_meaning.rs`.

use super::*;
use crate::research::Support;

/// Each of two pages states one fact in its own words.
fn two_wordings() -> Arc<ScriptedClient> {
    scripted(
        scope_value(),
        |prompt| {
            let claim = if prompt.contains("Content of https://example.com/u1.") {
                "Readers never block the single writer"
            } else {
                "The single writer is never blocked by readers"
            };
            json!({ "claims": [claim] })
        },
        |_, _| supported(),
        |_| json!({ "answer": "Holds [s1].", "gaps": [], "gap_targets": [] }),
    )
}

async fn run_two_pages(client: Arc<ScriptedClient>) -> ResearchResult {
    let deps = deps_with(client, search_returning(&EIGHT[..2]), Arc::new(SystemClock));
    let (result, _) = run(&deps, &params("does it hold?", Some(Depth::Quick)))
        .await
        .unwrap();
    result
}

/// One fact in two wordings is one claim with two sources, so it is
/// confirmed; the verifier reads both sources' excerpts, once.
#[tokio::test]
async fn one_fact_in_two_wordings_is_confirmed() {
    let mut client = two_wordings();
    Arc::get_mut(&mut client).unwrap().same_pairs = json!([1]);
    let result = run_two_pages(Arc::clone(&client)).await;
    assert_eq!(result.key_findings.len(), 1);
    assert_eq!(result.key_findings[0].support, Support::Confirmed);
    assert_eq!(result.key_findings[0].sources, ["s1", "s2"]);
    assert_eq!(result.stats.claims_extracted, 2);
    assert_eq!(result.stats.claims_after_dedup, 1);
    assert_eq!(result.stats.claims_joined, 1);
    assert_eq!(result.stats.claim_join_skipped, None);
    assert_eq!(client.count_containing("adversarial fact-checker"), 1);
    let prompts = client.prompts.lock().unwrap();
    let verify = prompts
        .iter()
        .find(|p| p.contains("adversarial fact-checker"))
        .unwrap();
    assert!(
        verify.contains("[s1]") && verify.contains("[s2]"),
        "{verify}"
    );
    // 1 scope + 2 extract + 1 merge + 1 verify + 1 synthesis, at 10 + 5.
    assert_eq!(result.stats.tokens, 6 * 15);
}

/// Claims the check leaves apart stay single-source.
#[tokio::test]
async fn claims_the_check_leaves_apart_stay_unverified() {
    let result = run_two_pages(two_wordings()).await;
    assert_eq!(result.stats.claims_after_dedup, 2);
    assert!(result
        .key_findings
        .iter()
        .all(|f| f.support == Support::Unverified));
}

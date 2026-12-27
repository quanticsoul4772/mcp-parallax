//! Which claims are verified, and in what order.
//!
//! Verification is most of a run's cost, so when a run has more distinct
//! claims than its depth's cap they are reranked against the question and
//! only the top ones are verified. The order also decides which claims a
//! budget or deadline stop leaves out: the least useful, not (as before) the
//! last in the alphabet.
//!
//! A claim several sources state is ranked ahead of every single-source one:
//! only those can become `confirmed`, and they are few.

use crate::research::{claim_key, rerank, Claim, RunMeter, SourceRecord};
use crate::traits::rerank::Reranker;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// The claims to verify, most useful first.
pub struct Ranked {
    pub claims: Vec<Claim>,
    /// Claims left out by the cap.
    pub left_out: u32,
    /// Why a needed ranking did not run.
    pub skipped: Option<String>,
}

impl Ranked {
    /// Every claim, in merge order.
    pub const fn unranked(claims: Vec<Claim>, skipped: Option<String>) -> Self {
        Self {
            claims,
            left_out: 0,
            skipped,
        }
    }
}

/// Merge the sources' claims by [`claim_key`], and count them all.
/// Claims that differ in wording are left to [`crate::research::same_meaning`].
///
/// The order is the one used when nothing scores the claims: multi-source
/// claims first, then by the best place any source's list gave the claim
/// (extraction lists the most useful first), then by source.
pub fn merge(sources: &[SourceRecord]) -> (Vec<Claim>, u32) {
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut merged: Vec<(usize, Claim)> = Vec::new();
    let mut extracted = 0_u32;
    for source in sources {
        for (place, text) in source.claims.iter().enumerate() {
            extracted += 1;
            let at = *index.entry(claim_key(text)).or_insert_with(|| {
                merged.push((
                    place,
                    Claim {
                        text: text.clone(),
                        source_ids: Vec::new(),
                    },
                ));
                merged.len() - 1
            });
            let (best, claim) = &mut merged[at];
            *best = (*best).min(place);
            if !claim.source_ids.contains(&source.id) {
                claim.source_ids.push(source.id.clone());
            }
        }
    }
    merged.sort_by_key(|(place, claim)| (Reverse(corroborated(claim)), *place));
    let claims = merged.into_iter().map(|(_, claim)| claim).collect();
    (claims, extracted)
}

/// What claims are scored against: the question and the sub-questions a good
/// answer settles, so a claim that settles only one facet still ranks.
pub fn query(question: &str, sub_questions: &[String]) -> String {
    let mut query = question.trim().to_string();
    for sub_question in sub_questions {
        query.push('\n');
        query.push_str(sub_question);
    }
    query
}

/// Keep the `cap` claims to verify, best first.
///
/// Without a reranker, or with no more than `cap` claims, every claim is kept
/// in [`merge`] order. A failed ranking also keeps every claim, and says why:
/// a cut made without scores could drop the claims that matter.
pub async fn rank(
    reranker: Option<&dyn Reranker>,
    query: &str,
    claims: Vec<Claim>,
    cap: usize,
    time_left: std::time::Duration,
    meter: &RunMeter,
    non_model: &crate::telemetry::NonModelUsage,
) -> Ranked {
    let Some(reranker) = reranker.filter(|_| claims.len() > cap) else {
        return Ranked::unranked(claims, None);
    };
    let documents: Vec<String> = claims.iter().map(|claim| claim.text.clone()).collect();
    let scores =
        match rerank::scores(reranker, query, &documents, time_left, meter, non_model).await {
            Ok(scores) => scores,
            Err(reason) => return Ranked::unranked(claims, Some(reason)),
        };
    let mut ranking: Vec<(f32, Claim)> = scores.into_iter().zip(claims).collect();
    // Stable, so equal scores keep the merge order.
    ranking.sort_by(|(a_score, a), (b_score, b)| {
        corroborated(b)
            .cmp(&corroborated(a))
            .then(b_score.total_cmp(a_score))
    });
    let left_out = u32::try_from(ranking.len().saturating_sub(cap)).unwrap_or(u32::MAX);
    ranking.truncate(cap);
    Ranked {
        claims: ranking.into_iter().map(|(_, claim)| claim).collect(),
        left_out,
        skipped: None,
    }
}

/// Several sources state it.
pub const fn corroborated(claim: &Claim) -> bool {
    claim.source_ids.len() > 1
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use crate::telemetry::NonModelUsage;
    use crate::traits::rerank::{MockReranker, RerankResult};
    use std::time::Duration;

    fn source(id: &str, claims: &[&str]) -> SourceRecord {
        SourceRecord {
            id: id.to_string(),
            url: format!("https://example.com/{id}"),
            title: id.to_string(),
            fetched_at: String::new(),
            credibility: 0.5,
            claims: claims.iter().map(|c| (*c).to_string()).collect(),
            text: String::new(),
            truncated: false,
            relevance: None,
            injection_patterns: Vec::new(),
            jev_injection: None,
            jev_injection_probability: None,
        }
    }

    fn texts(claims: &[Claim]) -> Vec<&str> {
        claims.iter().map(|c| c.text.as_str()).collect()
    }

    /// Scores a claim by the number that ends its text.
    fn by_number() -> MockReranker {
        let mut reranker = MockReranker::new();
        reranker.expect_rerank().times(1).returning(|_, documents| {
            Ok(RerankResult {
                scores: documents
                    .iter()
                    .map(|d| d.rsplit(' ').next().unwrap().parse().unwrap())
                    .collect(),
                total_tokens: 7,
            })
        });
        reranker
            .expect_model_id()
            .return_const("rerank-3".to_string());
        reranker
    }

    async fn rank_with(reranker: &MockReranker, claims: Vec<Claim>, cap: usize) -> Ranked {
        rank(
            Some(reranker),
            "q",
            claims,
            cap,
            Duration::from_secs(5),
            &RunMeter::default(),
            &NonModelUsage::default(),
        )
        .await
    }

    /// Not alphabetical: shared claims lead, then each source's first claims.
    #[test]
    fn merge_orders_shared_claims_then_each_sources_first_claims() {
        let (claims, extracted) = merge(&[
            source("s1", &["zeta", "yankee", "Shared, claim"]),
            source("s2", &["bravo", "alpha", "shared claim"]),
        ]);
        assert_eq!(extracted, 6);
        assert_eq!(
            texts(&claims),
            ["Shared, claim", "zeta", "bravo", "yankee", "alpha"]
        );
        assert_eq!(claims[0].source_ids, ["s1", "s2"]);
    }

    /// One source repeating itself is not corroboration.
    #[test]
    fn a_claim_repeated_by_one_source_is_not_shared() {
        let (claims, extracted) = merge(&[source("s1", &["first", "again", "Again!"])]);
        assert_eq!(extracted, 3);
        assert_eq!(texts(&claims), ["first", "again"]);
        assert_eq!(claims[1].source_ids, ["s1"]);
    }

    #[tokio::test]
    async fn the_cap_keeps_the_best_scores_in_score_order() {
        let (claims, _) = merge(&[source("s1", &["a 1", "b 4", "c 2", "d 3"])]);
        let ranked = rank_with(&by_number(), claims, 2).await;
        assert_eq!(texts(&ranked.claims), ["b 4", "d 3"]);
        assert_eq!(ranked.left_out, 2);
        assert_eq!(ranked.skipped, None);
    }

    /// Only a claim with two sources can be confirmed, so a low score never
    /// drops one in favour of a single-source claim.
    #[tokio::test]
    async fn a_shared_claim_outranks_better_scored_single_source_claims() {
        let (claims, _) = merge(&[
            source("s1", &["a 9", "shared 1"]),
            source("s2", &["b 8", "shared 1"]),
        ]);
        let ranked = rank_with(&by_number(), claims, 2).await;
        assert_eq!(texts(&ranked.claims), ["shared 1", "a 9"]);
    }

    #[tokio::test]
    async fn at_the_cap_nothing_is_scored_or_left_out() {
        // No expectations: a call would panic.
        let (claims, _) = merge(&[source("s1", &["a 1", "b 2"])]);
        let ranked = rank_with(&MockReranker::new(), claims, 2).await;
        assert_eq!(texts(&ranked.claims), ["a 1", "b 2"]);
        assert_eq!((ranked.left_out, ranked.skipped), (0, None));
    }

    #[tokio::test]
    async fn without_a_reranker_every_claim_is_kept() {
        let (claims, _) = merge(&[source("s1", &["a 1", "b 2", "c 3"])]);
        let ranked = rank(
            None,
            "q",
            claims,
            1,
            Duration::from_secs(5),
            &RunMeter::default(),
            &NonModelUsage::default(),
        )
        .await;
        assert_eq!(ranked.claims.len(), 3);
        assert_eq!((ranked.left_out, ranked.skipped), (0, None));
    }

    #[tokio::test]
    async fn a_failed_ranking_keeps_every_claim_and_says_why() {
        let mut reranker = MockReranker::new();
        reranker
            .expect_rerank()
            .returning(|_, _| Err(AppError::EmbeddingProvider("down".into())));
        reranker
            .expect_model_id()
            .return_const("rerank-3".to_string());
        let (claims, _) = merge(&[source("s1", &["a 1", "b 2", "c 3"])]);
        let ranked = rank_with(&reranker, claims, 1).await;
        assert_eq!(texts(&ranked.claims), ["a 1", "b 2", "c 3"]);
        assert_eq!(ranked.left_out, 0);
        let reason = ranked.skipped.unwrap();
        assert!(reason.starts_with("provider_error:"), "{reason}");
    }

    #[test]
    fn the_query_carries_every_sub_question() {
        assert_eq!(
            query(" main? ", &["one?".to_string(), "two?".to_string()]),
            "main?\none?\ntwo?"
        );
    }
}

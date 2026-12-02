//! 073: Jev settles research claims in the pipeline.

use super::*;
use crate::jev::policy::settle::{in_claim_audit_share, ClaimThresholdEntry};
use crate::jev::redact::Redactor;
use crate::jev::shadow::{ClaimJev, InjectionJev};
use crate::research::pipeline::ClaimSettle;
use crate::storage::jev::{JevRecord, StoredSkipDecision};
use crate::telemetry::{JevShadow, NonModelUsage, PageCounts, SearchCost};
use crate::traits::classifier::{
    Classifier, JevAnswer, JevMode, JevResponse, JevSite, MockClassifier, QuestionKind,
};
use std::time::Duration as StdDuration;

const PINNED: &str = "jev-1.14.0";
const RUN: &str = "run-settle-1";
type VerifyLog = Arc<std::sync::Mutex<Vec<String>>>;

fn entry() -> ClaimThresholdEntry {
    ClaimThresholdEntry {
        jev_model: PINNED,
        ensemble_model: "claude-opus-4-8",
        question_version: 1,
        verify_prompt_version: 1,
        supports_threshold: 0.9,
        jev_settle_weight: 0.5,
    }
}

/// Claim questions: `supports` 1.0, `contradicts` 0.0, `same_subject` 1.0;
/// the injection question: 0.1.
fn all_pass() -> MockClassifier {
    let mut mock = MockClassifier::new();
    mock.expect_model_id().return_const(PINNED.to_string());
    mock.expect_classify().returning(|request| {
        Ok(JevResponse {
            model_answered: PINNED.into(),
            answers: request
                .questions
                .iter()
                .map(|q| {
                    let answer = match q.kind {
                        QuestionKind::Noul if q.id == "directs_ai" => JevAnswer::Noul { p: 0.1 },
                        QuestionKind::Noul => JevAnswer::Noul { p: 1.0 },
                        QuestionKind::Choice => JevAnswer::Choice {
                            choice: "supports".into(),
                            probabilities: vec![
                                ("says_nothing".into(), 0.0),
                                ("contradicts".into(), 0.0),
                                ("supports".into(), 1.0),
                            ],
                        },
                    };
                    (q.id.clone(), answer)
                })
                .collect(),
            input_tokens: Some(300),
            request_id: Some("req-s".into()),
            latency_ms: 90,
        })
    });
    mock
}

/// Every verify request the client answers is kept in `verify_log`.
fn happy_client(verify_log: VerifyLog) -> Arc<ScriptedClient> {
    scripted(
        scope_value(),
        |prompt| {
            if prompt.contains("example.com/a") {
                json!({ "claims": ["the shared claim holds"] })
            } else {
                json!({ "claims": ["the shared claim holds", "a solo claim"] })
            }
        },
        move |prompt, _| {
            verify_log.lock().unwrap().push(prompt.to_string());
            supported()
        },
        |_| json!({ "answer": "Shared holds [s1][s2]; solo noted [s2].", "gaps": [], "gap_targets": [] }),
    )
}

/// One quick run with the site on, the injection screen in shadow, and the
/// fixture entry; returns the result, the verify requests made and the Jev
/// rows.
async fn settle_run(
    classifier: Arc<dyn Classifier>,
    run: &str,
) -> (Value, Vec<String>, Vec<JevRecord>) {
    let verify_log: VerifyLog = Arc::default();
    let client = happy_client(Arc::clone(&verify_log));
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    deps.jev = Some(ClaimJev {
        classifier: Arc::clone(&classifier),
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        deadline: StdDuration::from_millis(2000),
    });
    deps.jev_injection = Some(InjectionJev {
        classifier,
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        mode: JevMode::Shadow,
        threshold: Some(0.35),
        deadline: StdDuration::from_millis(2000),
    });
    deps.claim_settle = Some(ClaimSettle {
        entry: entry(),
        injection_threshold: 0.35,
    });
    let rows = JevShadow::with_run_id(run);
    let (result, _) = run_at(
        &deps,
        &params("does it hold?", Some(Depth::Quick)),
        deps.concurrency,
        &SearchCost::default(),
        &PageCounts::default(),
        &NonModelUsage::default(),
        &rows,
    )
    .await
    .unwrap();
    let verified = verify_log.lock().unwrap().clone();
    (
        serde_json::to_value(&result).unwrap(),
        verified,
        rows.take(),
    )
}

// 073 T011 (US1, FR-001, FR-002a, FR-003, FR-015): a claim every source
// supports skips the ensemble, reports Unverified with settled_by jev, and
// its row records skip and applied; a claim the audit draw picks runs the
// ensemble instead.
#[tokio::test]
async fn a_claim_every_source_supports_skips_the_ensemble() {
    let (result, prompts, rows) = settle_run(Arc::new(all_pass()), RUN).await;
    let findings = result["key_findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    for finding in findings {
        let text = finding["claim"].as_str().unwrap();
        let audited = in_claim_audit_share(RUN, &claim_key(text));
        let verified = prompts.iter().any(|p| p.contains(text));
        let row = rows
            .iter()
            .find(|r| {
                r.site == JevSite::ResearchClaims
                    && r.claim_key.as_deref() == Some(claim_key(text).as_str())
            })
            .expect("one row per claim");
        if audited {
            assert_eq!(finding["settled_by"], "ensemble", "{text}");
            assert!(verified, "{text}: audited claims run the ensemble");
            assert_eq!(row.skip_decision, Some(StoredSkipDecision::Audit), "{text}");
            assert!(!row.applied, "{text}");
        } else {
            assert_eq!(finding["settled_by"], "jev", "{text}");
            assert_eq!(finding["support"], "unverified", "{text}");
            assert!(!verified, "{text}: a settled claim makes no verify call");
            assert_eq!(row.skip_decision, Some(StoredSkipDecision::Skip), "{text}");
            assert!(row.applied, "{text}");
        }
    }
}

// 073 T012 (FR-006, FR-015): with a run whose draw audits only the solo claim,
// the audited claim runs the ensemble and records audit with the ensemble's
// label, while the shared claim settles in the same run.
#[tokio::test]
async fn an_audited_claim_runs_the_ensemble_beside_a_settled_one() {
    let solo = claim_key("a solo claim");
    let shared = claim_key("the shared claim holds");
    let run = (0..10_000)
        .map(|i| format!("run-{i}"))
        .find(|r| in_claim_audit_share(r, &solo) && !in_claim_audit_share(r, &shared))
        .expect("a run auditing only the solo claim");
    let (result, prompts, rows) = settle_run(Arc::new(all_pass()), &run).await;
    let finding = |text: &str| {
        result["key_findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["claim"] == text)
            .unwrap()
            .clone()
    };
    let verified = |text: &str| prompts.iter().any(|p| p.contains(text));
    let row = |key: &str| {
        rows.iter()
            .find(|r| r.site == JevSite::ResearchClaims && r.claim_key.as_deref() == Some(key))
            .unwrap()
            .clone()
    };
    assert_eq!(finding("a solo claim")["settled_by"], "ensemble");
    assert_eq!(finding("the shared claim holds")["settled_by"], "jev");
    assert!(verified("a solo claim"));
    assert!(!verified("the shared claim holds"));
    assert_eq!(row(&solo).skip_decision, Some(StoredSkipDecision::Audit));
    assert!(
        row(&solo).label_json.is_some(),
        "the ensemble's label beside Jev's answers"
    );
    assert_eq!(row(&shared).skip_decision, Some(StoredSkipDecision::Skip));
}

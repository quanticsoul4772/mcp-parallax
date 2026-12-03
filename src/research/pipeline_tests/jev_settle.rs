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
        label_pass_version: 0,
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

// 073 review nit 1: stats.claims_verified counts only the claims the
// ensemble verified; a claim Jev settled is not among them.
#[tokio::test]
async fn claims_verified_leaves_out_claims_jev_settled() {
    let (result, _, _) = settle_run(Arc::new(all_pass()), RUN).await;
    let findings = result["key_findings"].as_array().unwrap();
    let settled = findings.iter().filter(|f| f["settled_by"] == "jev").count();
    assert!(settled > 0, "no claim settled");
    let ensemble = findings.len() - settled;
    assert_eq!(
        result["stats"]["claims_verified"].as_u64().unwrap(),
        ensemble as u64
    );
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

/// A classifier answering every claim question the same way, as `model`;
/// `sum` is the three relation probabilities' total (1.0 is valid).
fn answering(model: &'static str, supports: f64, sum: f64) -> MockClassifier {
    let mut mock = MockClassifier::new();
    mock.expect_model_id().return_const(PINNED.to_string());
    mock.expect_classify().returning(move |request| {
        Ok(JevResponse {
            model_answered: model.into(),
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
                                ("says_nothing".into(), sum - supports),
                                ("contradicts".into(), 0.0),
                                ("supports".into(), supports),
                            ],
                        },
                    };
                    (q.id.clone(), answer)
                })
                .collect(),
            input_tokens: Some(300),
            request_id: Some("req-f".into()),
            latency_ms: 90,
        })
    });
    mock
}

/// A classifier that never answers.
struct Never;

#[async_trait::async_trait]
impl Classifier for Never {
    async fn classify(
        &self,
        _: &crate::traits::classifier::JevRequest,
    ) -> Result<JevResponse, AppError> {
        tokio::time::sleep(StdDuration::from_secs(3600)).await;
        Err(AppError::ClassifierProvider("never".into()))
    }
    fn model_id(&self) -> &str {
        PINNED
    }
}

/// One fault run: the claims, whether the injection screen runs, and the
/// verify input limit.
struct Fault {
    classifier: Arc<dyn Classifier>,
    claims: &'static [&'static str],
    injection: bool,
    input_max_chars: Option<usize>,
    long_claim: Option<String>,
    settle: bool,
    run: String,
    refute: Option<&'static str>,
    reverted: bool,
}

impl Fault {
    fn new(classifier: Arc<dyn Classifier>) -> Self {
        Self {
            classifier,
            claims: &["the shared claim holds"],
            injection: true,
            input_max_chars: None,
            long_claim: None,
            settle: true,
            run: RUN.into(),
            refute: None,
            reverted: false,
        }
    }
}

/// Run one fault with the site on; returns the result, the verify requests
/// and the Jev rows.
async fn fault_run(fault: Fault) -> (Value, Vec<String>, Vec<JevRecord>) {
    let (result, verified, rows, _) = fault_run_timed(fault).await;
    (result, verified, rows)
}

/// [`fault_run`], plus the run's Jev critical-path milliseconds.
async fn fault_run_timed(fault: Fault) -> (Value, Vec<String>, Vec<JevRecord>, u64) {
    let verify_log: VerifyLog = Arc::default();
    let log = Arc::clone(&verify_log);
    let refute = fault.refute;
    let claims: Vec<String> = fault.long_claim.clone().map_or_else(
        || fault.claims.iter().map(|c| (*c).to_string()).collect(),
        |c| vec![c],
    );
    let client = scripted(
        scope_value(),
        move |_| json!({ "claims": claims }),
        move |prompt, _| {
            log.lock().unwrap().push(prompt.to_string());
            if refute.is_some_and(|r| prompt.contains(r)) {
                json!({ "verdict": "refuted", "findings": ["the sources say otherwise"] })
            } else {
                supported()
            }
        },
        |_| json!({ "answer": "It holds [s1].", "gaps": [], "gap_targets": [] }),
    );
    let search = search_returning(&["https://example.com/a", "https://example.com/b"]);
    let mut clock = MockTimeProvider::new();
    clock.expect_now().return_const(
        DateTime::parse_from_rfc3339("2026-12-02T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    let mut deps = deps_with(Arc::clone(&client), search, Arc::new(clock));
    if let Some(max) = fault.input_max_chars {
        deps.input_max_chars = max;
    }
    deps.jev = Some(ClaimJev {
        classifier: Arc::clone(&fault.classifier),
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        deadline: StdDuration::from_millis(2000),
    });
    if fault.injection {
        deps.jev_injection = Some(InjectionJev {
            classifier: Arc::new(all_pass()),
            redactor: Redactor::new(vec![]),
            model: PINNED.into(),
            server_session_id: "server-1".into(),
            mode: JevMode::Shadow,
            threshold: Some(0.35),
            deadline: StdDuration::from_millis(2000),
        });
    }
    if fault.settle {
        deps.claim_settle = Some(ClaimSettle {
            entry: entry(),
            injection_threshold: 0.35,
        });
    }
    let rows = JevShadow::with_run_id(&fault.run);
    if fault.reverted {
        rows.set_settle_reverted();
    }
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
    let prep_ms = rows.prep_ms();
    (
        serde_json::to_value(&result).unwrap(),
        verified,
        rows.take(),
        prep_ms,
    )
}

/// A run id whose audit draw leaves `claim` unaudited.
fn unaudited_run(claim: &str) -> String {
    let key = claim_key(claim);
    (0..10_000)
        .map(|i| format!("run-{i}"))
        .find(|r| !in_claim_audit_share(r, &key))
        .expect("an unaudited run")
}

/// Every claim reached the ensemble, reports `settled_by: ensemble`, and its
/// row records `decision`.
fn assert_all_to_ensemble(
    run: &(Value, Vec<String>, Vec<JevRecord>),
    decision: StoredSkipDecision,
    name: &str,
) {
    let (result, verified, rows) = run;
    let findings = result["key_findings"].as_array().unwrap();
    assert!(!findings.is_empty(), "{name}: no findings");
    for finding in findings {
        let text = finding["claim"].as_str().unwrap();
        assert_eq!(finding["settled_by"], "ensemble", "{name}: {text}");
        assert!(
            verified.iter().any(|p| p.contains(text)),
            "{name}: {text} skipped the ensemble"
        );
        let row = rows
            .iter()
            .find(|r| {
                r.site == JevSite::ResearchClaims
                    && r.claim_key.as_deref() == Some(claim_key(text).as_str())
            })
            .unwrap_or_else(|| panic!("{name}: no row for {text}"));
        assert_eq!(row.skip_decision, Some(decision), "{name}: {text}");
        assert!(!row.applied, "{name}: {text}");
    }
}

// 073 T014 (FR-002, FR-002a): a classifier that never answers costs at most
// the 500 ms settle deadline; the claim goes to the ensemble.
#[tokio::test]
async fn a_jev_that_never_answers_sends_the_claim_to_the_ensemble_within_the_deadline() {
    let started = std::time::Instant::now();
    let run = fault_run(Fault::new(Arc::new(Never))).await;
    assert!(
        started.elapsed() < StdDuration::from_secs(5),
        "waited on Jev"
    );
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "never answers");
}

// 073 review finding 6: under `on` the wait for Jev comes before verify, so
// it counts toward the run's Jev critical-path time.
#[tokio::test]
async fn the_wait_for_jev_counts_toward_the_critical_path() {
    let (_, _, _, prep_ms) = fault_run_timed(Fault::new(Arc::new(Never))).await;
    assert!(prep_ms >= 500, "critical path {prep_ms} ms");
}

// 073 T014 (FR-002): a provider error sends the claim to the ensemble.
#[tokio::test]
async fn a_provider_error_sends_the_claim_to_the_ensemble() {
    let mut mock = MockClassifier::new();
    mock.expect_model_id().return_const(PINNED.to_string());
    mock.expect_classify()
        .returning(|_| Err(AppError::ClassifierProvider("typesafe 529".into())));
    let run = fault_run(Fault::new(Arc::new(mock))).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "provider error");
}

// 073 T014 (FR-002): a rejected answer (probabilities that do not sum to 1)
// sends the claim to the ensemble.
#[tokio::test]
async fn a_rejected_answer_sends_the_claim_to_the_ensemble() {
    let run = fault_run(Fault::new(Arc::new(answering(PINNED, 1.0, 2.0)))).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "rejected");
}

// 073 T014 (FR-002): an answer from a model other than the pinned one sends
// the claim to the ensemble.
#[tokio::test]
async fn a_mismatched_model_sends_the_claim_to_the_ensemble() {
    let run = fault_run(Fault::new(Arc::new(answering("jev-9.9.9", 1.0, 1.0)))).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "mismatched model");
}

// 073 T014 (FR-002): a redaction failure (state over the redactor's limit)
// sends nothing to Jev and the claim to the ensemble.
#[tokio::test]
async fn a_redaction_failure_sends_nothing_to_jev_and_the_claim_to_the_ensemble() {
    let mut fault = Fault::new(Arc::new(MockClassifier::new()));
    let words: Vec<&str> = std::iter::repeat_n("holds", 40_001).collect();
    fault.long_claim = Some(format!("the long claim {}", words.join(" ")));
    fault.input_max_chars = Some(400_000);
    let run = fault_run(fault).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "redaction failure");
}

// 073 T014 (FR-002, US2 scenario 2): a claim excluded in code makes no Jev
// request and goes to the ensemble.
#[tokio::test]
async fn an_excluded_claim_makes_no_jev_request_and_goes_to_the_ensemble() {
    let mut fault = Fault::new(Arc::new(MockClassifier::new()));
    fault.claims = &["the shared claim held 3 times"];
    let run = fault_run(fault).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "excluded");
}

// 073 T014 (plan choice 4): with no injection screen, no source has an
// injection answer, so the claim goes to the ensemble.
#[tokio::test]
async fn no_injection_answer_sends_the_claim_to_the_ensemble() {
    let mut fault = Fault::new(Arc::new(all_pass()));
    fault.injection = false;
    let run = fault_run(fault).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Blocked, "no injection answer");
}

// 073 T014 (FR-001, data-model section 1): an answer below the supports
// threshold records answers, not blocked.
#[tokio::test]
async fn a_below_threshold_answer_records_answers() {
    let run = fault_run(Fault::new(Arc::new(answering(PINNED, 0.5, 1.0)))).await;
    assert_all_to_ensemble(&run, StoredSkipDecision::Answers, "below threshold");
}

// 073 T015 (FR-016, FR-002a): with no settle configuration, Jev stays in
// shadow beside verify: every claim is verified and reports ensemble, and its
// row records no skip decision.
#[tokio::test]
async fn without_a_settle_configuration_jev_stays_in_shadow_beside_verify() {
    let mut fault = Fault::new(Arc::new(all_pass()));
    fault.settle = false;
    fault.claims = &["the shared claim holds", "a solo claim"];
    let (result, verified, rows) = fault_run(fault).await;
    let findings = result["key_findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2);
    for finding in findings {
        let text = finding["claim"].as_str().unwrap();
        assert_eq!(finding["settled_by"], "ensemble", "{text}");
        assert!(verified.iter().any(|p| p.contains(text)), "{text}");
    }
    let claim_rows: Vec<&JevRecord> = rows
        .iter()
        .filter(|r| r.site == JevSite::ResearchClaims)
        .collect();
    assert_eq!(claim_rows.len(), 2);
    for row in claim_rows {
        assert_eq!(row.skip_decision, None);
        assert_eq!(row.mode, JevMode::Shadow);
        assert!(!row.applied);
    }
}

// 073 T017 (FR-005): refutation_rate counts only ensemble-verified claims:
// with one settled claim and one refuted ensemble claim it is 1.0, not 0.5.
#[tokio::test]
async fn refutation_rate_counts_only_ensemble_verified_claims() {
    let mut fault = Fault::new(Arc::new(all_pass()));
    fault.claims = &["the shared claim holds", "the claim held 3 times"];
    fault.refute = Some("3 times");
    fault.run = unaudited_run("the shared claim holds");
    let (result, _, _) = fault_run(fault).await;
    let shared = result["key_findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["claim"] == "the shared claim holds")
        .unwrap()
        .clone();
    assert_eq!(shared["settled_by"], "jev");
    assert_eq!(result["refutation_rate"].as_f64(), Some(1.0));
}

// 073 T017 (FR-003, FR-004, US3): a settled claim is Unverified, its
// confidence does not move with Jev's probability, and it is below a
// Confirmed claim's with the same sources and credibility.
#[tokio::test]
async fn a_settled_claims_confidence_ignores_jev_and_stays_below_confirmed() {
    let settled = |supports: f64| {
        let mut fault = Fault::new(Arc::new(answering(PINNED, supports, 1.0)));
        fault.run = unaudited_run("the shared claim holds");
        fault_run(fault)
    };
    let (low, _, _) = settled(0.95).await;
    let (high, _, _) = settled(1.0).await;
    let finding = |r: &Value| r["key_findings"][0].clone();
    assert_eq!(finding(&low)["settled_by"], "jev");
    assert_eq!(finding(&low)["support"], "unverified");
    assert_eq!(finding(&low)["confidence"], finding(&high)["confidence"]);
    let mut confirmed = Fault::new(Arc::new(all_pass()));
    confirmed.settle = false;
    let (ensemble, _, _) = fault_run(confirmed).await;
    assert_eq!(finding(&ensemble)["support"], "confirmed");
    assert!(
        finding(&low)["confidence"].as_f64().unwrap()
            < finding(&ensemble)["confidence"].as_f64().unwrap()
    );
}

// 073 T025 (FR-014, US6 scenario 1), review finding 4: while a revert holds,
// no claim settles: a claim every source supports goes to the ensemble on the
// shadow path, its Jev answers recorded with no skip decision.
#[tokio::test]
async fn while_a_revert_holds_no_claim_settles() {
    let mut fault = Fault::new(Arc::new(all_pass()));
    fault.run = unaudited_run("the shared claim holds");
    fault.reverted = true;
    let (result, verified, rows) = fault_run(fault).await;
    let findings = result["key_findings"].as_array().unwrap();
    assert!(!findings.is_empty(), "no findings");
    for finding in findings {
        let text = finding["claim"].as_str().unwrap();
        assert_eq!(finding["settled_by"], "ensemble", "{text}");
        assert!(
            verified.iter().any(|p| p.contains(text)),
            "{text} skipped the ensemble"
        );
        let row = rows
            .iter()
            .find(|r| {
                r.site == JevSite::ResearchClaims
                    && r.claim_key.as_deref() == Some(claim_key(text).as_str())
            })
            .unwrap_or_else(|| panic!("no row for {text}"));
        assert_eq!(row.mode, JevMode::Shadow, "{text}");
        assert_eq!(row.skip_decision, None, "{text}");
        assert!(row.model_answered.is_some(), "{text}: no Jev answer");
        assert!(!row.applied, "{text}");
    }
}

// 074 T012 (FR-009): with a version 2 entry on the row that says the opposite,
// the settle path reads version 1's answers only.
#[test]
fn the_settle_path_reads_only_version_1_answers() {
    use crate::jev::policy::settle::SourceAnswer;
    use crate::jev::shadow::{prepare_claim, ClaimSource, PreparedClaim};
    let jev = ClaimJev {
        classifier: Arc::new(all_pass()),
        redactor: Redactor::new(vec![]),
        model: PINNED.into(),
        server_session_id: "server-1".into(),
        deadline: StdDuration::from_millis(2000),
    };
    let sources = vec![ClaimSource {
        id: "s1".into(),
        excerpt: "the shared claim holds".into(),
        flagged: false,
    }];
    let PreparedClaim::Ask(row, _) = prepare_claim(
        &jev,
        "the shared claim holds",
        &claim_key("the shared claim holds"),
        &sources,
        Utc::now(),
        true,
    ) else {
        panic!("the claim should be asked");
    };
    let mut row = *row;
    row.model_answered = Some(PINNED.into());
    row.questions_json = serde_json::json!([
        { "id": "relation_1", "version": 1,
          "option_order": ["says_nothing", "contradicts", "supports"], "answer": "supports",
          "probabilities": { "says_nothing": 0.0, "contradicts": 0.0, "supports": 1.0 },
          "band": null },
        { "id": "same_subject_1", "version": 1, "option_order": [], "answer": 1.0,
          "probabilities": null, "band": null },
        serde_json::json!({ "id": "relation2_1", "version": 2,
        "option_order": ["says_nothing", "contradicts", "supports"], "answer": "contradicts",
        "probabilities": { "says_nothing": 0.0, "contradicts": 1.0, "supports": 0.0 },
        "band": null })
    ]);
    let claim = Claim {
        text: "the shared claim holds".into(),
        source_ids: vec!["s1".into()],
    };
    let answers = source_answers(&row, PINNED, &claim, &["s1".to_string()], &BTreeMap::new());
    assert_eq!(
        answers,
        vec![SourceAnswer::Answered {
            supports: 1.0,
            contradicts: 0.0,
            same_subject: 1.0,
            injection: None,
        }]
    );
}

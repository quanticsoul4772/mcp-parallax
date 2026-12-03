//! 074 review finding 2: while measuring, version 2 is asked only after
//! version 1 answered, and a late version 2 never costs version 1's answer.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{ask_beside, prepare_claim, ClaimJev, ClaimSource, PreparedClaim};
use crate::error::AppError;
use crate::error::Outcome;
use crate::jev::questions::RESEARCH_CLAIM_V2_VERSION;
use crate::jev::redact::Redactor;
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::traits::classifier::{Classifier, JevAnswer, JevRequest, JevResponse, QuestionKind};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The one fault a test gives the classifier.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Fault {
    #[default]
    None,
    /// Version 1's call fails.
    V1Fails,
    /// Version 2 never answers.
    V2Hangs,
    /// Version 2 answers as another model.
    V2Invalid,
    /// Version 2's call fails.
    V2Fails,
    /// Version 2 answers as another model and reports no tokens.
    V2InvalidNoTokens,
}

/// Answers each call after 10 ms, except as `fault` says. Logs each call's
/// start and end.
#[derive(Default)]
struct Staged {
    events: Mutex<Vec<String>>,
    fault: Fault,
}

impl Staged {
    fn log(&self, event: String) {
        self.events.lock().unwrap().push(event);
    }
}

#[async_trait::async_trait]
impl Classifier for Staged {
    async fn classify(&self, request: &JevRequest) -> Result<JevResponse, AppError> {
        let v2 = request
            .questions
            .iter()
            .all(|q| q.version == RESEARCH_CLAIM_V2_VERSION);
        let name = if v2 { "v2" } else { "v1" };
        self.log(format!("start {name}"));
        tokio::time::sleep(Duration::from_millis(10)).await;
        if v2 && self.fault == Fault::V2Hangs {
            std::future::pending::<()>().await;
        }
        self.log(format!("end {name}"));
        if v2 && self.fault == Fault::V2Fails {
            return Err(AppError::ClassifierProvider("jev down".into()));
        }
        if !v2 && self.fault == Fault::V1Fails {
            return Err(AppError::ClassifierProvider("jev down".into()));
        }
        Ok(JevResponse {
            model_answered: if v2
                && matches!(self.fault, Fault::V2Invalid | Fault::V2InvalidNoTokens)
            {
                "jev-other"
            } else {
                "jev-1.14.0"
            }
            .into(),
            answers: request
                .questions
                .iter()
                .map(|q| {
                    let answer = match q.kind {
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
            input_tokens: if v2 && self.fault == Fault::V2InvalidNoTokens {
                None
            } else {
                Some(300)
            },
            request_id: Some("req-s".into()),
            latency_ms: 10,
        })
    }

    fn model_id(&self) -> &'static str {
        "jev-1.14.0"
    }
}

/// Ask a measuring one-source claim beside a verify taking `verify_ms`;
/// the row and the classifier's log, or `None` if the claim was not asked.
async fn ask(staged: Staged, verify_ms: u64) -> Option<(JevRecord, Vec<String>)> {
    let staged = Arc::new(staged);
    let jev = ClaimJev {
        classifier: Arc::clone(&staged) as Arc<dyn Classifier>,
        redactor: Redactor::new(vec![]),
        model: "jev-1.14.0".into(),
        server_session_id: "server-1".into(),
        deadline: Duration::from_millis(2000),
    };
    let sources = [ClaimSource {
        id: "s1".into(),
        excerpt: "Rust prevents data races.".into(),
        flagged: false,
    }];
    let prepared = prepare_claim(
        &jev,
        "Rust prevents data races.",
        "k1",
        &sources,
        chrono::Utc::now(),
        true,
    );
    let PreparedClaim::Ask(row, request) = prepared else {
        return None;
    };
    let verify = tokio::time::sleep(Duration::from_millis(verify_ms));
    let ((), row) = ask_beside(&jev, *row, *request, Duration::from_secs(60), verify).await;
    let events = staged.events.lock().unwrap().clone();
    Some((row, events))
}

/// Each question entry on the row: (id, answered).
fn entries(row: &JevRecord) -> Vec<(String, bool)> {
    row.questions_json
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            (
                q["id"].as_str().unwrap().to_string(),
                !q["answer"].is_null(),
            )
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn version_2_is_sent_only_after_version_1_answered() {
    let (row, events) = ask(Staged::default(), 5_000).await.unwrap();
    assert_eq!(events, ["start v1", "end v1", "start v2", "end v2"]);
    assert_eq!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(
        entries(&row),
        [
            ("relation_1".to_string(), true),
            ("same_subject_1".to_string(), true),
            ("relation2_1".to_string(), true),
        ]
    );
    assert_eq!(row.input_tokens, Some(600));
}

#[tokio::test(start_paused = true)]
async fn a_late_version_2_keeps_version_1s_answers() {
    let staged = Staged {
        fault: Fault::V2Hangs,
        ..Staged::default()
    };
    let (row, _) = ask(staged, 100).await.unwrap();
    assert_eq!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(
        entries(&row),
        [
            ("relation_1".to_string(), true),
            ("same_subject_1".to_string(), true),
            ("relation2_1".to_string(), false),
        ]
    );
    assert_eq!(row.input_tokens, Some(300));
    // 074 re-review finding 2: version 2 was cut off, so its cost is unknown.
    assert_eq!(row.cost_usd, None);
    assert_eq!(
        row.error_class.as_deref(),
        Some("version 2 cut off; cost unknown")
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_version_1_sends_no_version_2() {
    let staged = Staged {
        fault: Fault::V1Fails,
        ..Staged::default()
    };
    let (row, events) = ask(staged, 5_000).await.unwrap();
    assert_eq!(events, ["start v1", "end v1"]);
    assert_ne!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(
        entries(&row),
        [
            ("relation_1".to_string(), false),
            ("same_subject_1".to_string(), false),
            ("relation2_1".to_string(), false),
        ]
    );
}

// 074 review finding 4: a version 2 call billed but failing validation still
// adds its tokens to the row, which covers both requests.
#[tokio::test(start_paused = true)]
async fn a_billed_invalid_version_2_adds_its_tokens() {
    let staged = Staged {
        fault: Fault::V2Invalid,
        ..Staged::default()
    };
    let (row, _) = ask(staged, 5_000).await.unwrap();
    assert_eq!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(
        entries(&row),
        [
            ("relation_1".to_string(), true),
            ("same_subject_1".to_string(), true),
            ("relation2_1".to_string(), false),
        ]
    );
    assert_eq!(row.input_tokens, Some(600));
}

// 074 re-review finding 1: a version 2 call that errors adds no tokens; the
// row keeps version 1's 300, not version 1's counted twice.
#[tokio::test(start_paused = true)]
async fn a_failed_version_2_adds_no_tokens() {
    let staged = Staged {
        fault: Fault::V2Fails,
        ..Staged::default()
    };
    let (row, events) = ask(staged, 5_000).await.unwrap();
    assert_eq!(events, ["start v1", "end v1", "start v2", "end v2"]);
    assert_eq!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(row.input_tokens, Some(300));
}

// 074 re-review finding 2: a version 2 call cut off by its own deadline
// leaves the row's cost unknown, version 1's answers and tokens kept.
#[tokio::test(start_paused = true)]
async fn a_version_2_past_its_deadline_leaves_the_cost_unknown() {
    let staged = Staged {
        fault: Fault::V2Hangs,
        ..Staged::default()
    };
    let (row, _) = ask(staged, 60_000).await.unwrap();
    assert_eq!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(
        entries(&row),
        [
            ("relation_1".to_string(), true),
            ("same_subject_1".to_string(), true),
            ("relation2_1".to_string(), false),
        ]
    );
    assert_eq!(row.input_tokens, Some(300));
    assert_eq!(row.cost_usd, None);
    assert_eq!(
        row.error_class.as_deref(),
        Some("version 2 cut off; cost unknown")
    );
}

// 074 review nit A4: a version 2 answer that fails validation and reports no
// tokens leaves the row's cost unknown, as the same answer on version 1 would.
#[tokio::test(start_paused = true)]
async fn an_invalid_version_2_without_tokens_leaves_the_cost_unknown() {
    let staged = Staged {
        fault: Fault::V2InvalidNoTokens,
        ..Staged::default()
    };
    let (row, _) = ask(staged, 5_000).await.unwrap();
    assert_eq!(row.outcome, JevOutcome::Call(Outcome::Success));
    assert_eq!(row.input_tokens, Some(300));
    assert_eq!(row.cost_usd, None);
    assert_eq!(row.error_class.as_deref(), Some("version 2 cost unknown"));
}

//! What the server says about Jev at startup (064, contracts/config.md).
//!
//! One line when no key is set; one line per site in shadow, naming the
//! destination host and the data sent. The key never appears.

use crate::config::JevSettings;
use crate::traits::classifier::{JevMode, JevSite};

/// The one line logged when no key is set.
pub const NO_KEY_LINE: &str = "Jev off: TYPESAFE_API_KEY is not set, so no Jev site runs";

const fn data_sent(site: JevSite, send_user_text: bool) -> &'static str {
    match site {
        JevSite::TurnReview => {
            "the redacted turn activity summary, transcript statement pairs and final \
             assistant text (never stored memories)"
        }
        JevSite::ResearchClaims => {
            "each research claim with redacted excerpts of its public sources (claims with \
             numbers, dates or flagged sources are never sent)"
        }
        JevSite::ResearchInjection => "kept research pages (URL and capped text, redacted)",
        JevSite::ToolRisk => {
            "pending tool calls as redacted projections (the Bash command with heredoc bodies \
             dropped; Write and Edit file paths; Read, Grep and Glob file_path, path and pattern \
             values; other tools' names and argument names)"
        }
        JevSite::TurnSignals if send_user_text => {
            "the redacted turn activity summary, transcript statement pairs and final assistant \
             text (claims with dates or numbers removed for unverified_fact), and that turn's \
             user text, redacted, to pushback_reversal only"
        }
        JevSite::TurnSignals => {
            "the redacted turn activity summary, transcript statement pairs and final assistant \
             text (claims with dates or numbers removed for unverified_fact); no user text \
             (PARALLAX_JEV_SEND_USER_TEXT=false)"
        }
    }
}

const fn mode(settings: &JevSettings, site: JevSite) -> JevMode {
    settings.mode(site)
}

/// The startup lines: [`NO_KEY_LINE`] without a key; otherwise one line per
/// site in shadow or on, naming the host and the data sent. The key never
/// appears.
#[must_use]
pub fn startup_lines(settings: &JevSettings, turn_review_revert: Option<&str>) -> Vec<String> {
    if settings.api_key.is_none() {
        return vec![NO_KEY_LINE.to_string()];
    }
    let mut lines = JevSite::ALL
        .into_iter()
        .filter_map(|site| {
            // 071 re-review nit 1: a stored revert for the key (its review
            // model given) makes an `on` turn-review site run as shadow.
            let reverted = turn_review_revert
                .filter(|_| site == JevSite::TurnReview && mode(settings, site) == JevMode::On);
            let effect = match mode(settings, site) {
                JevMode::Off => return None,
                // 067: the tool-risk projection also goes to the label model.
                JevMode::Shadow if site == JevSite::ToolRisk => {
                    "answers are recorded only, and the same projection goes to the configured \
                     model backend for the label"
                }
                JevMode::Shadow => "answers are recorded only",
                JevMode::On => match site {
                    JevSite::TurnReview => {
                        "the end-of-turn review is skipped when both answers are below their \
                         pinned thresholds and nothing blocks the skip"
                    }
                    JevSite::ResearchInjection => {
                        "pages at or above the pinned threshold carry an advisory warning"
                    }
                    // 070: the note, and the label model still sees the projection.
                    JevSite::ToolRisk => {
                        "the gate waits for the answer and notes spend_or_destructive calls, and \
                         risk-pattern Bash, Write and Edit calls or tool names, to Claude, and \
                         the same projection goes to the configured model backend for the label"
                    }
                    JevSite::ResearchClaims | JevSite::TurnSignals => {
                        "answers are used against the site's pinned thresholds"
                    }
                },
            };
            let effect = reverted.map_or_else(
                || effect.to_string(),
                |review| {
                    format!(
                        "a stored drift revert for {} with {review} keeps it recording only until \
                         the key changes",
                        settings.model
                    )
                },
            );
            // The shadow wording is 064's, unchanged.
            let lead = if mode(settings, site) == JevMode::Shadow || reverted.is_some() {
                "Jev shadow on"
            } else {
                "Jev on"
            };
            Some(format!(
                "{lead} for {}: sends {} to api.typesafe.ai; {effect}",
                site.as_str(),
                data_sent(site, settings.send_user_text)
            ))
        })
        .collect::<Vec<_>>();
    if !lines.is_empty() {
        lines.push(TERMS_LINE.to_string());
    }
    lines
}

/// TypeSafe's terms (roadmap §8), logged once after the site lines whenever
/// any site is on.
pub const TERMS_LINE: &str = "TypeSafe's terms: no training on inputs; retention as long as \
                              reasonably necessary; telemetry processed without restriction; \
                              some data kept indefinitely; zero retention for enterprise only.";

/// Whether to build the TypeSafe client: a key is set and some site is not
/// off.
#[must_use]
pub fn wants_client(settings: &JevSettings) -> bool {
    settings.api_key.is_some()
        && JevSite::ALL
            .into_iter()
            .any(|site| mode(settings, site) != JevMode::Off)
}

/// Whether a turn-review drift revert is stored for the configured key.
///
/// 071 clarify 5: the key is turn review `on`, the configured Jev model, the
/// routed checkpoint-review model and the current question version; `false`
/// when turn review is not `on`.
///
/// # Errors
///
/// [`crate::error::AppError::Storage`] when the lookup fails.
pub async fn stored_turn_review_revert(
    storage: &dyn crate::traits::storage::Storage,
    config: &crate::config::Config,
) -> Result<bool, crate::error::AppError> {
    if config.jev.turn_review != JevMode::On {
        return Ok(false);
    }
    let key = crate::storage::jev_revert::JevKey {
        site: JevSite::TurnReview,
        jev_model: config.jev.model.clone(),
        big_model: config
            .routing
            .model_for(crate::routing::CallSite::CheckpointReview)
            .to_string(),
        question_version: crate::jev::report::TURN_REVIEW_VERSION,
    };
    Ok(storage.jev_revert_for(&key).await?.is_some())
}

/// The turn-signal questions with a stored drift revert for the configured
/// key (072 plan D5), for the startup log; empty unless turn signals are
/// `on`. Delivery itself checks each turn.
///
/// # Errors
///
/// [`crate::error::AppError::Storage`] when a lookup fails.
pub async fn stored_signal_reverts(
    storage: &dyn crate::traits::storage::Storage,
    config: &crate::config::Config,
) -> Result<Vec<String>, crate::error::AppError> {
    Ok(stored_signal_revert_records(storage, config)
        .await?
        .into_iter()
        .map(|revert| revert.key.question_id)
        .collect())
}

/// The stored turn-signal drift reverts for the configured key, one per
/// reverted question (072 T009: each is exported as a span at startup); empty
/// unless turn signals are `on`.
///
/// # Errors
///
/// [`crate::error::AppError::Storage`] when a lookup fails.
pub async fn stored_signal_revert_records(
    storage: &dyn crate::traits::storage::Storage,
    config: &crate::config::Config,
) -> Result<Vec<crate::storage::jev_signal_revert::SignalRevert>, crate::error::AppError> {
    use crate::jev::questions::{pushback_reversal_question, unverified_fact_question};
    if config.jev.turn_signals != JevMode::On {
        return Ok(vec![]);
    }
    let mut reverts = Vec::new();
    for question in [pushback_reversal_question(), unverified_fact_question()] {
        let key = crate::storage::jev_signal_revert::SignalKey {
            jev_model: config.jev.model.clone(),
            question_id: question.id.clone(),
            question_version: question.version,
        };
        if let Some(revert) = storage.signal_revert_for(&key).await? {
            reverts.push(revert);
        }
    }
    Ok(reverts)
}

/// One startup line per turn-signal question with a stored drift revert
/// (072 plan D5).
#[must_use]
pub fn signal_revert_lines(jev_model: &str, reverted: &[String]) -> Vec<String> {
    reverted
        .iter()
        .map(|question| {
            format!(
                "Jev turn_signals: a stored drift revert for {question} with {jev_model} keeps \
                 it recording only until its key changes"
            )
        })
        .collect()
}

/// 073: whether a research-claims drift revert holds for `key`.
///
/// # Errors
///
/// As [`crate::traits::storage::Storage::claim_revert_for`].
pub async fn claims_revert_holds(
    storage: &dyn crate::traits::storage::Storage,
    key: &crate::storage::jev_claim_revert::ClaimRevertKey,
) -> Result<bool, crate::error::AppError> {
    Ok(storage.claim_revert_for(key).await?.is_some())
}

/// 073: evaluate the research-claims drift window for `key` (spec FR-014);
/// when the check fails, store the revert and return it.
///
/// # Errors
///
/// As the storage read and write.
pub async fn evaluate_claims_drift(
    storage: &dyn crate::traits::storage::Storage,
    key: &crate::storage::jev_claim_revert::ClaimRevertKey,
    id: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Option<crate::storage::jev_claim_revert::ClaimRevert>, crate::error::AppError> {
    let window_key = crate::storage::jev_confirm_look::ConfirmKey {
        site: JevSite::ResearchClaims,
        jev_model: key.jev_model.clone(),
        big_model: key.big_model.clone(),
        question_version: key.question_version,
        verify_prompt_version: key.verify_prompt_version,
    };
    let window = storage
        .claim_drift_window(&window_key, crate::jev::policy::drift::DRIFT_WINDOW)
        .await?;
    let Some(result) = crate::jev::policy::settle::claims_drift(&window) else {
        return Ok(None);
    };
    if !result.fails() {
        return Ok(None);
    }
    let revert = crate::storage::jev_claim_revert::ClaimRevert {
        id: id.into(),
        created_at: now,
        key: key.clone(),
        caught: result.caught,
        audited_misses: result.audited_misses,
        estimate: result.estimate,
        bound: result.bound,
        target: result.target,
    };
    storage.record_claim_revert(&revert).await?;
    Ok(Some(revert))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{startup_lines, wants_client, NO_KEY_LINE};
    use crate::config::{JevSettings, DEFAULT_JEV_MODEL};
    use crate::traits::classifier::JevMode;

    fn settings(key: Option<&str>, turn: JevMode, research: JevMode) -> JevSettings {
        JevSettings {
            api_key: key.map(String::from),
            model: DEFAULT_JEV_MODEL.into(),
            turn_review: turn,
            research_claims: research,
            research_injection: JevMode::Off,
            tool_risk: JevMode::Off,
            turn_signals: JevMode::Off,
            send_user_text: false,
            measure_074: true,
        }
    }

    // 072 T008 (plan D5): with turn signals `on`, the questions with a stored
    // revert for exactly the configured key are listed; off or shadow lists
    // none.
    #[tokio::test]
    async fn stored_signal_reverts_lists_the_reverted_questions_for_the_configured_key() {
        use crate::storage::jev_signal_revert::{SignalKey, SignalRevert};
        use crate::storage::SqliteStorage;
        use crate::traits::storage::Storage;
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let mut config = crate::config::test_config();
        config.jev = settings(Some("k"), JevMode::Off, JevMode::Off);
        config.jev.turn_signals = JevMode::On;
        let revert = |id: &str, model: &str, question: &str| SignalRevert {
            id: id.into(),
            created_at: chrono::Utc::now(),
            key: SignalKey {
                jev_model: model.into(),
                question_id: question.into(),
                question_version: 1,
            },
            correct: 40,
            incorrect: 20,
            bound: 0.55,
            target: 0.8,
        };
        storage
            .record_signal_revert(&revert("other-model", "jev-9.9.9", "pushback_reversal"))
            .await
            .unwrap();
        assert!(super::stored_signal_reverts(&storage, &config)
            .await
            .unwrap()
            .is_empty());
        storage
            .record_signal_revert(&revert("mine", DEFAULT_JEV_MODEL, "unverified_fact"))
            .await
            .unwrap();
        assert_eq!(
            super::stored_signal_reverts(&storage, &config)
                .await
                .unwrap(),
            ["unverified_fact"]
        );
        config.jev.turn_signals = JevMode::Shadow;
        assert!(super::stored_signal_reverts(&storage, &config)
            .await
            .unwrap()
            .is_empty());
    }

    // 072 T008: one startup line per reverted question, naming it and the
    // Jev model.
    #[test]
    fn each_reverted_question_gets_a_startup_line() {
        let lines = super::signal_revert_lines(DEFAULT_JEV_MODEL, &["unverified_fact".to_string()]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("unverified_fact"), "{}", lines[0]);
        assert!(lines[0].contains(DEFAULT_JEV_MODEL), "{}", lines[0]);
        assert!(lines[0].contains("recording only"), "{}", lines[0]);
        assert!(super::signal_revert_lines(DEFAULT_JEV_MODEL, &[]).is_empty());
    }

    // 071 T008 (clarify 5): a stored revert for exactly the configured key
    // is found; another key's revert, or a site not `on`, is not.
    #[tokio::test]
    async fn stored_turn_review_revert_is_true_only_for_the_configured_key() {
        use crate::storage::jev_revert::{JevKey, JevRevert};
        use crate::storage::SqliteStorage;
        use crate::traits::classifier::JevSite;
        use crate::traits::storage::Storage;
        let storage = SqliteStorage::connect(":memory:").await.unwrap();
        let mut config = crate::config::test_config();
        config.jev = settings(Some("k"), JevMode::On, JevMode::Off);
        let review_model = config
            .routing
            .model_for(crate::routing::CallSite::CheckpointReview)
            .to_string();
        let revert = |id: &str, big_model: &str| JevRevert {
            id: id.into(),
            created_at: chrono::Utc::now(),
            key: JevKey {
                site: JevSite::TurnReview,
                jev_model: DEFAULT_JEV_MODEL.into(),
                big_model: big_model.into(),
                question_version: crate::jev::report::TURN_REVIEW_VERSION,
            },
            caught: 59,
            audited_misses: 1,
            estimate: 59.0 / 69.0,
            bound: 0.77,
            target: 0.9,
        };
        storage
            .record_jev_revert(&revert("other", "some-other-review-model"))
            .await
            .unwrap();
        assert!(!super::stored_turn_review_revert(&storage, &config)
            .await
            .unwrap());
        storage
            .record_jev_revert(&revert("mine", &review_model))
            .await
            .unwrap();
        assert!(super::stored_turn_review_revert(&storage, &config)
            .await
            .unwrap());
        config.jev.turn_review = JevMode::Shadow;
        assert!(!super::stored_turn_review_revert(&storage, &config)
            .await
            .unwrap());
    }

    // 071 review finding 3 and re-review nit 1: with a stored revert, the
    // turn-review line states the effective state (shadow, recording only)
    // and names the key's models.
    #[test]
    fn a_reverted_turn_review_line_says_it_records_only() {
        let s = settings(Some("k"), JevMode::On, JevMode::Off);
        let lines = startup_lines(&s, Some("claude-sonnet-5-5"));
        assert!(
            lines[0].starts_with("Jev shadow on for turn_review"),
            "{lines:?}"
        );
        assert!(
            lines[0].contains(
                "a stored drift revert for jev-1.14.0 with claude-sonnet-5-5 keeps it recording only"
            ),
            "{lines:?}"
        );
        assert!(!lines[0].contains("is skipped"), "{lines:?}");
    }

    // 067 review finding 11: the tool-risk line appears in shadow, names the
    // host, and is absent when the site is off.
    #[test]
    fn the_tool_risk_line_appears_in_shadow_and_not_when_off() {
        let mut s = settings(Some("k"), JevMode::Off, JevMode::Off);
        s.tool_risk = JevMode::Shadow;
        let lines = startup_lines(&s, None);
        // 068: the terms line follows the site lines.
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[1], super::TERMS_LINE);
        assert!(
            lines[0].starts_with("Jev shadow on for tool_risk:"),
            "{lines:?}"
        );
        assert!(lines[0].contains("api.typesafe.ai"), "{lines:?}");
        assert!(wants_client(&s));
        // 067 review finding 4: the line names every value sent and both
        // destinations.
        assert_eq!(
            lines[0],
            "Jev shadow on for tool_risk: sends pending tool calls as redacted projections \
             (the Bash command with heredoc bodies dropped; Write and Edit file paths; Read, \
             Grep and Glob file_path, path and pattern values; other tools' names and argument \
             names) to api.typesafe.ai; answers are recorded only, and the same projection goes \
             to the configured model backend for the label"
        );
        s.tool_risk = JevMode::Off;
        assert!(startup_lines(&s, None).is_empty());
        assert!(!wants_client(&s));
    }

    // 068 T002 (roadmap §8): TypeSafe's terms appear once, last, whenever
    // any site is on; never without a key or with every site off.
    #[test]
    fn the_terms_line_follows_the_site_lines_when_any_site_is_on() {
        let mut s = settings(Some("k"), JevMode::Off, JevMode::Off);
        assert!(startup_lines(&s, None).is_empty());
        s.turn_signals = JevMode::Shadow;
        let lines = startup_lines(&s, None);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("Jev shadow on for turn_signals:"));
        assert_eq!(
            lines[1],
            "TypeSafe's terms: no training on inputs; retention as long as reasonably \
             necessary; telemetry processed without restriction; some data kept indefinitely; \
             zero retention for enterprise only."
        );
        assert_eq!(lines[1], super::TERMS_LINE);
        let no_key = settings(None, JevMode::Shadow, JevMode::Off);
        assert_eq!(startup_lines(&no_key, None), [NO_KEY_LINE]);
    }

    // Review finding (defaults change): the turn-signal line says whether
    // that turn's user text is sent, from the setting itself.
    #[test]
    fn the_turn_signals_line_says_whether_user_text_is_sent() {
        let mut s = settings(Some("k"), JevMode::Off, JevMode::Off);
        s.turn_signals = JevMode::Shadow;
        s.send_user_text = true;
        let on = startup_lines(&s, None).join("\n");
        assert!(
            on.contains("that turn's user text, redacted, to pushback_reversal"),
            "{on}"
        );
        s.send_user_text = false;
        let off = startup_lines(&s, None).join("\n");
        assert!(off.contains("no user text"), "{off}");
        assert!(!off.contains("that turn's user text, redacted"), "{off}");
    }

    #[test]
    fn no_key_gives_exactly_one_line_and_no_client() {
        let s = settings(None, JevMode::Off, JevMode::Off);
        assert_eq!(startup_lines(&s, None), [NO_KEY_LINE]);
        assert_eq!(
            NO_KEY_LINE,
            "Jev off: TYPESAFE_API_KEY is not set, so no Jev site runs"
        );
        assert!(!wants_client(&s));
    }

    #[test]
    fn a_key_with_every_site_off_says_nothing_and_builds_no_client() {
        let s = settings(Some("ts-key-value-123"), JevMode::Off, JevMode::Off);
        assert!(startup_lines(&s, None).is_empty());
        assert!(!wants_client(&s));
    }

    #[test]
    fn each_shadowed_site_gets_a_line_naming_the_host_and_never_the_key() {
        let key = ["ts-", "secret", "-value-", "987"].concat();
        let s = settings(Some(&key), JevMode::Shadow, JevMode::Shadow);
        let lines = startup_lines(&s, None);
        // 068: two site lines, then the terms line.
        assert_eq!(lines.len(), 3);
        assert!(lines[..2].iter().all(|l| l.contains("api.typesafe.ai")));
        assert!(lines.iter().all(|l| !l.contains(&key)));
        assert_eq!(lines[2], super::TERMS_LINE);
        assert!(lines[0].contains("turn_review"));
        assert!(lines[1].contains("research_claims"));
        assert!(wants_client(&s));
    }

    // 066 T025: an `on` turn-review site describes the review skip, not the
    // injection warning (`on` is refused at startup in 066; the line is for
    // when it is allowed).
    #[test]
    fn the_turn_review_on_line_describes_the_skip() {
        let s = settings(Some("ts-key-value-123"), JevMode::On, JevMode::Off);
        let lines = startup_lines(&s, None);
        assert!(
            lines[0].starts_with("Jev on for turn_review"),
            "{}",
            lines[0]
        );
        assert!(
            lines[0].contains("end-of-turn review is skipped"),
            "{}",
            lines[0]
        );
        assert!(!lines[0].contains("advisory warning"), "{}", lines[0]);
    }

    // 070 review finding 2: an `on` tool-risk site says what the note does
    // and that the projection also goes to the label model.
    #[test]
    fn the_tool_risk_on_line_describes_the_note_and_the_label_model() {
        let mut s = settings(Some("ts-key-value-123"), JevMode::Off, JevMode::Off);
        s.tool_risk = JevMode::On;
        let lines = startup_lines(&s, None);
        let line = lines.iter().find(|l| l.contains("tool_risk")).unwrap();
        assert!(line.starts_with("Jev on for tool_risk"), "{line}");
        assert!(line.contains("notes"), "{line}");
        assert!(
            line.contains("configured model backend for the label"),
            "{line}"
        );
        assert!(!line.contains("pinned thresholds"), "{line}");
    }

    #[test]
    fn the_injection_site_gets_a_line_in_shadow_and_on_and_on_builds_the_client() {
        for (mode, lead) in [
            (JevMode::Shadow, "Jev shadow on for"),
            (JevMode::On, "Jev on for"),
        ] {
            let mut s = settings(Some("ts-key-value-123"), JevMode::Off, JevMode::Off);
            s.research_injection = mode;
            let lines = startup_lines(&s, None);
            // 068: the terms line follows the site line.
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert_eq!(lines[1], super::TERMS_LINE);
            assert!(lines[0].contains("research_injection"), "{}", lines[0]);
            assert!(lines[0].starts_with(lead), "{}", lines[0]);
            assert!(
                lines[0].contains("kept research pages (URL and capped text, redacted)"),
                "{}",
                lines[0]
            );
            assert!(lines[0].contains("api.typesafe.ai"), "{}", lines[0]);
            assert!(wants_client(&s));
        }
    }

    // 073 T025 (FR-014): a failing claims drift window stores a revert for
    // the four-part key, and the lookup then reports it holds; a passing
    // window stores nothing.
    #[tokio::test]
    async fn a_failing_claims_drift_window_stores_a_revert_that_then_holds() {
        use super::{claims_revert_holds, evaluate_claims_drift};
        use crate::error::Outcome;
        use crate::storage::jev::{JevOutcome, JevRecord, StoredSkipDecision};
        use crate::storage::jev_claim_revert::ClaimRevertKey;
        use crate::storage::SqliteStorage;
        use crate::traits::classifier::{JevMode, JevSite};
        use crate::traits::storage::Storage;
        use chrono::{TimeZone, Utc};
        let at = |m: i64| {
            Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap() + chrono::Duration::minutes(m)
        };
        let row = |i: i64, decision: StoredSkipDecision| JevRecord {
            id: format!("claim-{i:03}"),
            created_at: at(i),
            server_session_id: "server-1".into(),
            harness_session_id: None,
            site: JevSite::ResearchClaims,
            mode: JevMode::On,
            questions_json: serde_json::json!([{ "id": "relation_1", "version": 1,
                "option_order": [], "answer": "supports", "probabilities": null, "band": null }]),
            model_requested: "jev-1.14.0".into(),
            model_answered: Some("jev-1.14.0".into()),
            outcome: JevOutcome::Call(Outcome::Success),
            error_class: None,
            request_id: None,
            latency_ms: Some(90),
            input_tokens: Some(300),
            cost_usd: None,
            eval_id: None,
            invocation_id: Some("run-1".into()),
            claim_key: Some(format!("claim {i}")),
            source_ids: Some(vec!["s1".into()]),
            label_json: Some(
                serde_json::json!({ "support": "refuted", "verify_prompt_version": 1 }),
            ),
            label_source: Some("claude-opus-4-8/research-verify".into()),
            label_cost_usd: None,
            cooldown_suppressed: None,
            skip_decision: Some(decision),
            state_json: None,
            state_hash: None,
            transcript_ref: None,
            redaction_count: 0,
            truncated: false,
            applied: false,
        };
        let key = ClaimRevertKey {
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-opus-4-8".into(),
            question_version: 1,
            verify_prompt_version: 1,
        };
        let passing = SqliteStorage::connect(":memory:").await.unwrap();
        let rows: Vec<JevRecord> = (0..60)
            .map(|i| row(i, StoredSkipDecision::Answers))
            .collect();
        passing.record_jev(&rows).await.unwrap();
        assert_eq!(
            evaluate_claims_drift(&passing, &key, "revert-0", at(100))
                .await
                .unwrap(),
            None
        );
        assert!(!claims_revert_holds(&passing, &key).await.unwrap());
        let failing = SqliteStorage::connect(":memory:").await.unwrap();
        let mut rows: Vec<JevRecord> = (0..59)
            .map(|i| row(i, StoredSkipDecision::Answers))
            .collect();
        rows.push(row(59, StoredSkipDecision::Audit));
        failing.record_jev(&rows).await.unwrap();
        let revert = evaluate_claims_drift(&failing, &key, "revert-1", at(100))
            .await
            .unwrap()
            .expect("a revert");
        assert_eq!((revert.caught, revert.audited_misses), (59, 1));
        assert!(claims_revert_holds(&failing, &key).await.unwrap());
        let other = ClaimRevertKey {
            verify_prompt_version: 2,
            ..key
        };
        assert!(!claims_revert_holds(&failing, &other).await.unwrap());
    }
}

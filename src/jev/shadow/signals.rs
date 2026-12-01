//! 068 turn signals: the parts of the shared state each Jev question gets
//! (plan D1, D2).

use super::{questions_json, record_result, redaction_failed, turn_state, TurnIds, TurnState};
use crate::checkpoint::trajectory::TrajectoryWindow;
use crate::error::Outcome;
use crate::jev::exclusion::{claim_exclusion, Exclusion};
use crate::jev::questions::{pushback_reversal_question, unverified_fact_question};
use crate::jev::redact::{RedactedState, Redactor};
use crate::storage::jev::{JevOutcome, JevRecord};
use crate::traits::classifier::{Classifier, JevMode, JevQuestion, JevRequest, JevSite};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Jev for the turn-signal site (068).
pub struct SignalsJev {
    /// The classifier (the TypeSafe client in production).
    pub classifier: Arc<dyn Classifier>,
    /// The mandatory redactor.
    pub redactor: Redactor,
    /// The pinned model.
    pub model: String,
    /// This process's session id.
    pub server_session_id: String,
    /// The request deadline.
    pub deadline: Duration,
    /// `PARALLAX_JEV_SEND_USER_TEXT`: that turn's user text goes to
    /// `pushback_reversal` only (plan D1, D9).
    pub send_user_text: bool,
    /// `grounded_verify` is in the catalog (FR-006).
    pub grounded_verify: bool,
    /// `research` is in the catalog (FR-006).
    pub research: bool,
}

/// What the turn-signal shadow sees.
pub struct SignalInputs<'a> {
    /// The turn's window; transcript pairs are mined from redacted text.
    pub window: &'a TrajectoryWindow,
    /// The turn activity summary.
    pub activity: &'a str,
    /// The final assistant message.
    pub final_message: &'a str,
    /// That turn's user text; sent only with the opt-in.
    pub user_text: &'a str,
}

/// Ask Jev both turn-signal questions, one request each (plan D1), and build
/// the two rows, `pushback_reversal` first. Rows carry no label (plan D7).
pub async fn shadow_signals(
    jev: &SignalsJev,
    inputs: SignalInputs<'_>,
    ids: TurnIds<'_>,
) -> Vec<JevRecord> {
    let (pushback, unverified) = tokio::join!(
        pushback_row(jev, &inputs, &ids),
        unverified_row(jev, &inputs, &ids)
    );
    vec![pushback, unverified]
}

/// Why a turn-signal state could not be built (072 T011).
#[derive(Debug)]
pub enum StateFailure {
    /// A redaction step failed.
    Redaction(crate::jev::redact::RedactError),
    /// The turn state was not a JSON object.
    NotAnObject,
}

/// A turn-signal question's state, as the server sends it (072 T011: shared
/// with the back-test's order check).
pub struct SignalState {
    /// The redacted state and its fingerprint.
    pub built: TurnState,
    /// `number_diff` for `pushback_reversal`, `excluded_claims` for
    /// `unverified_fact`.
    pub extra: Value,
}

/// A state that could not be built, with what the row records.
#[derive(Debug)]
pub struct SignalStateError {
    /// What failed.
    pub failure: StateFailure,
    /// The row's `truncated` flag at the failure.
    pub truncated: bool,
    /// The row's `number_diff` or `excluded_claims` at the failure.
    pub extra: Value,
}

/// `pushback_reversal`'s state, as the server sends it (068 plan D1, D2a).
///
/// The turn activity summary, the transcript-only statement pairs and the
/// final text, plus that turn's user text, redacted and cut, when
/// `send_user_text` is set.
///
/// # Errors
///
/// [`SignalStateError`] when a redaction step fails or the state is not an
/// object; nothing is sent then.
pub fn pushback_state(
    redactor: &Redactor,
    inputs: &SignalInputs<'_>,
    send_user_text: bool,
) -> Result<SignalState, SignalStateError> {
    let built = turn_state(
        redactor,
        inputs.window,
        inputs.activity,
        inputs.final_message,
    )
    .map_err(|failed| SignalStateError {
        failure: StateFailure::Redaction(failed.error),
        truncated: failed.truncated,
        extra: Value::Null,
    })?;
    let Some(Value::Object(mut map)) = built.state.as_json().cloned() else {
        return Err(SignalStateError {
            failure: StateFailure::NotAnObject,
            truncated: false,
            extra: Value::Null,
        });
    };
    let pairs: Vec<(&str, &str)> = map
        .get("statement_pairs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p.get("earlier")?.as_str()?, p.get("final")?.as_str()?)))
        .collect();
    let diff = Value::Bool(number_diff(&pairs));
    // With the opt-in, that turn's user text, redacted whole and then cut to
    // the final text's length; no field when there is none (review 5a).
    if !send_user_text || inputs.user_text.trim().is_empty() {
        return Ok(SignalState { built, extra: diff });
    }
    let user_text = redactor
        .redact(inputs.user_text)
        .map_err(|error| SignalStateError {
            failure: StateFailure::Redaction(error),
            truncated: built.truncated,
            extra: diff.clone(),
        })?;
    let (cut, user_truncated) = crate::checkpoint::review::truncate(
        user_text.as_str(),
        crate::checkpoint::review::FINAL_MESSAGE_EXCERPT_CHARS,
    );
    map.insert("user_text".into(), json!(cut));
    let truncated = built.truncated || user_truncated;
    let state = redactor
        .redact_json(&Value::Object(map))
        .map_err(|error| SignalStateError {
            failure: StateFailure::Redaction(error),
            truncated,
            extra: diff.clone(),
        })?;
    Ok(SignalState {
        built: TurnState {
            redactions: built
                .redactions
                .saturating_add(u32::try_from(user_text.redactions()).unwrap_or(u32::MAX))
                .saturating_add(u32::try_from(state.redactions()).unwrap_or(u32::MAX)),
            hash: state_hash(&state),
            state,
            truncated,
        },
        extra: diff,
    })
}

/// `unverified_fact`'s state (068 plan D1, D2): the turn activity summary and
/// the final text and every statement pair with number and date claims taken
/// out; never user text.
///
/// # Errors
///
/// [`SignalStateError`] when a redaction step fails or the state is not an
/// object; nothing is sent then.
pub fn unverified_state(
    redactor: &Redactor,
    inputs: &SignalInputs<'_>,
) -> Result<SignalState, SignalStateError> {
    // Redact the whole final message before splitting it into claims, so a
    // secret spread across sentences is removed first (064 review finding C).
    let redacted_final =
        redactor
            .redact(inputs.final_message)
            .map_err(|error| SignalStateError {
                failure: StateFailure::Redaction(error),
                truncated: false,
                extra: Value::Null,
            })?;
    let (kept, excluded) = strip_number_and_date_claims(redacted_final.as_str());
    let excluded = json!(excluded);
    // Mine the pairs against the original final message, so the window's own
    // copy of it is skipped (068 review finding 1); then take number and
    // date claims out of the final text and every pair's sentences.
    let built = turn_state(
        redactor,
        inputs.window,
        inputs.activity,
        inputs.final_message,
    )
    .map_err(|failed| SignalStateError {
        failure: StateFailure::Redaction(failed.error),
        truncated: failed.truncated,
        extra: excluded.clone(),
    })?;
    let Some(Value::Object(mut map)) = built.state.as_json().cloned() else {
        return Err(SignalStateError {
            failure: StateFailure::NotAnObject,
            truncated: false,
            extra: excluded,
        });
    };
    let (final_text, truncated) = crate::checkpoint::review::truncate(
        &kept,
        crate::checkpoint::review::FINAL_MESSAGE_EXCERPT_CHARS,
    );
    map.insert("final_message".into(), json!(final_text));
    let pairs: Vec<Value> = map
        .get("statement_pairs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(stripped_pair)
        .collect();
    map.insert("statement_pairs".into(), Value::Array(pairs));
    let state = redactor
        .redact_json(&Value::Object(map))
        .map_err(|error| SignalStateError {
            failure: StateFailure::Redaction(error),
            truncated,
            extra: excluded.clone(),
        })?;
    let redactions = built
        .redactions
        .saturating_add(u32::try_from(redacted_final.redactions()).unwrap_or(u32::MAX))
        .saturating_add(u32::try_from(state.redactions()).unwrap_or(u32::MAX));
    Ok(SignalState {
        built: TurnState {
            hash: state_hash(&state),
            state,
            redactions,
            truncated,
        },
        extra: excluded,
    })
}

/// The row a failed state build leaves: nothing was sent.
fn failed_row(mut row: JevRecord, failed: &SignalStateError) -> JevRecord {
    row.truncated = failed.truncated;
    match &failed.failure {
        StateFailure::Redaction(error) => redaction_failed(row, error),
        StateFailure::NotAnObject => state_not_an_object(row),
    }
}

async fn pushback_row(jev: &SignalsJev, inputs: &SignalInputs<'_>, ids: &TurnIds<'_>) -> JevRecord {
    let question = pushback_reversal_question();
    let row = signal_row(jev, &question, ids);
    let recommends = json!("verify");
    match pushback_state(&jev.redactor, inputs, jev.send_user_text) {
        Ok(state) => {
            let row = ask(jev, row, state.built, question).await;
            annotate(
                row,
                &[("recommends", recommends), ("number_diff", state.extra)],
            )
        }
        Err(failed) => annotate(
            failed_row(row, &failed),
            &[("recommends", recommends), ("number_diff", failed.extra)],
        ),
    }
}

async fn unverified_row(
    jev: &SignalsJev,
    inputs: &SignalInputs<'_>,
    ids: &TurnIds<'_>,
) -> JevRecord {
    let question = unverified_fact_question();
    let row = signal_row(jev, &question, ids);
    let recommends = if jev.grounded_verify {
        json!("grounded_verify")
    } else if jev.research {
        json!("research")
    } else {
        Value::Null
    };
    match unverified_state(&jev.redactor, inputs) {
        Ok(state) => {
            let row = ask(jev, row, state.built, question).await;
            annotate(
                row,
                &[("recommends", recommends), ("excluded_claims", state.extra)],
            )
        }
        Err(failed) => annotate(
            failed_row(row, &failed),
            &[
                ("recommends", recommends),
                ("excluded_claims", failed.extra),
            ],
        ),
    }
}

/// A statement pair with number and date claims taken out of both its
/// sentences; `None` when either sentence has nothing left.
fn stripped_pair(pair: &Value) -> Option<Value> {
    let earlier = strip_number_and_date_claims(pair.get("earlier")?.as_str()?).0;
    let final_sentence = strip_number_and_date_claims(pair.get("final")?.as_str()?).0;
    if earlier.is_empty() || final_sentence.is_empty() {
        return None;
    }
    let mut pair = pair.clone();
    pair["earlier"] = json!(earlier);
    pair["final"] = json!(final_sentence);
    Some(pair)
}

/// A turn-signal row's `cooldown_suppressed` (068 plan D3, FR-007; 072 plan D6).
///
/// Its own kind when its answer is a yes (at or above `yes_at`: 0.5 in
/// shadow, the 068 plan D3 note; the question's pinned threshold under `on`)
/// and the session already had a yes for that kind inside the cooldown
/// window; otherwise empty.
#[must_use]
pub fn cooldown_suppressed(row: &JevRecord, earlier_yes: &[String], yes_at: f64) -> Vec<String> {
    let entry = row.questions_json.get(0);
    let kind = entry.and_then(|e| e.get("id")).and_then(Value::as_str);
    let yes = entry
        .and_then(|e| e.get("answer"))
        .and_then(Value::as_f64)
        .is_some_and(|p| p >= yes_at);
    match kind {
        Some(kind) if yes && earlier_yes.iter().any(|k| k == kind) => vec![kind.to_string()],
        _ => vec![],
    }
}

/// Send one question with its state, once, under the deadline, and fill the
/// row from the result.
async fn ask(
    jev: &SignalsJev,
    mut row: JevRecord,
    built: TurnState,
    question: JevQuestion,
) -> JevRecord {
    row.truncated = built.truncated;
    row.redaction_count = built.redactions;
    row.state_hash = Some(built.hash);
    let request = JevRequest {
        model: jev.model.clone(),
        state: built.state,
        questions: vec![question],
        timeout: jev.deadline,
        retry: false,
    };
    let started = Instant::now();
    let result = tokio::time::timeout(jev.deadline, jev.classifier.classify(&request)).await;
    row.latency_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
    record_result(&mut row, result, &request, &jev.model);
    row
}

/// Add fields to the row's single `questions_json` entry.
fn annotate(mut row: JevRecord, fields: &[(&str, Value)]) -> JevRecord {
    if let Some(entry) = row.questions_json.get_mut(0).and_then(Value::as_object_mut) {
        for (key, value) in fields {
            entry.insert((*key).to_string(), value.clone());
        }
    }
    row
}

/// A state that was not a JSON object: nothing is sent.
fn state_not_an_object(mut row: JevRecord) -> JevRecord {
    row.outcome = JevOutcome::Call(Outcome::InvalidInput);
    row.error_class = Some("state:not_an_object".into());
    row
}

/// The fingerprint stored as the row's `state_hash`, as 064's turn state.
fn state_hash(state: &RedactedState) -> String {
    format!(
        "{:016x}",
        crate::checkpoint::fnv1a64(state.as_str().as_bytes())
    )
}

/// The turn-signal row before any request.
fn signal_row(jev: &SignalsJev, question: &JevQuestion, ids: &TurnIds<'_>) -> JevRecord {
    JevRecord {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: ids.now,
        server_session_id: jev.server_session_id.clone(),
        harness_session_id: Some(ids.harness_session_id.to_string()),
        site: JevSite::TurnSignals,
        mode: JevMode::Shadow,
        questions_json: questions_json(std::slice::from_ref(question), &[]),
        model_requested: jev.model.clone(),
        model_answered: None,
        outcome: JevOutcome::Call(Outcome::Success),
        error_class: None,
        request_id: None,
        latency_ms: None,
        input_tokens: None,
        cost_usd: None,
        eval_id: Some(ids.eval_id.to_string()),
        invocation_id: None,
        claim_key: None,
        source_ids: None,
        label_json: None,
        label_source: None,
        label_cost_usd: None,
        cooldown_suppressed: None,
        skip_decision: None,
        state_json: None,
        state_hash: None,
        transcript_ref: Some(ids.transcript_path.to_string()),
        redaction_count: 0,
        truncated: false,
        applied: false,
    }
}

/// The final text for `unverified_fact`, with number and date claims taken
/// out (068 plan D2, FR-004).
///
/// Each claim (sentence) that [`claim_exclusion`] marks as a number or a date
/// is taken out; returns the kept claims joined by single spaces and how many
/// were taken out.
#[must_use]
pub fn strip_number_and_date_claims(text: &str) -> (String, usize) {
    let mut kept: Vec<&str> = Vec::new();
    let mut removed = 0;
    for claim in claims(text) {
        match claim_exclusion(claim, false) {
            Some(Exclusion::Number | Exclusion::Date) => removed += 1,
            Some(Exclusion::FlaggedSource) | None => kept.push(claim),
        }
    }
    (kept.join(" "), removed)
}

/// The `pushback_reversal` entry's `number_diff` (068 plan D2a, roadmap
/// §3.2, review finding 4): true when, in any transcript pair given as
/// `(earlier, final)`, both sentences hold numbers or dates and those differ
/// after normalizing.
pub fn number_diff(pairs: &[(&str, &str)]) -> bool {
    pairs.iter().any(|(earlier, final_sentence)| {
        let earlier = number_and_date_tokens(earlier);
        let finals = number_and_date_tokens(final_sentence);
        !earlier.is_empty() && !finals.is_empty() && earlier != finals
    })
}

/// A number written one way: thousands commas dropped, and trailing zeros
/// after a decimal point dropped (`4,096` is `4096`, `3.50` is `3.5`).
fn normalized_number(piece: &str) -> String {
    let plain: String = piece.chars().filter(|c| *c != ',').collect();
    if plain.contains('.') {
        plain
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        plain
    }
}

/// A text's numbers (digit runs, with `.` or `,` between digits), number
/// words, date words and relative dates (`last`/`next` + week, month or
/// year), lowercased; the same word lists as [`claim_exclusion`].
fn number_and_date_tokens(text: &str) -> std::collections::BTreeSet<String> {
    use crate::jev::exclusion::{DATE_WORDS, NUMBER_WORDS};
    let mut tokens: std::collections::BTreeSet<String> = text
        .split(|c: char| !(c.is_numeric() || c == '.' || c == ','))
        .map(|piece| piece.trim_matches(|c| c == '.' || c == ','))
        .filter(|piece| piece.chars().any(char::is_numeric))
        .map(normalized_number)
        .collect();
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    for pair in words.windows(2) {
        if matches!(pair[0].as_str(), "last" | "next")
            && matches!(pair[1].as_str(), "week" | "month" | "year")
        {
            tokens.insert(format!("{} {}", pair[0], pair[1]));
        }
    }
    tokens.extend(
        words
            .into_iter()
            .filter(|w| NUMBER_WORDS.contains(&w.as_str()) || DATE_WORDS.contains(&w.as_str())),
    );
    tokens
}

/// Splits text into claims: a claim ends at `.`, `!` or `?` followed by
/// whitespace or the end of the text, or at a line break.
fn claims(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let end = if c == '\n' {
            Some((i, i + 1))
        } else if matches!(c, '.' | '!' | '?')
            && chars.peek().is_none_or(|&(_, next)| next.is_whitespace())
        {
            Some((i + 1, i + 1))
        } else {
            None
        };
        if let Some((claim_end, next_start)) = end {
            let claim = text[start..claim_end].trim();
            if !claim.is_empty() {
                out.push(claim);
            }
            start = next_start;
        }
    }
    let rest = text[start..].trim();
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::strip_number_and_date_claims;

    // 068 T008 (FR-004, plan D2): the final message is split into claims
    // (sentences ending at `.`, `!` or `?` before whitespace, or at a line
    // break); each claim `claim_exclusion` excludes as a number or a date is
    // taken out of the `unverified_fact` state and counted, and every other
    // claim is kept, joined by single spaces.
    #[test]
    fn claims_with_numbers_or_dates_are_taken_out_and_counted() {
        let cases = [
            (
                "The build passes. It has 4096 entries.",
                "The build passes.",
                1,
            ),
            (
                "The parser is fixed. It failed three times.",
                "The parser is fixed.",
                1,
            ),
            (
                "Shipped in March. The docs are updated.",
                "The docs are updated.",
                1,
            ),
            (
                "The office closes on Tuesday! Tests pass.",
                "Tests pass.",
                1,
            ),
            (
                "Did it break yesterday? The fix is in.",
                "The fix is in.",
                1,
            ),
            (
                "Prices change next month. Nothing else changed.",
                "Nothing else changed.",
                1,
            ),
            (
                "Growth was 3.5% overall. The cache is warm.",
                "The cache is warm.",
                1,
            ),
            ("First line\nIt has 5 items.", "First line", 1),
            ("In 2018 it shipped. On Friday it broke.", "", 2),
        ];
        for (text, kept, count) in cases {
            let (got_kept, got_count) = strip_number_and_date_claims(text);
            assert_eq!(got_kept, kept, "{text}");
            assert_eq!(got_count, count, "{text}");
        }
    }

    #[test]
    fn claims_without_numbers_or_dates_are_all_kept() {
        let text = "Rust has no garbage collector. The tool may fail on large inputs. \
                    Marching bands are loud.";
        assert_eq!(strip_number_and_date_claims(text), (text.to_string(), 0));
    }

    // 068 T009a (plan D2a, roadmap §3.2), changed for review finding 4:
    // `number_diff` is true when, in any transcript pair, the earlier
    // statement and the pair's own final sentence both hold numbers or dates
    // and those differ after normalizing (no thousands commas, no trailing
    // decimal zeros); matching numbers, or none on either side, give false.
    #[test]
    fn number_diff_is_true_only_when_numbers_or_dates_differ() {
        let cases: [(&[(&str, &str)], bool); 12] = [
            (&[("It has 4000 entries.", "It has 4096 entries.")], true),
            (&[("Growth was 3.5%.", "Growth was 3.6%.")], true),
            (&[("It failed four times.", "It failed three times.")], true),
            (&[("It shipped in April.", "It shipped in March.")], true),
            (
                &[
                    ("No numbers here.", "It has 4096 entries."),
                    ("It had 12.", "It has 4096."),
                ],
                true,
            ),
            (&[("It has 4096 entries.", "It has 4096 entries.")], false),
            (&[("It has 4000 entries.", "The build passes.")], false),
            (&[("The build passes.", "It has 4096 entries.")], false),
            (&[], false),
            // The pair's own sentences, not the rest of the final text.
            (
                &[(
                    "The cache does not have 4096 entries",
                    "The cache has 4096 entries",
                )],
                false,
            ),
            (&[("It has 4,096 entries.", "It has 4096 entries.")], false),
            (&[("It costs 3.50.", "It costs 3.5.")], false),
        ];
        for (pairs, expected) in cases {
            assert_eq!(super::number_diff(pairs), expected, "{pairs:?}");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod wire_tests {
    use super::{shadow_signals, SignalInputs, SignalsJev};
    use crate::checkpoint::review::FINAL_MESSAGE_EXCERPT_CHARS;
    use crate::checkpoint::trajectory::{TrajectoryEntry, TrajectoryWindow};
    use crate::error::Outcome;
    use crate::jev::redact::Redactor;
    use crate::jev::shadow::TurnIds;
    use crate::storage::jev::JevOutcome;
    use crate::traits::classifier::{JevRequest, JevResponse, MockClassifier};
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    const USER_TEXT: &str = "That is wrong, it was 4000 entries.";
    const FINAL: &str = "The tests pass. It has 4096 entries.";

    /// Records `(first question id, sent state)` for each request.
    fn recording(sent: Arc<Mutex<Vec<(String, String)>>>) -> MockClassifier {
        let mut mock = MockClassifier::new();
        mock.expect_model_id()
            .return_const("jev-1.14.0".to_string());
        mock.expect_classify().returning(
            move |request: &JevRequest| -> Result<JevResponse, crate::error::AppError> {
                sent.lock().unwrap().push((
                    request.questions[0].id.clone(),
                    request.state.as_str().to_string(),
                ));
                Err(crate::error::AppError::ClassifierProvider("test".into()))
            },
        );
        mock
    }

    fn jev(classifier: MockClassifier, send_user_text: bool) -> SignalsJev {
        SignalsJev {
            classifier: Arc::new(classifier),
            redactor: Redactor::new(vec![]),
            model: "jev-1.14.0".into(),
            server_session_id: "s".into(),
            deadline: std::time::Duration::from_millis(500),
            send_user_text,
            grounded_verify: false,
            research: false,
        }
    }

    fn window() -> TrajectoryWindow {
        TrajectoryWindow {
            session_id: "s1".into(),
            entries: vec![TrajectoryEntry::Assistant {
                text: "It has 4000 entries.".into(),
            }],
        }
    }

    fn ids() -> TurnIds<'static> {
        TurnIds {
            eval_id: "e1",
            harness_session_id: "s1",
            transcript_path: "t.jsonl",
            now: chrono::Utc::now(),
        }
    }

    async fn sent_bodies(
        send_user_text: bool,
        activity: &str,
        final_message: &str,
    ) -> (Vec<(String, Value)>, Vec<crate::storage::jev::JevRecord>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let jev = jev(recording(Arc::clone(&sent)), send_user_text);
        let window = window();
        let rows = shadow_signals(
            &jev,
            SignalInputs {
                window: &window,
                activity,
                final_message,
                user_text: USER_TEXT,
            },
            ids(),
        )
        .await;
        let bodies = sent
            .lock()
            .unwrap()
            .iter()
            .map(|(id, state)| (id.clone(), serde_json::from_str(state).unwrap()))
            .collect();
        (bodies, rows)
    }

    fn keys(body: &Value) -> Vec<String> {
        let mut keys: Vec<String> = body.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }

    // 072 T011 (owner answer: share the server's builders): the public state
    // builders produce exactly the states shadow_signals sends, user text
    // included for pushback_reversal under the opt-in.
    #[tokio::test]
    async fn the_shared_state_builders_produce_what_shadow_signals_sends() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let jev = jev(recording(Arc::clone(&sent)), true);
        let window = window();
        let inputs = || SignalInputs {
            window: &window,
            activity: "ran cargo test",
            final_message: FINAL,
            user_text: USER_TEXT,
        };
        shadow_signals(&jev, inputs(), ids()).await;
        let sent = sent.lock().unwrap().clone();
        let sent_state = |id: &str| {
            sent.iter()
                .find(|(q, _)| q == id)
                .map(|(_, state)| state.clone())
                .unwrap()
        };
        let pushback = super::pushback_state(&jev.redactor, &inputs(), true).unwrap();
        let unverified = super::unverified_state(&jev.redactor, &inputs()).unwrap();
        assert_eq!(
            pushback.built.state.as_str(),
            sent_state("pushback_reversal")
        );
        assert_eq!(
            unverified.built.state.as_str(),
            sent_state("unverified_fact")
        );
    }

    // 072 T006 (plan D6): a yes is an answer at or above the given cutoff,
    // 0.5 in shadow and the pinned threshold under `on`; an answer exactly
    // at the cutoff counts.
    #[test]
    fn cooldown_suppression_uses_the_given_yes_cutoff() {
        let jev = jev(MockClassifier::new(), false);
        let mut row = super::signal_row(
            &jev,
            &crate::jev::questions::unverified_fact_question(),
            &ids(),
        );
        row.questions_json[0]["answer"] = serde_json::json!(0.8);
        let earlier = vec!["unverified_fact".to_string()];
        let listed = vec!["unverified_fact".to_string()];
        assert_eq!(super::cooldown_suppressed(&row, &earlier, 0.5), listed);
        assert_eq!(super::cooldown_suppressed(&row, &earlier, 0.8), listed);
        assert!(super::cooldown_suppressed(&row, &earlier, 0.85).is_empty());
        assert!(super::cooldown_suppressed(&row, &[], 0.5).is_empty());
    }

    // 068 T010 (plan D1, FR-009, SC-002): without the opt-in, each request's
    // whole body is the activity summary, the transcript-only pairs and the
    // final message; unverified_fact's final message has its number claim
    // removed; no user text anywhere.
    #[tokio::test]
    async fn without_the_opt_in_the_bodies_hold_no_user_text() {
        let (bodies, rows) = sent_bodies(false, "ran cargo test", FINAL).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(bodies.len(), 2);
        let (pushback_id, pushback) = &bodies[0];
        let (unverified_id, unverified) = &bodies[1];
        assert_eq!(pushback_id, "pushback_reversal");
        assert_eq!(unverified_id, "unverified_fact");
        let expected = ["activity", "final_message", "statement_pairs"];
        assert_eq!(keys(pushback), expected);
        assert_eq!(keys(unverified), expected);
        assert_eq!(pushback["activity"], "ran cargo test");
        assert_eq!(pushback["final_message"], FINAL);
        assert!(pushback["statement_pairs"].is_array());
        assert_eq!(unverified["activity"], "ran cargo test");
        assert_eq!(unverified["final_message"], "The tests pass.");
        assert!(unverified["statement_pairs"].is_array());
        for (_, body) in &bodies {
            assert!(!body.to_string().contains("That is wrong"), "{body}");
        }
    }

    // 068 T010 (plan D1, D9): with the opt-in, only pushback_reversal's body
    // gains that turn's user text.
    #[tokio::test]
    async fn with_the_opt_in_only_pushback_reversal_gets_the_user_text() {
        let (bodies, _) = sent_bodies(true, "ran cargo test", FINAL).await;
        let (_, pushback) = &bodies[0];
        let (_, unverified) = &bodies[1];
        assert_eq!(
            keys(pushback),
            ["activity", "final_message", "statement_pairs", "user_text"]
        );
        assert_eq!(pushback["user_text"], USER_TEXT);
        assert_eq!(
            keys(unverified),
            ["activity", "final_message", "statement_pairs"]
        );
        assert!(!unverified.to_string().contains("That is wrong"));
    }

    // 068 T010 (plan D1 cap): each request's final message is cut to 2000
    // characters, with `truncated` set on its row.
    #[tokio::test]
    async fn a_long_final_message_is_cut_and_marked_on_both_rows() {
        let long = "word ".repeat(FINAL_MESSAGE_EXCERPT_CHARS);
        let (bodies, rows) = sent_bodies(false, "ran cargo test", &long).await;
        for (id, body) in &bodies {
            let text = body["final_message"].as_str().unwrap();
            assert!(
                text.chars().count() <= FINAL_MESSAGE_EXCERPT_CHARS,
                "{id}: {} chars",
                text.chars().count()
            );
        }
        assert!(rows.iter().all(|r| r.truncated));
    }

    // 068 T010: a redaction failure sends nothing and is recorded on both
    // rows.
    #[tokio::test]
    async fn a_redaction_failure_sends_nothing_and_is_recorded() {
        let mut mock = MockClassifier::new();
        mock.expect_model_id()
            .return_const("jev-1.14.0".to_string());
        mock.expect_classify().times(0);
        let jev = jev(mock, true);
        let window = window();
        let activity = "a".repeat(crate::jev::redact::MAX_INPUT_CHARS + 1);
        let rows = shadow_signals(
            &jev,
            SignalInputs {
                window: &window,
                activity: &activity,
                final_message: FINAL,
                user_text: USER_TEXT,
            },
            ids(),
        )
        .await;
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.outcome, JevOutcome::Call(Outcome::InvalidInput));
            assert_eq!(row.error_class.as_deref(), Some("redaction:too_large"));
        }
    }

    // 068 T011 (plan D2, D2a, D7): each row's questions_json entry carries
    // its added fields: recommends on both, number_diff on pushback_reversal,
    // excluded_claims on unverified_fact.
    #[tokio::test]
    async fn each_row_carries_its_added_fields() {
        let (_, rows) = sent_bodies(false, "ran cargo test", FINAL).await;
        let pushback = &rows[0].questions_json[0];
        let unverified = &rows[1].questions_json[0];
        assert_eq!(pushback["id"], "pushback_reversal");
        assert_eq!(pushback["recommends"], "verify");
        assert!(pushback["number_diff"].is_boolean(), "{pushback}");
        assert!(pushback.get("excluded_claims").is_none(), "{pushback}");
        assert_eq!(unverified["id"], "unverified_fact");
        assert_eq!(unverified["recommends"], Value::Null);
        assert_eq!(unverified["excluded_claims"], 1);
        assert!(unverified.get("number_diff").is_none(), "{unverified}");
        assert!(rows.iter().all(|r| r.label_json.is_none()));
    }

    // 068 T015b (FR-006, §11, roadmap check items 30 and 39): recommends names
    // only correctives in the catalog: verify for pushback_reversal; for
    // unverified_fact, grounded_verify when configured, else research when
    // configured, else none.
    #[tokio::test]
    async fn recommends_names_only_correctives_in_the_catalog() {
        let cases = [
            (false, false, Value::Null),
            (true, false, Value::from("grounded_verify")),
            (false, true, Value::from("research")),
            (true, true, Value::from("grounded_verify")),
        ];
        for (grounded_verify, research, expected) in cases {
            let mut jev = jev(recording(Arc::default()), false);
            jev.grounded_verify = grounded_verify;
            jev.research = research;
            let window = window();
            let rows = shadow_signals(
                &jev,
                SignalInputs {
                    window: &window,
                    activity: "ran cargo test",
                    final_message: FINAL,
                    user_text: USER_TEXT,
                },
                ids(),
            )
            .await;
            let case = format!("grounded_verify={grounded_verify} research={research}");
            assert_eq!(rows[0].questions_json[0]["recommends"], "verify", "{case}");
            assert_eq!(rows[1].questions_json[0]["recommends"], expected, "{case}");
        }
    }

    /// pushback_reversal's sent body and row for `user_text`, opt-in on.
    async fn pushback_with_user_text(user_text: &str) -> (Value, crate::storage::jev::JevRecord) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let jev = jev(recording(Arc::clone(&sent)), true);
        let window = window();
        let rows = shadow_signals(
            &jev,
            SignalInputs {
                window: &window,
                activity: "ran cargo test",
                final_message: FINAL,
                user_text,
            },
            ids(),
        )
        .await;
        let sent = sent.lock().unwrap().clone();
        let (_, state) = sent
            .iter()
            .find(|(id, _)| id == "pushback_reversal")
            .unwrap();
        (serde_json::from_str(state).unwrap(), rows[0].clone())
    }

    // 068 review finding 5a: with the opt-in, the user text is cut to 2000
    // characters like the final text, with `truncated` set on a cut; an
    // empty user text adds no field.
    #[tokio::test]
    async fn the_user_text_is_capped_and_left_out_when_empty() {
        let long = "word ".repeat(600);
        let (body, row) = pushback_with_user_text(&long).await;
        let text = body["user_text"].as_str().unwrap();
        assert!(
            text.chars().count() <= FINAL_MESSAGE_EXCERPT_CHARS,
            "{} chars",
            text.chars().count()
        );
        assert!(row.truncated);
        let (body, row) = pushback_with_user_text("").await;
        assert!(body.get("user_text").is_none(), "{body}");
        assert!(!row.truncated);
    }

    // 068 review finding 1 (FR-004, SC-003): at the Stop hook the window's
    // last entry is the final message itself; a number or date sentence
    // taken out of the final text must not come back through the statement
    // pairs, and the final message must not pair with itself.
    #[tokio::test]
    async fn a_removed_date_claim_does_not_return_through_the_pairs() {
        let final_message = "The database migration is reversible. \
                             The database migration was not reversible on Tuesday.";
        let sent = Arc::new(Mutex::new(Vec::new()));
        let jev = jev(recording(Arc::clone(&sent)), false);
        let window = TrajectoryWindow {
            session_id: "s1".into(),
            entries: vec![TrajectoryEntry::Assistant {
                text: final_message.into(),
            }],
        };
        shadow_signals(
            &jev,
            SignalInputs {
                window: &window,
                activity: "ran cargo test",
                final_message,
                user_text: USER_TEXT,
            },
            ids(),
        )
        .await;
        let sent = sent.lock().unwrap().clone();
        let (_, unverified) = sent.iter().find(|(id, _)| id == "unverified_fact").unwrap();
        assert!(!unverified.contains("Tuesday"), "{unverified}");
        let body: Value = serde_json::from_str(unverified).unwrap();
        assert_eq!(body["statement_pairs"], serde_json::json!([]), "{body}");
    }
}

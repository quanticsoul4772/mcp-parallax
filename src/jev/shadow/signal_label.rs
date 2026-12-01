//! 072 (owner decision 2026-11-30): the checkpoint review's routed model
//! labels turn-signal rows. It answers the row's own question on the redacted
//! state Jev saw; its answer is the label (`{"correct": present}`). These
//! labels measure agreement with that model, not correctness.

use crate::jev::questions::{pushback_reversal_question, unverified_fact_question};
use crate::storage::jev::JevLabelUpdate;
use crate::traits::client::ModelClient;
use serde_json::json;

/// The label prompt's version; part of every label's source.
pub const SIGNAL_LABEL_PROMPT_VERSION: &str = "turn_signal_label_v1";

/// The `label_source` of labels from `model`. The threshold rule and the
/// drift check read only the configured review model's source.
#[must_use]
pub fn signal_label_source(model: &str) -> String {
    format!("{model}:{SIGNAL_LABEL_PROMPT_VERSION}")
}

/// The review model's label for one turn-signal row: `question_id` asked on
/// `state` (the redacted state Jev saw), with the model's source and cost.
/// The caller keeps the row's own `error_class`.
///
/// # Errors
///
/// A short reason when the question is unknown, the call fails or the answer
/// has no `present`; nothing is labeled then.
pub async fn label_signal(
    client: &dyn ModelClient,
    model: &str,
    question_id: &str,
    state: &str,
) -> Result<JevLabelUpdate, String> {
    let question = match question_id {
        "pushback_reversal" => pushback_reversal_question(),
        "unverified_fact" => unverified_fact_question(),
        _ => return Err("unknown question".into()),
    };
    let criteria = |name: &str| {
        question
            .options
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, c)| c.clone())
            .unwrap_or_default()
    };
    let prompt = format!(
        "{}\n\nAnswer present = true when: {}\nAnswer present = false when: {}\n\nTurn \
         state:\n{state}\n",
        question.instructions,
        criteria("true"),
        criteria("false")
    );
    let schema = json!({
        "type": "object",
        "properties": { "present": { "type": "boolean" } },
        "required": ["present"],
        "additionalProperties": false,
    });
    let completion = client
        .complete(&prompt, &schema)
        .await
        .map_err(|error| error.outcome().as_str().to_string())?;
    let present = completion
        .value
        .get("present")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| "no present".to_string())?;
    #[allow(clippy::cast_precision_loss)]
    let cost = completion.reported_cost_micros.map_or_else(
        || crate::telemetry::cost_usd(model, completion.input_tokens, completion.output_tokens),
        |micros| micros as f64 / 1_000_000.0,
    );
    Ok(JevLabelUpdate {
        label_json: Some(json!({ "correct": present })),
        label_source: Some(signal_label_source(model)),
        label_cost_usd: Some(cost),
        error_class: None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{label_signal, signal_label_source};
    use crate::error::AppError;
    use crate::jev::questions::unverified_fact_question;
    use crate::jev::redact::Redactor;
    use crate::traits::client::{Completion, MockModelClient};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn answering(value: serde_json::Value, reported: Option<u64>) -> MockModelClient {
        let mut client = MockModelClient::new();
        client.expect_complete().returning(move |_, _| {
            Ok(Completion {
                value: value.clone(),
                input_tokens: 30,
                output_tokens: 5,
                reported_cost_micros: reported,
            })
        });
        client
    }

    // The label asks the row's own question, with both criteria, on the
    // redacted state it is given (no secret reaches the prompt); `present`
    // becomes `correct`, with the model's source and cost.
    #[tokio::test]
    async fn the_label_asks_the_rows_question_on_the_state_and_maps_present_to_correct() {
        let secret = ["sk-", "label", "Probe", "Secret", "42"].concat();
        let state = Redactor::new(vec![secret.clone()])
            .redact_json(&json!({ "final_message": format!("Tests pass. Key {secret}.") }))
            .unwrap();
        let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&prompts);
        let mut client = MockModelClient::new();
        client.expect_complete().returning(move |prompt, _| {
            seen.lock().unwrap().push(prompt.to_string());
            Ok(Completion {
                value: json!({ "present": true }),
                input_tokens: 30,
                output_tokens: 5,
                reported_cost_micros: Some(1_500),
            })
        });
        let update = label_signal(
            &client,
            "claude-opus-4-8",
            "unverified_fact",
            state.as_str(),
        )
        .await
        .unwrap();
        assert_eq!(update.label_json, Some(json!({ "correct": true })));
        assert_eq!(
            update.label_source.as_deref(),
            Some("claude-opus-4-8:turn_signal_label_v1")
        );
        assert_eq!(
            update.label_source,
            Some(signal_label_source("claude-opus-4-8"))
        );
        assert_eq!(update.label_cost_usd, Some(0.0015));
        let prompt = prompts.lock().unwrap()[0].clone();
        let question = unverified_fact_question();
        assert!(prompt.contains(&question.instructions), "{prompt}");
        for (_, criteria) in &question.options {
            assert!(prompt.contains(criteria.as_deref().unwrap()), "{prompt}");
        }
        assert!(prompt.contains("Tests pass."), "{prompt}");
        assert!(!prompt.contains(&secret), "{prompt}");
    }

    // A failed call, an answer without `present` or an unknown question is
    // an error with a reason, and nothing is labeled.
    #[tokio::test]
    async fn a_failed_or_malformed_label_is_an_error_with_a_reason() {
        let mut erroring = MockModelClient::new();
        erroring.expect_complete().returning(|_, _| {
            Err(AppError::Timeout {
                what: "label",
                ms: 1,
            })
        });
        assert_eq!(
            label_signal(&erroring, "m", "unverified_fact", "{}")
                .await
                .unwrap_err(),
            "timeout"
        );
        assert_eq!(
            label_signal(&answering(json!({}), None), "m", "pushback_reversal", "{}")
                .await
                .unwrap_err(),
            "no present"
        );
        assert_eq!(
            label_signal(&MockModelClient::new(), "m", "action_class", "{}")
                .await
                .unwrap_err(),
            "unknown question"
        );
    }
}

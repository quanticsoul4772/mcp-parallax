//! The CLI's reply → a [`Completion`] or a classified error.
//!
//! 060 research.md D8; `contracts/claude-cli-call.md` §Reply classification.
//! Pure: reads documented fields of the reply the CLI prints, nothing else.
//! The reply is the `result` line of its `stream-json` output; one JSON
//! object on its own is read as the reply too.

use crate::error::AppError;
use crate::traits::client::Completion;
use crate::traits::runner::CliOutput;
use serde::Deserialize;
use serde_json::Value;

/// How much of the CLI's stderr an error carries.
const STDERR_CAP: usize = 2_000;

/// The reply fields Parallax reads; every other field is ignored.
#[derive(Debug, Deserialize)]
struct Reply {
    subtype: Option<String>,
    is_error: Option<bool>,
    terminal_reason: Option<String>,
    stop_reason: Option<String>,
    api_error_status: Option<u16>,
    /// The CLI's message: the answer text, or the error text on a failure.
    result: Option<String>,
    structured_output: Option<Value>,
    #[serde(default)]
    usage: Usage,
    total_cost_usd: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
struct Usage {
    #[serde(default, rename = "input_tokens")]
    input: u64,
    #[serde(default, rename = "cache_creation_input_tokens")]
    cache_creation: u64,
    #[serde(default, rename = "cache_read_input_tokens")]
    cache_read: u64,
    #[serde(default, rename = "output_tokens")]
    output: u64,
}

/// Messages from the CLI that name the subscription's usage limit, compared
/// in lower case (the 429 status is the primary signal; this catches a
/// limit reported without one).
const USAGE_LIMIT_MARKERS: [&str; 2] = ["usage limit", "hit your limit"];

/// Whether this run ended on a provider 5xx, which the client retries.
#[must_use]
pub fn is_server_error(output: &CliOutput) -> bool {
    parse(output).is_ok_and(|reply| {
        reply
            .api_error_status
            .is_some_and(|s| (500..=599).contains(&s))
    })
}

/// The reply object in `stdout`: the last line typed `result`, else the
/// whole of stdout when it is one object that carries no other type.
fn reply_object(stdout: &str) -> Result<Value, String> {
    let result_line = stdout
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|line| line["type"] == "result");
    if let Some(reply) = result_line {
        return Ok(reply);
    }
    let whole: Value = serde_json::from_str(stdout.trim()).map_err(|e| e.to_string())?;
    if whole.is_object() && whole.get("type").is_none() {
        Ok(whole)
    } else {
        Err("no line of type `result`".to_string())
    }
}

fn parse(output: &CliOutput) -> Result<Reply, AppError> {
    reply_object(&output.stdout)
        .and_then(|reply| serde_json::from_value(reply).map_err(|e| e.to_string()))
        .map_err(|e| {
            let stderr: String = output.stderr.chars().take(STDERR_CAP).collect();
            AppError::Client(format!(
                "claude CLI printed no JSON reply (exit {:?}: {e}); stderr: {stderr}",
                output.exit_code
            ))
        })
}

/// Classify one finished CLI run.
///
/// # Errors
///
/// [`AppError::Client`] when stdout holds no JSON reply (with stderr,
/// capped) or the provider answered 5xx; [`AppError::Refusal`] on a refusal;
/// [`AppError::ProviderRejected`] on another 4xx (a 401/403 says to sign in);
/// [`AppError::UsageLimit`] when the subscription's usage limit is reached;
/// [`AppError::ValidationFailure`] when the reply carries no structured
/// output, including when the CLI's own schema retries or turn cap ran out.
pub fn classify(output: &CliOutput) -> Result<Completion, AppError> {
    let reply = parse(output)?;
    let message = reply.result.clone().unwrap_or_default();
    if reply.stop_reason.as_deref() == Some("refusal") {
        return Err(AppError::Refusal(message));
    }
    // Only an error reply's text is the CLI speaking; on a success it is the
    // model's answer, which may mention a usage limit (060 review finding 2).
    let ended_in_error = (reply.is_error == Some(true)
        || reply.terminal_reason.as_deref() == Some("api_error"))
        && reply.structured_output.is_none();
    let names_usage_limit = ended_in_error && {
        let lower = message.to_lowercase();
        USAGE_LIMIT_MARKERS.iter().any(|m| lower.contains(m))
    };
    match reply.api_error_status {
        Some(status @ (401 | 403)) => {
            return Err(AppError::ProviderRejected {
                status,
                detail: format!(
                    "{message} — sign in to Claude Code (run `claude`, then `/login`) as the \
                     operator this server runs as"
                ),
            });
        }
        Some(429) => {
            return Err(AppError::UsageLimit(format!(
                "the Claude subscription's usage limit was reached: {message}"
            )));
        }
        Some(status @ 400..=499) => {
            return Err(AppError::ProviderRejected {
                status,
                detail: message,
            });
        }
        Some(status @ 500..=599) => {
            return Err(AppError::Client(format!(
                "claude CLI: the provider answered HTTP {status}: {message}"
            )));
        }
        _ if names_usage_limit => {
            return Err(AppError::UsageLimit(format!(
                "the Claude subscription's usage limit was reached: {message}"
            )));
        }
        _ => {}
    }
    match reply.subtype.as_deref() {
        Some("error_max_turns") => {
            return Err(AppError::ValidationFailure(
                "claude CLI reached its turn cap before producing the structured output".into(),
            ));
        }
        Some("error_max_structured_output_retries") => {
            return Err(AppError::ValidationFailure(
                "claude CLI could not produce output matching the schema".into(),
            ));
        }
        _ => {}
    }
    let value = reply.structured_output.ok_or_else(|| {
        AppError::ValidationFailure("claude CLI reply has no structured output".into())
    })?;
    let usage = reply.usage;
    Ok(Completion {
        value,
        input_tokens: usage.input + usage.cache_creation + usage.cache_read,
        output_tokens: usage.output,
        reported_cost_micros: reply.total_cost_usd.and_then(to_micros),
    })
}

/// Dollars → whole millionths, rounded; `None` for a figure that is not a
/// finite, non-negative amount (unknown, never a made-up zero).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // range checked just above the cast
fn to_micros(usd: f64) -> Option<u64> {
    let micros = (usd * 1_000_000.0).round();
    // The range excludes NaN and both infinities as well as negatives.
    (0.0..1e18).contains(&micros).then_some(micros as u64)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::error::AppError;
    use crate::traits::runner::CliOutput;
    use serde_json::json;

    fn reply(body: &serde_json::Value) -> CliOutput {
        CliOutput {
            exit_code: Some(0),
            stdout: body.to_string(),
            stderr: String::new(),
        }
    }

    /// 060 T008: a success with structured output is the completion; input
    /// tokens count the cached ones too, and the estimate is kept in
    /// millionths of a dollar.
    #[test]
    fn a_success_with_structured_output_is_the_completion() {
        let out = classify(&reply(&json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "structured_output": {"methodology": "weigh"},
            "usage": {
                "input_tokens": 2,
                "cache_creation_input_tokens": 2407,
                "cache_read_input_tokens": 100,
                "output_tokens": 375
            },
            "total_cost_usd": 0.013_382_4
        })))
        .unwrap();
        assert_eq!(out.value, json!({"methodology": "weigh"}));
        assert_eq!(out.input_tokens, 2 + 2407 + 100);
        assert_eq!(out.output_tokens, 375);
        assert_eq!(out.reported_cost_micros, Some(13_382));
    }

    /// 060 T008: a reply without a cost figure records none, not zero.
    #[test]
    fn a_reply_without_a_cost_records_none() {
        let out = classify(&reply(&json!({
            "subtype": "success",
            "is_error": false,
            "structured_output": {},
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })))
        .unwrap();
        assert_eq!(out.reported_cost_micros, None);
        assert_eq!(out.input_tokens, 1);
    }

    /// 060 T008: no structured output, the CLI's own schema retries running
    /// out, and the turn cap are schema failures.
    #[test]
    fn missing_structured_output_and_its_error_subtypes_are_validation_failures() {
        let cases = [
            json!({"subtype": "success", "is_error": false, "result": "plain text"}),
            json!({"subtype": "error_max_structured_output_retries", "is_error": true}),
            json!({"subtype": "error_max_turns", "is_error": true}),
        ];
        for case in cases {
            let err = classify(&reply(&case)).unwrap_err();
            assert!(
                matches!(err, AppError::ValidationFailure(_)),
                "{case}: {err:?}"
            );
        }
        let turns = classify(&reply(
            &json!({"subtype": "error_max_turns", "is_error": true}),
        ))
        .unwrap_err()
        .to_string();
        assert!(turns.contains("turn"), "{turns}");
    }

    /// 060 T021 (US4): a refusal is a refusal.
    #[test]
    fn a_refusal_is_a_refusal() {
        let err = classify(&reply(&json!({
            "subtype": "success", "is_error": true,
            "stop_reason": "refusal", "result": "I can't help with that."
        })))
        .unwrap_err();
        assert!(matches!(err, AppError::Refusal(_)), "{err:?}");
    }

    /// 060 T021 (US4, FR-010): a 401 or 403 says to sign in to Claude Code.
    #[test]
    fn an_auth_failure_says_to_sign_in() {
        for status in [401, 403] {
            let err = classify(&reply(&json!({
                "subtype": "success", "is_error": true,
                "api_error_status": status, "result": "Invalid API key · Please run /login"
            })))
            .unwrap_err();
            assert!(
                matches!(&err, AppError::ProviderRejected { status: s, detail }
                    if *s == status && detail.contains("sign in to Claude Code")),
                "{status}: {err:?}"
            );
        }
    }

    /// 060 T021 (US4, D10): a 429, or an API error naming a usage limit, is
    /// the subscription's usage limit.
    #[test]
    fn a_usage_limit_is_its_own_outcome() {
        let cases = [
            json!({"subtype": "success", "is_error": true, "api_error_status": 429, "result": "rate limited"}),
            json!({"subtype": "success", "is_error": true, "terminal_reason": "api_error",
                   "result": "Claude AI usage limit reached|1764000000"}),
        ];
        for case in cases {
            let err = classify(&reply(&case)).unwrap_err();
            assert!(
                matches!(&err, AppError::UsageLimit(m) if m.contains("usage limit")),
                "{case}: {err:?}"
            );
            assert_eq!(err.outcome(), crate::error::Outcome::UsageLimit);
        }
    }

    /// 060 review finding 2: a successful answer whose text mentions a usage
    /// limit is a successful answer, not the operator's limit.
    #[test]
    fn a_successful_answer_mentioning_a_usage_limit_is_a_success() {
        let out = classify(&reply(&json!({
            "subtype": "success", "is_error": false,
            "result": "The claim about the Pro plan's usage limit is refuted; you hit your limit after 5 hours.",
            "structured_output": {"verdict": "refuted"}
        })))
        .unwrap();
        assert_eq!(out.value, json!({"verdict": "refuted"}));
    }

    /// 060 T021 (US4): any other 4xx is a provider rejection carrying the
    /// CLI's message.
    #[test]
    fn another_client_error_is_a_provider_rejection() {
        let err = classify(&reply(&json!({
            "subtype": "success", "is_error": true,
            "api_error_status": 400, "result": "model not found"
        })))
        .unwrap_err();
        assert!(
            matches!(&err, AppError::ProviderRejected { status: 400, detail } if detail.contains("model not found")),
            "{err:?}"
        );
    }

    /// 060 T021 (US4): a 5xx is a server error, which the client retries.
    #[test]
    fn a_server_error_is_recognized_as_retryable() {
        for status in [500, 529] {
            let out =
                reply(&json!({"subtype": "success", "is_error": true, "api_error_status": status}));
            assert!(is_server_error(&out), "{status}");
        }
        for body in [
            json!({"subtype": "success", "is_error": true, "api_error_status": 400}),
            json!({"subtype": "success", "structured_output": {}}),
        ] {
            assert!(!is_server_error(&reply(&body)), "{body}");
        }
    }

    /// The reply of a `stream-json` run is its `result` line; the other lines
    /// are not read, and a stream without one has no reply.
    #[test]
    fn a_stream_is_answered_by_its_result_line() {
        let stream = |lines: &[serde_json::Value]| CliOutput {
            exit_code: Some(0),
            stdout: lines.iter().map(|l| l.to_string() + "\n").collect(),
            stderr: String::new(),
        };
        let init = json!({"type": "system", "subtype": "init"});
        let assistant = json!({"type": "assistant", "message": {"content": []}});
        let result = json!({
            "type": "result", "subtype": "success", "structured_output": {"ok": true}
        });
        let out = classify(&stream(&[init.clone(), assistant.clone(), result])).unwrap();
        assert_eq!(out.value, json!({"ok": true}));
        for cut in [vec![init.clone()], vec![init, assistant]] {
            let err = classify(&stream(&cut)).unwrap_err();
            assert!(matches!(err, AppError::Client(_)), "{err:?}");
        }
    }

    /// 060 T008: stdout with no JSON reply is a client error carrying stderr,
    /// capped at 2,000 characters.
    #[test]
    fn unparseable_stdout_is_a_client_error_with_capped_stderr() {
        let out = CliOutput {
            exit_code: Some(1),
            stdout: "not json".into(),
            stderr: "e".repeat(5_000),
        };
        let err = classify(&out).unwrap_err();
        assert!(
            matches!(&err, AppError::Client(m)
                if m.contains(&"e".repeat(2_000)) && !m.contains(&"e".repeat(2_001))),
            "stderr missing or not capped: {err:?}"
        );
    }
}

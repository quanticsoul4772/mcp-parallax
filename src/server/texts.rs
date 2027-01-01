//! Turning a finished call into its `invocation_texts` row: which tools are
//! kept, redaction, and the length cap.
//!
//! Only a redacted string leaves this module. When redaction fails there is no
//! row. The text is never logged.

use crate::jev::redact::{RedactError, Redactor};
use crate::storage::invocation_texts::{InvocationText, RETENTION_DAYS};
use crate::traits::storage::Storage;
use chrono::{DateTime, Utc};
use rmcp::model::ErrorData;
use serde::Serialize;
use serde_json::{json, Value};

/// The tools whose text is kept. The checkpoint tools and the memory tools have
/// their own records or store.
const KEPT_TOOLS: [&str; 8] = [
    "verify",
    "unstick",
    "diverge",
    "decide",
    "elicit",
    "grounded_verify",
    "check",
    "research",
];

/// The most characters either field holds, the cut mark included.
const MAX_FIELD_CHARS: usize = 64_000;

/// What ends a field that was cut.
const CUT_MARK: &str = " ...[cut at 64000 characters]";

/// Say at startup whether call text is kept, and where.
pub(super) fn log_recording(on: bool, database: &str) {
    if on {
        tracing::info!(
            %database,
            table = "invocation_texts",
            retention_days = RETENTION_DAYS,
            "call text recording on: redacted arguments and results are kept locally"
        );
    } else {
        tracing::info!("call text recording off (PARALLAX_RECORD_CONTENT=off)");
    }
}

/// A call's arguments as JSON, for its row.
pub(super) fn arguments_json<P: Serialize>(params: &P) -> Option<Value> {
    serde_json::to_value(params)
        .map_err(|e| tracing::warn!(error = %e, "call arguments not kept: not serializable"))
        .ok()
}

/// One call's text, held until the call ends. Not yet redacted.
pub(super) struct PendingText {
    arguments: Value,
    result: Option<Value>,
}

impl PendingText {
    /// `None` when `tool`'s text is not kept.
    pub(super) fn new(tool: &str, arguments: Option<Value>) -> Option<Self> {
        let arguments = arguments.filter(|_| KEPT_TOOLS.contains(&tool))?;
        Some(Self {
            arguments,
            result: None,
        })
    }

    /// The structured result of a successful call.
    pub(super) fn answered<T: Serialize>(&mut self, value: &T) {
        self.result = serde_json::to_value(value)
            .map_err(|e| tracing::warn!(error = %e, "call result not kept: not serializable"))
            .ok();
    }

    /// The error a failed or cancelled call returns: its message starts with
    /// the outcome name.
    pub(super) fn failed(&mut self, error: &ErrorData) {
        self.result = Some(json!({ "error": error.message }));
    }

    /// Redact, cap and store. A failure only logs: it never fails the call.
    pub(super) async fn write(
        self,
        storage: &dyn Storage,
        invocation_id: &str,
        tool: &str,
        created_at: DateTime<Utc>,
    ) {
        let redactor = Redactor::from_env();
        let redact = |value: &Value| {
            redactor
                .redact_json_clipped(value)
                .map(|state| state.as_str().to_string())
        };
        match self.into_row(redact, invocation_id, tool, created_at) {
            Ok(Some(row)) => {
                if let Err(e) = storage.record_call_text(&row).await {
                    tracing::error!(error = %e, "invocation text write failed");
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(error = %e, "call text not kept: redaction failed");
            }
        }
    }

    /// The row to store: `Ok(None)` when there is no result to keep, an error
    /// when either field could not be redacted.
    fn into_row(
        self,
        redact: impl Fn(&Value) -> Result<String, RedactError>,
        invocation_id: &str,
        tool: &str,
        created_at: DateTime<Utc>,
    ) -> Result<Option<InvocationText>, RedactError> {
        let Some(result) = self.result else {
            return Ok(None);
        };
        Ok(Some(InvocationText {
            invocation_id: invocation_id.to_string(),
            tool: tool.to_string(),
            created_at,
            arguments: cap(redact(&self.arguments)?),
            result: cap(redact(&result)?),
        }))
    }
}

/// `text` cut to [`MAX_FIELD_CHARS`] characters, ending in [`CUT_MARK`] when it
/// was longer. Applied after redaction, so a cut cannot split a secret into a
/// part that no longer looks like one.
fn cap(mut text: String) -> String {
    if text.char_indices().nth(MAX_FIELD_CHARS).is_none() {
        return text;
    }
    let keep = MAX_FIELD_CHARS - CUT_MARK.chars().count();
    if let Some((at, _)) = text.char_indices().nth(keep) {
        text.truncate(at);
        text.push_str(CUT_MARK);
    }
    text
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// A log sink the test can read back.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What [`log_recording`] writes at startup.
    fn startup_log(on: bool) -> String {
        let sink = Captured::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        // Other tests reach these callsites on threads with no subscriber,
        // which can cache them as disabled: register them, then rebuild.
        log_recording(on, "some/parallax.db");
        tracing::callsite::rebuild_interest_cache();
        sink.0.lock().unwrap().clear();
        log_recording(on, "some/parallax.db");
        let bytes = sink.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn the_startup_log_says_recording_is_on_and_where() {
        let log = startup_log(true);
        assert!(log.contains("call text recording on"), "{log}");
        assert!(log.contains("some/parallax.db"), "{log}");
        assert!(log.contains("invocation_texts"), "{log}");
    }

    #[test]
    fn the_startup_log_says_recording_is_off() {
        let log = startup_log(false);
        assert!(
            log.contains("call text recording off (PARALLAX_RECORD_CONTENT=off)"),
            "{log}"
        );
        assert!(!log.contains("call text recording on"), "{log}");
    }

    #[test]
    fn a_field_at_the_cap_is_left_whole() {
        let text = "a".repeat(MAX_FIELD_CHARS);
        assert_eq!(cap(text.clone()), text);
    }

    #[test]
    fn a_longer_field_is_cut_on_a_char_boundary_and_marked() {
        let cut = cap("é".repeat(MAX_FIELD_CHARS + 1));
        assert_eq!(cut.chars().count(), MAX_FIELD_CHARS);
        assert!(cut.starts_with('é'));
        assert!(cut.ends_with(CUT_MARK));
    }

    #[test]
    fn the_mark_names_the_cap() {
        assert!(CUT_MARK.contains(&MAX_FIELD_CHARS.to_string()));
    }

    fn pending() -> PendingText {
        let mut pending = PendingText::new("verify", Some(json!({ "claim": "c" }))).unwrap();
        pending.answered(&json!({ "verdict": "supported" }));
        pending
    }

    #[test]
    fn a_redaction_failure_gives_no_row() {
        let fails = |_: &Value| Err(RedactError::Pattern("boom".into()));
        assert!(pending()
            .into_row(fails, "id", "verify", Utc::now())
            .is_err());
    }

    #[test]
    fn a_failure_on_the_result_alone_gives_no_row_either() {
        let fails_on_result = |value: &Value| {
            if value.get("verdict").is_some() {
                Err(RedactError::Pattern("boom".into()))
            } else {
                Ok(value.to_string())
            }
        };
        assert!(pending()
            .into_row(fails_on_result, "id", "verify", Utc::now())
            .is_err());
    }

    #[test]
    fn both_fields_go_through_the_redactor() {
        let mark = |_: &Value| Ok("redacted".to_string());
        let row = pending()
            .into_row(mark, "id", "verify", Utc::now())
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.arguments.as_str(), row.result.as_str()),
            ("redacted", "redacted")
        );
    }

    #[test]
    fn only_the_reasoning_tools_are_kept() {
        for tool in KEPT_TOOLS {
            assert!(PendingText::new(tool, Some(json!({}))).is_some(), "{tool}");
        }
        for tool in [
            "checkpoint_action",
            "checkpoint_batch",
            "checkpoint_turn",
            "save",
            "recall",
            "forget",
            "surface",
        ] {
            assert!(PendingText::new(tool, Some(json!({}))).is_none(), "{tool}");
        }
    }

    #[test]
    fn without_arguments_nothing_is_kept() {
        assert!(PendingText::new("verify", None).is_none());
    }
}

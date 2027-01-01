//! OTLP export (007): telemetry as a pure function of the records.
//!
//! One span + metric set per tool invocation and per checkpoint evaluation,
//! derived from the record structs at the exact points the records are
//! written — one measurement, two sinks (FR-009). Off by default: providers
//! exist only when a standard OTLP endpoint variable is present and
//! `OTEL_SDK_DISABLED` is not true (honored app-side — the Rust SDK does
//! not implement it, upstream #1936). Telemetry failures never propagate
//! (FR-006); diagnostics ride the existing stderr `tracing` subscriber.

use crate::checkpoint::CheckpointRecord;
use crate::error::{ConfigError, Outcome};
use crate::telemetry::InvocationRecord;
use opentelemetry::metrics::{Counter, Histogram, MeterProvider as _};
use opentelemetry::trace::{Span, SpanKind, Status, Tracer, TracerProvider as _};
use opentelemetry::{Array, KeyValue, StringValue, Value};
use opentelemetry_sdk::metrics::exporter::PushMetricExporter;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider, SpanExporter};
use opentelemetry_sdk::Resource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

mod trace_context;

use trace_context::parent_context;
pub use trace_context::CallerTrace;

/// Bound on the per-provider shutdown flush (FR-010).
pub const FLUSH_TIMEOUT_MS: u64 = 5_000;

/// `service.name` fallback when the environment doesn't set one.
pub const SERVICE_NAME: &str = "mcp-parallax";

/// The conventions' renamed provider key — the semconv crate (1.36) predates
/// the `gen_ai.system` → `gen_ai.provider.name` rename (research.md D5).
const GEN_AI_PROVIDER_NAME: &str = "gen_ai.provider.name";

/// GenAI semconv attribute keys — declared locally because the upstream
/// `opentelemetry_semantic_conventions` crate deprecated these in the 0.32
/// train (CI `-D warnings` makes the deprecation a hard error). The literals
/// below are the canonical identifiers OTel collectors receive; the test
/// assertions in this module verify against the same strings.
const GEN_AI_OPERATION_NAME: &str = "gen_ai.operation.name";
const GEN_AI_REQUEST_MODEL: &str = "gen_ai.request.model";
const GEN_AI_TOKEN_TYPE: &str = "gen_ai.token.type";
const GEN_AI_USAGE_INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";
const GEN_AI_USAGE_OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";

/// GenAI-standard token-usage histogram buckets (research.md D4).
const TOKEN_BUCKETS: [f64; 14] = [
    1.0,
    4.0,
    16.0,
    64.0,
    256.0,
    1_024.0,
    4_096.0,
    16_384.0,
    65_536.0,
    262_144.0,
    1_048_576.0,
    4_194_304.0,
    16_777_216.0,
    67_108_864.0,
];

/// Fast-path switch: emission points pay one atomic load when disabled
/// (FR-005).
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Process-global handles — set once at init. The global OTel provider
/// registry is deliberately NOT used: instruments are held here, created
/// from our own providers (S1 finding: `global::meter` is unwired unless a
/// global provider is installed).
static HANDLES: OnceLock<Handles> = OnceLock::new();

struct Handles {
    tracer: SdkTracer,
    invocations: Counter<u64>,
    invocation_duration: Histogram<f64>,
    cost: Counter<f64>,
    token_usage: Histogram<u64>,
    checkpoint_evaluations: Counter<u64>,
    checkpoint_duration: Histogram<f64>,
    push_evaluations: Counter<u64>,
    consolidation_actions: Counter<u64>,
}

/// Owns the providers; dropped/shut down by `main` on exit.
pub struct Guard {
    tracer_provider: SdkTracerProvider,
    meter_provider: SdkMeterProvider,
}

impl Guard {
    /// Flush buffered telemetry without shutting down (test harnesses read
    /// in-memory exporters between emissions).
    ///
    /// # Errors-as-logs
    ///
    /// Failures are warn-logged, never propagated (FR-006).
    pub fn flush(&self) {
        if let Err(e) = self.tracer_provider.force_flush() {
            tracing::warn!("telemetry trace flush failed: {e}");
        }
        if let Err(e) = self.meter_provider.force_flush() {
            tracing::warn!("telemetry metric flush failed: {e}");
        }
    }

    /// Shut both providers down within the bounded window (FR-010) —
    /// shutdown drains and exports the queue itself, so no separate flush
    /// (a pre-flush would wait on the SDK's own internal timeout FIRST,
    /// pushing the worst case past the bound — review finding 2). Failures
    /// are warn-logged, never propagated — a dead collector must not
    /// affect exit. Worst case: 2 × `FLUSH_TIMEOUT_MS`.
    pub fn shutdown(&self) {
        let timeout = Duration::from_millis(FLUSH_TIMEOUT_MS);
        if let Err(e) = self.tracer_provider.shutdown_with_timeout(timeout) {
            tracing::warn!("telemetry trace shutdown failed: {e}");
        }
        if let Err(e) = self.meter_provider.shutdown_with_timeout(timeout) {
            tracing::warn!("telemetry metric shutdown failed: {e}");
        }
    }
}

/// The endpoint variables that constitute enablement (any present —
/// generic or signal-specific).
const ENDPOINT_VARS: [&str; 3] = [
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
];

/// The pure enablement gate (research.md D2): endpoint present and not
/// disabled. Pure over a lookup so the truth table tests with maps — no
/// process-env mutation (analysis finding U1).
///
/// `OTEL_SDK_DISABLED` follows the OTel spec's lenient semantics
/// (case-insensitive `"true"` disables, anything else does not) — a named
/// exception to the loud-malformed-config convention: the variable's
/// contract is OTel's, not ours.
///
/// # Errors
///
/// A present endpoint that does not parse as a URL is a [`ConfigError`]
/// naming the variable — never a silent fallback.
fn gate(lookup: &dyn Fn(&str) -> Option<String>) -> Result<bool, ConfigError> {
    if lookup("OTEL_SDK_DISABLED").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")) {
        return Ok(false);
    }
    let mut any = false;
    for var in ENDPOINT_VARS {
        if let Some(value) = lookup(var).filter(|v| !v.trim().is_empty()) {
            // 0.32 treats schemeless endpoints as https; a value that can't
            // parse even with a scheme assumed is a configuration error.
            let candidate = if value.contains("://") {
                value
            } else {
                format!("https://{value}")
            };
            if candidate.parse::<reqwest::Url>().is_err() {
                return Err(ConfigError::Invalid(match var {
                    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT" => "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                    "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT" => "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
                    _ => "OTEL_EXPORTER_OTLP_ENDPOINT",
                }));
            }
            any = true;
        }
    }
    Ok(any)
}

/// Initialize telemetry from the environment (FR-004). Returns `None` when
/// disabled — no providers, no exporter, no egress.
///
/// # Errors
///
/// [`ConfigError`] for a present-but-malformed endpoint variable.
pub fn init(instance_id: &str) -> Result<Option<Guard>, ConfigError> {
    if !gate(&|key| std::env::var(key).ok())? {
        return Ok(None);
    }
    let span_exporter = match opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .build()
    {
        Ok(exporter) => exporter,
        Err(e) => {
            tracing::error!("OTLP span exporter construction failed: {e}");
            return Err(ConfigError::Invalid(
                "OTEL_EXPORTER_OTLP_* (exporter construction - see stderr)",
            ));
        }
    };
    let metric_exporter = match opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .build()
    {
        Ok(exporter) => exporter,
        Err(e) => {
            tracing::error!("OTLP metric exporter construction failed: {e}");
            return Err(ConfigError::Invalid(
                "OTEL_EXPORTER_OTLP_* (exporter construction - see stderr)",
            ));
        }
    };
    Ok(Some(init_with_exporters(
        span_exporter,
        metric_exporter,
        instance_id,
    )))
}

/// Build providers/instruments from explicit exporters and enable emission.
///
/// `init` uses this with the OTLP exporters; integration tests inject the
/// SDK's in-memory exporters — the export boundary is the SDK's own
/// abstraction, deliberately not wrapped in a bespoke seam (plan,
/// Constitution IV note).
pub fn init_with_exporters<S, M>(span_exporter: S, metric_exporter: M, instance_id: &str) -> Guard
where
    S: SpanExporter + 'static,
    M: PushMetricExporter + 'static,
{
    let mut resource = Resource::builder().with_attributes([
        KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
        KeyValue::new("service.instance.id", instance_id.to_string()),
    ]);
    // Resource::builder honors OTEL_SERVICE_NAME via its env detector; the
    // fallback applies only when the operator didn't choose a name.
    if std::env::var("OTEL_SERVICE_NAME").is_err() {
        resource = resource.with_service_name(SERVICE_NAME);
    }
    let resource = resource.build();

    let tracer_provider = SdkTracerProvider::builder()
        .with_batch_exporter(span_exporter)
        .with_resource(resource.clone())
        .build();
    let meter_provider = SdkMeterProvider::builder()
        .with_periodic_exporter(metric_exporter)
        .with_resource(resource)
        .build();

    let meter = meter_provider.meter(SERVICE_NAME);
    let handles = Handles {
        tracer: tracer_provider.tracer(SERVICE_NAME),
        invocations: meter
            .u64_counter("parallax.invocations")
            .with_unit("{invocation}")
            .with_description("Completed tool invocations by tool/model/outcome")
            .build(),
        invocation_duration: meter
            .f64_histogram("parallax.invocation.duration")
            .with_unit("s")
            .with_description("Tool invocation latency")
            .build(),
        cost: meter
            .f64_counter("parallax.cost")
            .with_unit("USD")
            .with_description("Computed invocation cost")
            .build(),
        token_usage: meter
            .u64_histogram("gen_ai.client.token.usage")
            .with_unit("{token}")
            .with_boundaries(TOKEN_BUCKETS.to_vec())
            .with_description("Model token usage per invocation")
            .build(),
        checkpoint_evaluations: meter
            .u64_counter("parallax.checkpoint.evaluations")
            .with_unit("{evaluation}")
            .with_description("Checkpoint evaluations by boundary/verdict")
            .build(),
        checkpoint_duration: meter
            .f64_histogram("parallax.checkpoint.duration")
            .with_unit("s")
            .with_description("Checkpoint evaluation latency")
            .build(),
        push_evaluations: meter
            .u64_counter("parallax.push.evaluations")
            .with_unit("{evaluation}")
            .with_description("Push evaluations by outcome (surfaced/silent/fail-open)")
            .build(),
        consolidation_actions: meter
            .u64_counter("parallax.consolidation.actions")
            .with_unit("{action}")
            .with_description("Consolidation actions by kind (supersede/merge/capture)")
            .build(),
    };
    // First init wins; a second init (tests) keeps the existing handles —
    // emission still flows to the first exporters, which is what the
    // process-global test harness expects. The warn makes the disconnect
    // visible if production ever inits twice (review finding 6).
    if HANDLES.set(handles).is_err() {
        tracing::warn!(
            "telemetry handles already initialized - emission flows to the first init's exporters"
        );
    }
    ENABLED.store(true, Ordering::Release);

    Guard {
        tracer_provider,
        meter_provider,
    }
}

/// `gen_ai.provider.name` from the attributed model id.
fn provider_of(model: &str) -> &'static str {
    if model.starts_with("voyage") {
        "voyageai"
    } else {
        "anthropic"
    }
}

/// Span timing from a record: end = `created_at`, start = end − latency.
fn record_window(
    created_at: chrono::DateTime<chrono::Utc>,
    latency_ms: u64,
) -> (SystemTime, SystemTime) {
    let end: SystemTime = created_at.into();
    let start = end
        .checked_sub(Duration::from_millis(latency_ms))
        .unwrap_or(end);
    (start, end)
}

/// What Jev did during one call (064), taken from the rows written for it.
/// Exported as `parallax.jev.*` span attributes beside the record's own.
#[derive(Debug, Clone, PartialEq)]
pub struct JevSpanSummary {
    /// The configured mode: `on` when the call's injection site is on (065),
    /// otherwise `shadow`; taken from configuration, not the rows.
    pub mode: crate::traits::classifier::JevMode,
    /// Requests sent (rows that neither were excluded nor had no time left
    /// nor failed redaction).
    pub requests: u32,
    /// Claims excluded in code.
    pub excluded: u32,
    /// Requests that did not end in success.
    pub failures: u32,
    /// The summed Jev cost; `None` without rows.
    pub cost_usd: Option<f64>,
    /// The first row's request wall time (the turn site has one row).
    pub latency_ms: Option<u64>,
    /// Time the call waited on Jev beyond its own work.
    pub critical_path_ms: u64,
    /// Kept pages the injection screen warned on (065); `None` without
    /// injection rows.
    pub injection_warned: Option<u32>,
    /// Kept pages the injection screen could not screen (065); `None`
    /// without injection rows.
    pub injection_unscreened: Option<u32>,
    /// Turn review (071): whether the review was skipped; `None` without a
    /// turn-review row.
    pub turn_applied: Option<bool>,
    /// Turn review (071): the row's skip decision; `None` when it has none.
    pub skip_decision: Option<&'static str>,
    /// Research claims (073): claims Jev settled under `on`; `None` without
    /// on-mode claim rows.
    pub claims_settled: Option<u32>,
    /// Research claims (073): claims drawn for the ensemble audit.
    pub claims_audited: Option<u32>,
    /// Research claims (073): claims with no settle decision possible.
    pub claims_blocked: Option<u32>,
}

impl JevSpanSummary {
    /// Summarize a call's rows.
    #[must_use]
    pub fn from_rows(
        rows: &[crate::storage::jev::JevRecord],
        critical_path_ms: u64,
        mode: crate::traits::classifier::JevMode,
    ) -> Self {
        use crate::storage::jev::JevOutcome;
        use crate::traits::classifier::JevSite;
        let sent = |row: &&crate::storage::jev::JevRecord| {
            row.outcome != JevOutcome::Excluded
                && !row.error_class.as_deref().is_some_and(|class| {
                    matches!(class, "no_time_left" | "disabled_after_401" | "no_slot")
                        || class.starts_with("redaction:")
                })
        };
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let injection: Vec<_> = rows
            .iter()
            .filter(|r| r.site == JevSite::ResearchInjection)
            .collect();
        let band = |r: &&&crate::storage::jev::JevRecord| {
            r.questions_json[0]["band"].as_str().map(String::from)
        };
        let injection_count = |keep: &dyn Fn(Option<String>) -> bool| {
            (!injection.is_empty())
                .then(|| count(injection.iter().filter(|r| keep(band(r))).count()))
        };
        let turn = rows.iter().find(|r| r.site == JevSite::TurnReview);
        let decided: Vec<_> = rows
            .iter()
            .filter(|r| {
                r.site == JevSite::ResearchClaims
                    && r.mode == crate::traits::classifier::JevMode::On
                    && r.skip_decision.is_some()
            })
            .collect();
        let decided_count = |d: crate::storage::jev::StoredSkipDecision| {
            (!decided.is_empty()).then(|| {
                count(
                    decided
                        .iter()
                        .filter(|r| r.skip_decision == Some(d))
                        .count(),
                )
            })
        };
        Self {
            mode,
            claims_settled: decided_count(crate::storage::jev::StoredSkipDecision::Skip),
            claims_audited: decided_count(crate::storage::jev::StoredSkipDecision::Audit),
            claims_blocked: decided_count(crate::storage::jev::StoredSkipDecision::Blocked),
            turn_applied: turn.map(|r| r.applied),
            skip_decision: turn
                .and_then(|r| r.skip_decision)
                .map(crate::storage::jev::StoredSkipDecision::as_str),
            injection_warned: injection_count(&|b| b.as_deref() == Some("warned")),
            injection_unscreened: (!injection.is_empty()).then(|| {
                count(
                    injection
                        .iter()
                        .filter(|r| !crate::jev::report::injection::is_screened(r))
                        .count(),
                )
            }),
            requests: count(rows.iter().filter(sent).count()),
            excluded: count(
                rows.iter()
                    .filter(|r| r.outcome == JevOutcome::Excluded)
                    .count(),
            ),
            failures: count(
                rows.iter()
                    .filter(sent)
                    .filter(|r| r.outcome != JevOutcome::Call(Outcome::Success))
                    .count(),
            ),
            cost_usd: if rows.is_empty() {
                None
            } else {
                Some(rows.iter().filter_map(|r| r.cost_usd).sum())
            },
            latency_ms: rows.first().and_then(|r| r.latency_ms),
            critical_path_ms,
        }
    }

    fn attributes(&self, checkpoint: bool) -> Vec<KeyValue> {
        let mut attributes = vec![
            KeyValue::new("parallax.jev.mode", self.mode.as_str()),
            KeyValue::new("parallax.jev.requests", i64::from(self.requests)),
            KeyValue::new("parallax.jev.failures", i64::from(self.failures)),
            KeyValue::new(
                "parallax.jev.critical_path_ms",
                i64::try_from(self.critical_path_ms).unwrap_or(i64::MAX),
            ),
        ];
        if let Some(cost) = self.cost_usd {
            attributes.push(KeyValue::new("parallax.jev.cost_usd", cost));
        }
        if let (Some(warned), Some(unscreened)) = (self.injection_warned, self.injection_unscreened)
        {
            attributes.push(KeyValue::new(
                "parallax.jev.injection.warned",
                i64::from(warned),
            ));
            attributes.push(KeyValue::new(
                "parallax.jev.injection.unscreened",
                i64::from(unscreened),
            ));
        }
        // 073: research claims decided under `on`.
        if let (Some(settled), Some(audited), Some(blocked)) = (
            self.claims_settled,
            self.claims_audited,
            self.claims_blocked,
        ) {
            attributes.push(KeyValue::new(
                "parallax.jev.claims_settled",
                i64::from(settled),
            ));
            attributes.push(KeyValue::new(
                "parallax.jev.claims_audited",
                i64::from(audited),
            ));
            attributes.push(KeyValue::new(
                "parallax.jev.claims_blocked",
                i64::from(blocked),
            ));
        }
        // 071: a turn-review row's skip outcome.
        if let Some(applied) = self.turn_applied {
            attributes.push(KeyValue::new("parallax.jev.applied", applied));
        }
        if let Some(decision) = self.skip_decision {
            attributes.push(KeyValue::new("parallax.jev.skip_decision", decision));
        }
        if checkpoint {
            if let Some(latency) = self.latency_ms {
                attributes.push(KeyValue::new(
                    "parallax.jev.latency_ms",
                    i64::try_from(latency).unwrap_or(i64::MAX),
                ));
            }
        } else {
            attributes.push(KeyValue::new(
                "parallax.jev.excluded",
                i64::from(self.excluded),
            ));
        }
        attributes
    }
}

/// Text hooks added to `claude_cli` calls, present when a call got any.
fn outside_text_attributes(record: &InvocationRecord) -> impl Iterator<Item = KeyValue> {
    let calls = record
        .outside_text_calls
        .map(|calls| KeyValue::new("parallax.outside_text.calls", i64::from(calls)));
    let characters = record.outside_text_chars.map(|characters| {
        let characters = i64::try_from(characters).unwrap_or(i64::MAX);
        KeyValue::new("parallax.outside_text.characters", characters)
    });
    calls.into_iter().chain(characters)
}

/// Export one invocation record (data-model §3). Fire-and-forget; a single
/// atomic load when telemetry is disabled. The span starts under `caller`'s
/// trace when given (058).
pub fn emit_invocation(
    record: &InvocationRecord,
    caller: Option<&CallerTrace>,
    jev: Option<&JevSpanSummary>,
) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };

    let (start, end) = record_window(record.created_at, record.latency_ms);
    let outcome = record.outcome.as_str();
    let provider = provider_of(&record.model);

    let mut attributes = vec![
        KeyValue::new(GEN_AI_OPERATION_NAME, "execute_tool"),
        KeyValue::new(GEN_AI_REQUEST_MODEL, record.model.clone()),
        #[allow(clippy::cast_possible_wrap)] // token counts far below i64::MAX
        KeyValue::new(GEN_AI_USAGE_INPUT_TOKENS, record.input_tokens as i64),
        #[allow(clippy::cast_possible_wrap)]
        KeyValue::new(GEN_AI_USAGE_OUTPUT_TOKENS, record.output_tokens as i64),
        KeyValue::new(GEN_AI_PROVIDER_NAME, provider),
        KeyValue::new("parallax.tool", record.tool.clone()),
        KeyValue::new("parallax.outcome", outcome),
        KeyValue::new("parallax.cost_usd", record.cost_usd),
        KeyValue::new("parallax.session_id", record.session_id.clone()),
        // 018 D6: the full participant set alongside the attributed model,
        // and whether any of them priced off the fallback (FR-012).
        KeyValue::new(
            "parallax.models",
            opentelemetry::Value::Array(
                record
                    .models
                    .iter()
                    .map(|m| opentelemetry::StringValue::from(m.clone()))
                    .collect::<Vec<_>>()
                    .into(),
            ),
        ),
        KeyValue::new("parallax.cost_estimated", record.cost_estimated),
    ];
    // 019: present only for the one tool that has a rigor tier. Absent rather
    // than "none" — an attribute that is there for every tool would say
    // nothing, and the query that matters is "what did runs at this tier
    // cost", which needs the tiered runs separable from the untiered ones.
    if let Some(depth) = record.depth.as_ref() {
        attributes.push(KeyValue::new("parallax.depth", depth.clone()));
    }
    // 028: the caller's effort override, on the same present-or-absent
    // reasoning as depth — absent means configuration decided, which is
    // already knowable, so an attribute on every span would say nothing. The
    // 007 contract requires the exported surface and the record to agree; a
    // column with no attribute is exactly the disagreement it forbids.
    if let Some(effort) = record.effort.as_ref() {
        attributes.push(KeyValue::new("parallax.effort", effort.clone()));
    }
    if let Some(passes) = record.passes {
        attributes.push(KeyValue::new("parallax.passes", i64::from(passes)));
    }
    // 059: the research run's Exa cost, present when the record has one.
    if let Some(search_cost) = record.search_cost_usd {
        attributes.push(KeyValue::new("parallax.search.cost_usd", search_cost));
    }
    // 074 T020: the run's label-pass usage, present when the record has it.
    if let Some(tokens) = record.label_input_tokens {
        let tokens = i64::try_from(tokens).unwrap_or(i64::MAX);
        attributes.push(KeyValue::new("parallax.jev.label_input_tokens", tokens));
    }
    if let Some(tokens) = record.label_output_tokens {
        let tokens = i64::try_from(tokens).unwrap_or(i64::MAX);
        attributes.push(KeyValue::new("parallax.jev.label_output_tokens", tokens));
    }
    if let Some(cost) = record.label_cost_usd {
        attributes.push(KeyValue::new("parallax.jev.label_cost_usd", cost));
    }
    attributes.extend(outside_text_attributes(record));
    // 060: what the cost figure rests on; both bases are estimates.
    if let Some(basis) = record.cost_basis {
        attributes.push(KeyValue::new("parallax.cost_basis", basis.as_str()));
    }
    // 064: what Jev did, from the rows written for this invocation.
    if let Some(jev) = jev {
        attributes.extend(jev.attributes(false));
    }
    // 061: research's page counts, present on research records.
    if let Some(fetched) = record.pages_fetched {
        attributes.push(KeyValue::new(
            "parallax.research.pages_fetched",
            i64::from(fetched),
        ));
    }
    if let Some(kept) = record.pages_kept {
        attributes.push(KeyValue::new(
            "parallax.research.pages_kept",
            i64::from(kept),
        ));
    }
    if record.outcome != Outcome::Success {
        attributes.push(KeyValue::new("error.type", outcome));
    }

    let mut span = handles
        .tracer
        .span_builder(format!("parallax.{}", record.tool))
        .with_kind(SpanKind::Client)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(caller));
    span.set_status(if record.outcome == Outcome::Success {
        Status::Ok
    } else {
        Status::error(outcome.to_string())
    });
    span.end_with_timestamp(end);

    emit_invocation_metrics(handles, record, outcome, provider);
}

/// Metric emission for one invocation, split out of [`emit_invocation`] to
/// keep each function within the project's length budget (Principle VII).
/// The cost-metric emissions for one record, one per model, summing to the
/// record's `cost_usd` (060 review finding 4). On the CLI basis the Claude
/// models' share is one figure, attributed to the record's model; any other
/// model keeps its own price-table emission.
fn cost_emissions(record: &InvocationRecord) -> Vec<(String, f64)> {
    let priced = |model: &str, usage: crate::telemetry::Usage| {
        crate::telemetry::cost_usd(model, usage.input_tokens, usage.output_tokens)
    };
    if record.cost_basis == Some(crate::telemetry::CostBasis::CliEstimate) {
        let mut out: Vec<(String, f64)> = record
            .usage_by_model
            .iter()
            .filter(|(model, _)| !model.starts_with("claude"))
            .map(|(model, usage)| (model.to_string(), priced(model, usage)))
            .collect();
        out.push((
            record.model.clone(),
            record.cost_usd - record.non_claude_cost(),
        ));
        return out;
    }
    record
        .usage_by_model
        .iter()
        .map(|(model, usage)| (model.to_string(), priced(model, usage)))
        .collect()
}

fn emit_invocation_metrics(
    handles: &Handles,
    record: &InvocationRecord,
    outcome: &'static str,
    provider: &'static str,
) {
    let base = [
        KeyValue::new("parallax.tool", record.tool.clone()),
        KeyValue::new(GEN_AI_REQUEST_MODEL, record.model.clone()),
        KeyValue::new("parallax.outcome", outcome),
    ];
    handles.invocations.add(1, &base);
    #[allow(clippy::cast_precision_loss)] // latency in seconds, ms precision is ample
    handles.invocation_duration.record(
        record.latency_ms as f64 / 1000.0,
        &[
            KeyValue::new("parallax.tool", record.tool.clone()),
            KeyValue::new("parallax.outcome", outcome),
        ],
    );
    // 018 D6: cost and token usage are recorded ONCE PER PARTICIPATING MODEL,
    // each with that model's own attribute. Both instruments were already
    // keyed by model, so this is what they always meant — the sum is
    // unchanged and the granularity is new. The invocation counter above is
    // deliberately NOT split: adding per model would stop it counting
    // invocations. With one model every emission below is byte-identical to
    // pre-018 (SC-004).
    for (model, cost) in cost_emissions(record) {
        handles.cost.add(
            cost,
            &[
                KeyValue::new("parallax.tool", record.tool.clone()),
                KeyValue::new(GEN_AI_REQUEST_MODEL, model),
            ],
        );
    }
    for (model, usage) in record.usage_by_model.iter() {
        for (kind, count) in [
            ("input", usage.input_tokens),
            ("output", usage.output_tokens),
        ] {
            handles.token_usage.record(
                count,
                &[
                    KeyValue::new(GEN_AI_TOKEN_TYPE, kind),
                    KeyValue::new(GEN_AI_REQUEST_MODEL, model.to_string()),
                    KeyValue::new(GEN_AI_PROVIDER_NAME, provider_of(model)),
                    KeyValue::new("parallax.tool", record.tool.clone()),
                ],
            );
        }
    }
    // An exit with no usage at all (cancelled, or failed before any pass)
    // still records its zero cost against the attributed model, exactly as
    // before.
    if record.usage_by_model.is_empty() {
        handles.cost.add(
            record.cost_usd,
            &[
                KeyValue::new("parallax.tool", record.tool.clone()),
                KeyValue::new(GEN_AI_REQUEST_MODEL, record.model.clone()),
            ],
        );
        for (kind, count) in [
            ("input", record.input_tokens),
            ("output", record.output_tokens),
        ] {
            handles.token_usage.record(
                count,
                &[
                    KeyValue::new(GEN_AI_TOKEN_TYPE, kind),
                    KeyValue::new(GEN_AI_REQUEST_MODEL, record.model.clone()),
                    KeyValue::new(GEN_AI_PROVIDER_NAME, provider),
                    KeyValue::new("parallax.tool", record.tool.clone()),
                ],
            );
        }
    }
}

/// Export one checkpoint record (data-model §4). Signal KINDS only — never
/// evidence strings (FR-008). The span starts under `caller`'s trace when
/// given (058).
pub fn emit_checkpoint(
    record: &CheckpointRecord,
    caller: Option<&CallerTrace>,
    jev: Option<&JevSpanSummary>,
) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };

    let (start, end) = record_window(record.created_at, record.latency_ms);
    let boundary = record.boundary.as_str();
    let verdict = record.verdict.as_str();
    let signal_kinds: Vec<StringValue> = record
        .signals_fired
        .iter()
        .map(|s| StringValue::from(s.kind.as_str().to_string()))
        .collect();

    let mut attributes = vec![
        KeyValue::new("parallax.checkpoint.boundary", boundary),
        KeyValue::new("parallax.checkpoint.verdict", verdict),
        KeyValue::new(
            "parallax.checkpoint.signals",
            Value::Array(Array::String(signal_kinds)),
        ),
        KeyValue::new("parallax.checkpoint.suppressed", record.suppressed),
        KeyValue::new("parallax.checkpoint.fail_open", record.fail_open),
        KeyValue::new("parallax.checkpoint.review_ran", record.review_ran),
        KeyValue::new("parallax.checkpoint.cost_usd", record.cost_usd),
        KeyValue::new("parallax.session_id", record.session_id.clone()),
    ];
    // 066: why the review was skipped or audited, when it was.
    if let Some(by) = record.review_skipped_by {
        attributes.push(KeyValue::new(
            "parallax.checkpoint.review_skipped_by",
            by.as_str(),
        ));
    }
    // 064: what Jev did, from the row written for this evaluation.
    if let Some(jev) = jev {
        attributes.extend(jev.attributes(true));
    }

    let mut span = handles
        .tracer
        .span_builder(format!("parallax.checkpoint.{boundary}"))
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(caller));
    // Fail-open is data, not an error: the evaluation completed (data-model §4).
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);

    handles.checkpoint_evaluations.add(
        1,
        &[
            KeyValue::new("parallax.checkpoint.boundary", boundary),
            KeyValue::new("parallax.checkpoint.verdict", verdict),
            KeyValue::new("parallax.checkpoint.suppressed", record.suppressed),
            KeyValue::new("parallax.checkpoint.fail_open", record.fail_open),
        ],
    );
    #[allow(clippy::cast_precision_loss)]
    handles.checkpoint_duration.record(
        record.latency_ms as f64 / 1000.0,
        &[
            KeyValue::new("parallax.checkpoint.boundary", boundary),
            KeyValue::new("parallax.checkpoint.verdict", verdict),
        ],
    );
}

/// Mirror one tool-risk row (067) as a span at the same exit point as its write.
///
/// The row is written off the gate's response path, so it is its own span
/// with no caller trace. With the site on (070), `critical_path_ms` is the
/// time the gate waited for Jev; in shadow it is zero.
pub fn emit_tool_risk(row: &crate::storage::jev::JevRecord, critical_path_ms: u64) {
    emit_off_path_row(row, "parallax.jev.tool_risk", critical_path_ms, true);
}

/// Mirror one turn-signal row (068 plan D7a) as its own span when it is
/// written, off the Stop hook's response path; the critical path is zero.
pub fn emit_turn_signals(row: &crate::storage::jev::JevRecord) {
    // 072 T009: an `on` row says whether it was delivered.
    let with_applied = row.mode == crate::traits::classifier::JevMode::On;
    emit_off_path_row(row, "parallax.jev.turn_signals", 0, with_applied);
}

/// Mirror one stored turn-review drift revert (071) as its own span, at the
/// same exit point as its write; the turn's checkpoint span is already
/// written, so the revert has no parent.
pub fn emit_turn_review_revert(revert: &crate::storage::jev_revert::JevRevert) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };
    let attributes = vec![
        KeyValue::new("parallax.jev.site", revert.key.site.as_str()),
        KeyValue::new("parallax.jev.drift.jev_model", revert.key.jev_model.clone()),
        KeyValue::new(
            "parallax.jev.drift.review_model",
            revert.key.big_model.clone(),
        ),
        KeyValue::new(
            "parallax.jev.drift.question_version",
            i64::from(revert.key.question_version),
        ),
        KeyValue::new("parallax.jev.drift.caught", i64::from(revert.caught)),
        KeyValue::new(
            "parallax.jev.drift.audited_misses",
            i64::from(revert.audited_misses),
        ),
        KeyValue::new("parallax.jev.drift.bound", revert.bound),
        KeyValue::new("parallax.jev.drift.target", revert.target),
    ];
    let (start, end) = record_window(revert.created_at, 0);
    let mut span = handles
        .tracer
        .span_builder("parallax.jev.turn_review_revert")
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(None));
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);
}

/// Mirror one stored research-claims drift revert (073) as its own span; the
/// research invocation's span is already written, so it has no parent.
pub fn emit_research_claims_revert(revert: &crate::storage::jev_claim_revert::ClaimRevert) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };
    let attributes = vec![
        KeyValue::new("parallax.jev.site", "research_claims"),
        KeyValue::new("parallax.jev.drift.jev_model", revert.key.jev_model.clone()),
        KeyValue::new(
            "parallax.jev.drift.review_model",
            revert.key.big_model.clone(),
        ),
        KeyValue::new(
            "parallax.jev.drift.question_version",
            i64::from(revert.key.question_version),
        ),
        KeyValue::new("parallax.jev.drift.caught", i64::from(revert.caught)),
        KeyValue::new(
            "parallax.jev.drift.audited_misses",
            i64::from(revert.audited_misses),
        ),
        KeyValue::new("parallax.jev.drift.bound", revert.bound),
        KeyValue::new("parallax.jev.drift.target", revert.target),
    ];
    let (start, end) = record_window(revert.created_at, 0);
    let mut span = handles
        .tracer
        .span_builder("parallax.jev.research_claims_revert")
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(None));
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);
}

/// Mirror one stored turn-signal drift revert (072 T009) as its own span.
/// The labels command writes reverts in another process, so the server
/// exports each one it finds at startup.
pub fn emit_signal_revert(revert: &crate::storage::jev_signal_revert::SignalRevert) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };
    let attributes = vec![
        KeyValue::new(
            "parallax.jev.site",
            crate::traits::classifier::JevSite::TurnSignals.as_str(),
        ),
        KeyValue::new("parallax.jev.drift.jev_model", revert.key.jev_model.clone()),
        KeyValue::new(
            "parallax.jev.drift.question_id",
            revert.key.question_id.clone(),
        ),
        KeyValue::new(
            "parallax.jev.drift.question_version",
            i64::from(revert.key.question_version),
        ),
        KeyValue::new("parallax.jev.drift.correct", i64::from(revert.correct)),
        KeyValue::new("parallax.jev.drift.incorrect", i64::from(revert.incorrect)),
        KeyValue::new("parallax.jev.drift.bound", revert.bound),
        KeyValue::new("parallax.jev.drift.target", revert.target),
    ];
    let (start, end) = record_window(revert.created_at, 0);
    let mut span = handles
        .tracer
        .span_builder("parallax.jev.signal_revert")
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(None));
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);
}

/// One Jev row written off a hook's response path, as a span named `name`
/// with no caller trace. The mode is the row's; `critical_path_ms` is the
/// time the hook waited for Jev (070: the tool-risk gate when on, else 0);
/// `with_applied` adds `parallax.jev.applied` (070 FR-013).
fn emit_off_path_row(
    row: &crate::storage::jev::JevRecord,
    name: &'static str,
    critical_path_ms: u64,
    with_applied: bool,
) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };
    let summary = JevSpanSummary::from_rows(std::slice::from_ref(row), critical_path_ms, row.mode);
    let mut attributes = summary.attributes(true);
    if with_applied {
        attributes.push(KeyValue::new("parallax.jev.applied", row.applied));
    }
    attributes.push(KeyValue::new(
        "parallax.session_id",
        row.harness_session_id.clone().unwrap_or_default(),
    ));
    let (start, end) = record_window(row.created_at, row.latency_ms.unwrap_or(0));
    let mut span = handles
        .tracer
        .span_builder(name)
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(None));
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);
}

/// Mirror one consolidation audit record (017) as a span + counter at the
/// same exit point as the store write (007 FR-009). Attributes carry ids,
/// action, and session only — never memory content.
pub fn emit_consolidation(
    record: &crate::memory::consolidate::ConsolidationRecord,
    caller: Option<&CallerTrace>,
) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };
    let action = record.action.as_str();
    let attributes = vec![
        KeyValue::new("parallax.consolidation.action", action),
        KeyValue::new("parallax.consolidation.source_id", record.source_id.clone()),
        KeyValue::new(
            "parallax.consolidation.target_id",
            record.target_id.clone().unwrap_or_default(),
        ),
        KeyValue::new(
            "parallax.session_id",
            record.session_id.clone().unwrap_or_default(),
        ),
    ];
    let (start, end) = record_window(record.created_at, 0);
    let mut span = handles
        .tracer
        .span_builder("parallax.consolidation")
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(caller));
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);
    handles
        .consolidation_actions
        .add(1, &[KeyValue::new("parallax.consolidation.action", action)]);
}

/// Mirror one push evaluation record (016) as a span + counter.
///
/// Emitted at the same exit point as the store write (007 FR-009 — the
/// surfaces cannot disagree). Attributes carry counts and outcomes only —
/// never memory content or ids (the checkpoint no-evidence rule).
pub fn emit_push(record: &crate::memory::push::PushRecord, caller: Option<&CallerTrace>) {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    let Some(handles) = HANDLES.get() else {
        return;
    };

    let (start, end) = record_window(record.created_at, record.latency_ms);
    let surfaced_count = record.surfaced_ids.len();
    let attributes = vec![
        KeyValue::new(
            "parallax.push.surfaced_count",
            i64::try_from(surfaced_count).unwrap_or(i64::MAX),
        ),
        KeyValue::new("parallax.push.fail_open", record.fail_open),
        #[allow(clippy::cast_possible_wrap)] // token counts far below i64::MAX
        KeyValue::new("gen_ai.usage.input_tokens", record.input_tokens as i64),
        KeyValue::new("parallax.session_id", record.session_id.clone()),
    ];

    let mut span = handles
        .tracer
        .span_builder("parallax.push")
        .with_kind(SpanKind::Internal)
        .with_start_time(start)
        .with_attributes(attributes)
        .start_with_context(&handles.tracer, &parent_context(caller));
    // Fail-open is data, not an error: the evaluation completed.
    span.set_status(Status::Ok);
    span.end_with_timestamp(end);

    let outcome = if record.fail_open {
        "fail_open"
    } else if surfaced_count > 0 {
        "surfaced"
    } else {
        "silent"
    };
    handles
        .push_evaluations
        .add(1, &[KeyValue::new("parallax.push.outcome", outcome)]);
}

/// One shared global init for the library's test binary (`OnceLock`
/// semantics); tests find their own spans by a unique name or trace id.
/// Crate-visible so `server`'s tests can read spans too (058 review R4).
#[cfg(test)]
pub(crate) fn test_exporters() -> (
    &'static opentelemetry_sdk::trace::InMemorySpanExporter,
    &'static opentelemetry_sdk::metrics::in_memory_exporter::InMemoryMetricExporter,
    &'static Guard,
) {
    use opentelemetry_sdk::metrics::in_memory_exporter::InMemoryMetricExporter;
    use opentelemetry_sdk::trace::InMemorySpanExporter;
    static EXPORTERS: OnceLock<(InMemorySpanExporter, InMemoryMetricExporter, Guard)> =
        OnceLock::new();
    let (spans, metrics, guard) = EXPORTERS.get_or_init(|| {
        let spans = InMemorySpanExporter::default();
        let metrics = InMemoryMetricExporter::default();
        let guard = init_with_exporters(spans.clone(), metrics.clone(), "test-instance");
        (spans, metrics, guard)
    });
    (spans, metrics, guard)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::checkpoint::{Boundary, Signal, SignalKind, Verdict};
    use chrono::{DateTime, Utc};

    fn lookup<'a>(map: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            map.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    // D2 truth table over injected lookups — no process-env mutation (U1).
    #[test]
    fn gate_truth_table() {
        // No env -> disabled.
        assert!(!gate(&lookup(&[])).unwrap());
        // Any endpoint -> enabled.
        assert!(gate(&lookup(&[(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "http://localhost:4318"
        )]))
        .unwrap());
        assert!(gate(&lookup(&[(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "https://collector.example:4318"
        )]))
        .unwrap());
        // Schemeless parses with the assumed https scheme.
        assert!(gate(&lookup(&[(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "collector.example:4318"
        )]))
        .unwrap());
        // Empty value = absent.
        assert!(!gate(&lookup(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "  ")])).unwrap());
        // OTEL_SDK_DISABLED: OTel-spec semantics (case-insensitive true; garbage = not disabled).
        for disabled in ["true", "TRUE", "True"] {
            assert!(!gate(&lookup(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4318"),
                ("OTEL_SDK_DISABLED", disabled),
            ]))
            .unwrap());
        }
        for not_disabled in ["false", "banana", "1"] {
            assert!(gate(&lookup(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4318"),
                ("OTEL_SDK_DISABLED", not_disabled),
            ]))
            .unwrap());
        }
        // Malformed endpoint = loud ConfigError naming the variable.
        let err = gate(&lookup(&[(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "http://exa mple:bad port",
        )]))
        .unwrap_err();
        assert!(err.to_string().contains("OTEL_EXPORTER_OTLP_ENDPOINT"));
    }

    fn sample_invocation(outcome: Outcome) -> InvocationRecord {
        InvocationRecord {
            id: "i1".into(),
            session_id: "s1".into(),
            tool: "verify".into(),
            model: "claude-opus-4-8".into(),
            input_tokens: 300,
            output_tokens: 30,
            cost_usd: 0.00225,
            // 018: single-model, so the new fields carry exactly what the
            // pre-018 columns already said. Every existing expectation below
            // is unchanged (SC-004).
            models: vec!["claude-opus-4-8".into()],
            usage_by_model: crate::telemetry::ModelUsage::single("claude-opus-4-8", 300, 30),
            cost_estimated: false,
            depth: None,
            effort: None,
            passes: None,
            search_cost_usd: None,
            jev_cost_usd: None,
            label_input_tokens: None,
            label_output_tokens: None,
            label_cost_usd: None,
            cost_basis: Some(crate::telemetry::CostBasis::PriceTable),
            pages_fetched: None,
            pages_kept: None,
            outside_text_calls: None,
            outside_text_chars: None,
            latency_ms: 1200,
            outcome,
            created_at: DateTime::parse_from_rfc3339("2026-06-12T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    fn sample_checkpoint() -> CheckpointRecord {
        CheckpointRecord {
            id: "c1".into(),
            session_id: "s1".into(),
            boundary: Boundary::Batch,
            signals_evaluated: vec![SignalKind::Repetition, SignalKind::RepeatedFailure],
            signals_fired: vec![Signal::new(
                SignalKind::Repetition,
                "the action `bash cargo test` was invoked 4 times".into(),
                "bash cargo test",
            )],
            delivered_keys: vec!["repetition:abc".into()],
            review_ran: false,
            verdict: Verdict::Flag,
            suppressed: false,
            fail_open: false,
            latency_ms: 12,
            cost_usd: 0.0,
            jev_cost_usd: None,
            review_skipped_by: None,
            created_at: DateTime::parse_from_rfc3339("2026-06-12T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    use super::test_exporters as test_handles;
    use super::trace_context::tests::{meta, text};

    fn attr<'a>(attrs: &'a [KeyValue], key: &str) -> Option<&'a opentelemetry::Value> {
        attrs
            .iter()
            .find(|kv| kv.key.as_str() == key)
            .map(|kv| &kv.value)
    }

    // SC-001 unit slice: field-for-field span equality against the record.
    #[test]
    fn invocation_span_matches_the_record_field_for_field() {
        // No reset(): the exporter is process-global and shared across
        // parallel tests — a reset here races other tests' emit/read windows
        // (observed flake). Each test finds its span by a unique name.
        let (spans, _, guard) = test_handles();
        let record = sample_invocation(Outcome::Success);
        emit_invocation(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.name == "parallax.verify")
            .expect("invocation span exported");
        assert_eq!(span.span_kind, SpanKind::Client);
        assert_eq!(span.status, Status::Ok);
        // Timing derived from the record (retroactive).
        let end: SystemTime = record.created_at.into();
        assert_eq!(span.end_time, end);
        assert_eq!(span.start_time, end - Duration::from_millis(1200));
        // Attribute equality with the record's values.
        let attrs = &span.attributes;
        assert_eq!(
            attr(attrs, "gen_ai.request.model").unwrap().as_str(),
            "claude-opus-4-8"
        );
        assert_eq!(
            attr(attrs, "gen_ai.usage.input_tokens")
                .unwrap()
                .to_string(),
            "300"
        );
        assert_eq!(
            attr(attrs, "gen_ai.usage.output_tokens")
                .unwrap()
                .to_string(),
            "30"
        );
        assert_eq!(
            attr(attrs, "gen_ai.provider.name").unwrap().as_str(),
            "anthropic"
        );
        assert_eq!(attr(attrs, "parallax.tool").unwrap().as_str(), "verify");
        assert_eq!(attr(attrs, "parallax.outcome").unwrap().as_str(), "success");
        assert_eq!(attr(attrs, "parallax.session_id").unwrap().as_str(), "s1");
        assert!(
            attr(attrs, "error.type").is_none(),
            "no error.type on success"
        );
        // FR-008: nothing beyond record fields.
        for kv in attrs {
            assert!(
                kv.key.as_str().starts_with("gen_ai.")
                    || kv.key.as_str().starts_with("parallax.")
                    || kv.key.as_str() == "error.type",
                "unexpected attribute {}",
                kv.key
            );
        }
    }

    /// 059 T017 (FR-010, SC-003): the research span carries the record's Exa
    /// cost; a record without one carries no attribute.
    #[test]
    fn the_search_cost_is_on_the_span_only_when_the_record_has_it() {
        let (spans, _, guard) = test_handles();
        let mut with_cost = sample_invocation(Outcome::Success);
        with_cost.tool = "search_cost_probe".into();
        with_cost.search_cost_usd = Some(0.019);
        emit_invocation(&with_cost, None, None);
        let mut without = sample_invocation(Outcome::Success);
        without.tool = "no_search_cost_probe".into();
        emit_invocation(&without, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = |name: &str| exported.iter().find(|s| s.name == name).unwrap();
        let cost = attr(
            &span("parallax.search_cost_probe").attributes,
            "parallax.search.cost_usd",
        );
        assert_eq!(
            cost.map(opentelemetry::Value::as_str).as_deref(),
            Some("0.019")
        );
        assert!(attr(
            &span("parallax.no_search_cost_probe").attributes,
            "parallax.search.cost_usd"
        )
        .is_none());
    }

    // T024 / 018 D6: a multi-model invocation still emits ONE span, carrying
    // the full participant set alongside the attributed model.
    #[test]
    fn multi_model_span_names_every_participant() {
        let (spans, _, guard) = test_handles();
        let mut usage = crate::telemetry::ModelUsage::default();
        usage.add("claude-opus-5", 100, 20);
        usage.add("claude-haiku-4-5", 900, 80);

        let mut record = sample_invocation(Outcome::Success);
        record.tool = "multi_model_probe".into();
        record.models = usage.models();
        record.cost_usd = usage.cost_usd();
        record.cost_estimated = usage.cost_estimated();
        // Dominance is by measured tokens: Haiku moved 980 vs Opus's 120.
        record.model = "claude-haiku-4-5".into();
        record.usage_by_model = usage;

        emit_invocation(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let matching: Vec<_> = exported
            .iter()
            .filter(|s| s.name == "parallax.multi_model_probe")
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "one span per invocation, not one per model"
        );
        let attrs = &matching[0].attributes;
        assert_eq!(
            attr(attrs, "gen_ai.request.model").unwrap().as_str(),
            "claude-haiku-4-5"
        );
        let models = format!("{:?}", attr(attrs, "parallax.models").unwrap());
        assert!(models.contains("claude-haiku-4-5"), "{models}");
        assert!(models.contains("claude-opus-5"), "{models}");
        assert_eq!(
            attr(attrs, "parallax.cost_estimated").unwrap().to_string(),
            "false"
        );
    }

    // FR-012 reaching an operator who reads telemetry rather than the DB.
    #[test]
    fn an_unpriced_model_marks_the_span_estimated() {
        let (spans, _, guard) = test_handles();
        let usage = crate::telemetry::ModelUsage::single("some-future-model", 10, 10);
        let mut record = sample_invocation(Outcome::Success);
        record.tool = "unpriced_probe".into();
        record.model = "some-future-model".into();
        record.models = usage.models();
        record.cost_estimated = usage.cost_estimated();
        record.usage_by_model = usage;

        emit_invocation(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.name == "parallax.unpriced_probe")
            .expect("span exported");
        assert_eq!(
            attr(&span.attributes, "parallax.cost_estimated")
                .unwrap()
                .to_string(),
            "true"
        );
    }

    #[test]
    fn error_outcomes_carry_error_status_and_type() {
        // No reset(): the exporter is process-global and shared across
        // parallel tests — a reset here races other tests' emit/read windows
        // (observed flake). Each test finds its span by a unique name.
        let (spans, _, guard) = test_handles();
        let mut record = sample_invocation(Outcome::Timeout);
        record.tool = "research".into();
        emit_invocation(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.name == "parallax.research")
            .expect("span exported");
        assert!(matches!(&span.status, Status::Error { description } if description == "timeout"));
        assert_eq!(
            attr(&span.attributes, "error.type").unwrap().as_str(),
            "timeout"
        );
    }

    /// 057 FR-007: a provider rejection is exported under its own outcome.
    #[test]
    fn a_provider_rejection_exports_its_own_outcome() {
        let (spans, _, guard) = test_handles();
        let mut record = sample_invocation(Outcome::ProviderRejected);
        record.tool = "provider_rejected_probe".into();
        emit_invocation(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.name == "parallax.provider_rejected_probe")
            .expect("span exported");
        assert_eq!(
            attr(&span.attributes, "parallax.outcome").unwrap().as_str(),
            "provider_rejected"
        );
        assert_eq!(
            attr(&span.attributes, "error.type").unwrap().as_str(),
            "provider_rejected"
        );
    }

    #[test]
    fn voyage_models_attribute_the_voyage_provider() {
        // No reset(): the exporter is process-global and shared across
        // parallel tests — a reset here races other tests' emit/read windows
        // (observed flake). Each test finds its span by a unique name.
        let (spans, _, guard) = test_handles();
        let mut record = sample_invocation(Outcome::Success);
        record.tool = "recall".into();
        record.model = "voyage-4".into();
        emit_invocation(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.name == "parallax.recall")
            .expect("span exported");
        assert_eq!(
            attr(&span.attributes, "gen_ai.provider.name")
                .unwrap()
                .as_str(),
            "voyageai"
        );
    }

    // FR-008: checkpoint spans carry signal KINDS, never evidence strings.
    #[test]
    fn checkpoint_span_matches_the_record_and_omits_evidence() {
        // No reset(): the exporter is process-global and shared across
        // parallel tests — a reset here races other tests' emit/read windows
        // (observed flake). Each test finds its span by a unique name.
        let (spans, _, guard) = test_handles();
        let record = sample_checkpoint();
        emit_checkpoint(&record, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.name == "parallax.checkpoint.batch")
            .expect("checkpoint span exported");
        assert_eq!(span.span_kind, SpanKind::Internal);
        assert_eq!(span.status, Status::Ok);
        let attrs = &span.attributes;
        assert_eq!(
            attr(attrs, "parallax.checkpoint.verdict").unwrap().as_str(),
            "flag"
        );
        assert_eq!(
            attr(attrs, "parallax.checkpoint.signals")
                .unwrap()
                .to_string(),
            "[\"repetition\"]"
        );
        // The evidence string must not appear anywhere in the attributes.
        for kv in attrs {
            assert!(
                !kv.value.to_string().contains("cargo test"),
                "evidence leaked into {}",
                kv.key
            );
        }
    }

    #[test]
    fn push_span_carries_counts_and_never_memory_content() {
        let (spans, _, guard) = test_handles();
        let record = crate::memory::push::PushRecord {
            id: "p-otel-1".into(),
            session_id: "otel-push-session".into(),
            surfaced_ids: vec!["mem-secret-content-id".into(), "mem-2".into()],
            latency_ms: 33,
            fail_open: false,
            input_tokens: 9,
            created_at: DateTime::parse_from_rfc3339("2026-07-23T12:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
        };
        emit_push(&record, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.push"
                    && attr(&s.attributes, "parallax.session_id")
                        .is_some_and(|v| v.as_str() == "otel-push-session")
            })
            .expect("push span exported");
        assert_eq!(span.span_kind, SpanKind::Internal);
        assert_eq!(span.status, Status::Ok);
        let attrs = &span.attributes;
        assert_eq!(
            attr(attrs, "parallax.push.surfaced_count")
                .unwrap()
                .to_string(),
            "2"
        );
        assert_eq!(
            attr(attrs, "parallax.push.fail_open").unwrap().to_string(),
            "false"
        );
        assert_eq!(
            attr(attrs, "gen_ai.usage.input_tokens")
                .unwrap()
                .to_string(),
            "9"
        );
        // Counts and outcomes only — never memory ids or content (the
        // checkpoint no-evidence rule applied to push).
        for kv in attrs {
            assert!(
                !kv.value.to_string().contains("mem-secret-content-id"),
                "memory id leaked into {}",
                kv.key
            );
        }
    }

    /// 060 review finding 4: the cost metric adds what the record states, so
    /// the metric, the span and the stored row cannot disagree.
    #[test]
    fn the_cost_metric_adds_what_the_record_states() {
        let mut record = sample_invocation(Outcome::Success);
        let sum = |r: &InvocationRecord| cost_emissions(r).iter().map(|(_, c)| c).sum::<f64>();
        assert!(
            (sum(&record) - record.cost_usd).abs() < 1e-12,
            "price table"
        );
        record.cost_usd = 0.0123;
        record.cost_basis = Some(crate::telemetry::CostBasis::CliEstimate);
        assert!((sum(&record) - 0.0123).abs() < 1e-12, "cli estimate");
    }

    /// 061 T013: a research record's page counts are span attributes; a
    /// record without them exports none.
    #[test]
    fn page_counts_are_span_attributes() {
        let (spans, _, guard) = test_handles();
        let mut counted = sample_invocation(Outcome::Success);
        counted.tool = "page_counts_probe".into();
        counted.pages_fetched = Some(25);
        counted.pages_kept = Some(15);
        emit_invocation(&counted, None, None);
        let mut without = sample_invocation(Outcome::Success);
        without.tool = "no_page_counts_probe".into();
        emit_invocation(&without, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = |name: &str| exported.iter().find(|s| s.name == name).unwrap();
        let counted = &span("parallax.page_counts_probe").attributes;
        assert_eq!(
            attr(counted, "parallax.research.pages_fetched")
                .unwrap()
                .to_string(),
            "25"
        );
        assert_eq!(
            attr(counted, "parallax.research.pages_kept")
                .unwrap()
                .to_string(),
            "15"
        );
        let without = &span("parallax.no_page_counts_probe").attributes;
        assert!(attr(without, "parallax.research.pages_fetched").is_none());
    }

    #[test]
    fn metrics_reflect_emissions() {
        let (_, metrics, guard) = test_handles();
        emit_invocation(&sample_invocation(Outcome::Success), None, None);
        emit_checkpoint(&sample_checkpoint(), None, None);
        guard.meter_provider.force_flush().unwrap();

        let exported = metrics.get_finished_metrics().unwrap();
        let names: Vec<String> = exported
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .map(|m| m.name().to_string())
            .collect();
        for expected in [
            "parallax.invocations",
            "parallax.invocation.duration",
            "parallax.cost",
            "gen_ai.client.token.usage",
            "parallax.checkpoint.evaluations",
            "parallax.checkpoint.duration",
        ] {
            assert!(
                names.contains(&expected.to_string()),
                "missing {expected}: {names:?}"
            );
        }
    }

    fn probe(tool: &str) -> InvocationRecord {
        let mut record = sample_invocation(Outcome::Success);
        record.tool = tool.into();
        record
    }

    fn caller(trace_id: &str) -> CallerTrace {
        let traceparent = format!("00-{trace_id}-00f067aa0ba902b7-01");
        CallerTrace::from_meta(&meta(&[("traceparent", text(&traceparent))])).unwrap()
    }

    // The exporter is process-global and shared by parallel tests, so each of
    // these finds its spans by a trace id or tool name no other test uses.

    /// T003: an invocation span starts under the caller's trace.
    #[test]
    fn an_invocation_span_starts_under_the_caller_trace() {
        let (spans, _, guard) = test_handles();
        let trace_id = "11111111111111111111111111111111";
        emit_invocation(&probe("trace_parent_probe"), Some(&caller(trace_id)), None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.span_context.trace_id().to_string() == trace_id)
            .expect("parented invocation span exported");
        assert_eq!(span.name, "parallax.trace_parent_probe");
        assert_eq!(span.parent_span_id.to_string(), "00f067aa0ba902b7");
    }

    /// T003: a checkpoint span starts under the caller's trace.
    #[test]
    fn a_checkpoint_span_starts_under_the_caller_trace() {
        let (spans, _, guard) = test_handles();
        let trace_id = "22222222222222222222222222222222";
        emit_checkpoint(&sample_checkpoint(), Some(&caller(trace_id)), None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| s.span_context.trace_id().to_string() == trace_id)
            .expect("parented checkpoint span exported");
        assert_eq!(span.parent_span_id.to_string(), "00f067aa0ba902b7");
    }

    /// T003: without a caller trace the span is a root, otherwise identical to
    /// the parented one: same name, kind, status and attributes.
    #[test]
    fn without_a_caller_trace_the_span_is_an_unchanged_root() {
        let (spans, _, guard) = test_handles();
        let trace_id = "33333333333333333333333333333333";
        emit_invocation(&probe("trace_parity_probe"), Some(&caller(trace_id)), None);
        emit_invocation(&probe("trace_parity_probe"), None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let parented = exported
            .iter()
            .find(|s| s.span_context.trace_id().to_string() == trace_id)
            .expect("parented span exported");
        let root = exported
            .iter()
            .find(|s| {
                s.name == "parallax.trace_parity_probe"
                    && s.span_context.trace_id().to_string() != trace_id
            })
            .expect("root span exported");
        assert_eq!(root.parent_span_id, opentelemetry::trace::SpanId::INVALID);
        assert_eq!(root.span_kind, parented.span_kind);
        assert_eq!(root.status, parented.status);
        assert_eq!(root.attributes, parented.attributes);
    }

    /// T011 (FR-009): a caller that sampled its trace off gets no span from
    /// the parent-based sampler, but the call is still counted. A tool name no
    /// other test uses keeps the count free of parallel emissions.
    #[test]
    fn a_sampled_off_caller_gets_no_span_but_the_call_is_counted() {
        use opentelemetry_sdk::metrics::data::{AggregatedMetrics, MetricData};

        let (spans, metrics, guard) = test_handles();
        let trace_id = "44444444444444444444444444444444";
        let off = CallerTrace::from_meta(&meta(&[(
            "traceparent",
            text(&format!("00-{trace_id}-00f067aa0ba902b7-00")),
        )]))
        .unwrap();
        emit_invocation(&probe("sampled_off_probe"), Some(&off), None);
        guard.tracer_provider.force_flush().unwrap();
        guard.meter_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        assert!(
            !exported
                .iter()
                .any(|s| s.span_context.trace_id().to_string() == trace_id),
            "a sampled-off caller's trace must get no span"
        );
        // Review R6: a span that lost its parent would be a root in a fresh
        // trace and slip past the check above; no probe span may exist at all.
        assert!(
            !exported
                .iter()
                .any(|s| s.name == "parallax.sampled_off_probe"),
            "a sampled-off call must not be exported as a root either"
        );

        let counted: u64 = metrics
            .get_finished_metrics()
            .unwrap()
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .filter(|m| m.name() == "parallax.invocations")
            .filter_map(|m| match m.data() {
                AggregatedMetrics::U64(MetricData::Sum(sum)) => Some(
                    sum.data_points()
                        .filter(|p| {
                            p.attributes().any(|kv| {
                                kv.key.as_str() == "parallax.tool"
                                    && kv.value.as_str() == "sampled_off_probe"
                            })
                        })
                        .map(opentelemetry_sdk::metrics::data::SumDataPoint::value)
                        .sum::<u64>(),
                ),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        assert!(counted >= 1, "the call must still be counted");
    }

    /// T012b, flipped by review R1: push and consolidation spans are emitted
    /// inside tool calls (`surface`, `save`, `checkpoint_turn`), so given the
    /// call's caller trace they start under it, like the invocation span.
    #[test]
    fn consolidation_and_push_spans_start_under_the_caller_trace() {
        let (spans, _, guard) = test_handles();
        let at = DateTime::parse_from_rfc3339("2026-11-21T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let push_trace = "55555555555555555555555555555555";
        let consolidation_trace = "66666666666666666666666666666666";
        emit_push(
            &crate::memory::push::PushRecord {
                id: "p-058".into(),
                session_id: "058-push".into(),
                surfaced_ids: vec![],
                latency_ms: 5,
                fail_open: false,
                input_tokens: 1,
                created_at: at,
            },
            Some(&caller(push_trace)),
        );
        emit_consolidation(
            &crate::memory::consolidate::ConsolidationRecord {
                id: "c-058".into(),
                session_id: Some("058-consolidation".into()),
                action: crate::memory::consolidate::ConsolidationAction::Supersede,
                source_id: "m-old".into(),
                target_id: Some("m-new".into()),
                basis: "newer".into(),
                created_at: at,
            },
            Some(&caller(consolidation_trace)),
        );
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        for (name, trace_id) in [
            ("parallax.push", push_trace),
            ("parallax.consolidation", consolidation_trace),
        ] {
            let found = exported
                .iter()
                .find(|s| s.name == name && s.span_context.trace_id().to_string() == trace_id);
            assert!(found.is_some(), "{name} span in the caller's trace");
            assert_eq!(
                found.unwrap().parent_span_id.to_string(),
                "00f067aa0ba902b7",
                "{name}"
            );
        }
    }

    // ---- 064 T027: Jev attributes -------------------------------------------

    fn jev_row(
        outcome: crate::storage::jev::JevOutcome,
        error_class: Option<&str>,
        cost: Option<f64>,
        latency: Option<u64>,
    ) -> crate::storage::jev::JevRecord {
        crate::storage::jev::JevRecord {
            id: uuid::Uuid::new_v4().to_string(),
            created_at: Utc::now(),
            server_session_id: "s".into(),
            harness_session_id: None,
            site: crate::traits::classifier::JevSite::ResearchClaims,
            mode: crate::traits::classifier::JevMode::Shadow,
            questions_json: serde_json::json!([]),
            model_requested: "jev-1.14.0".into(),
            model_answered: None,
            outcome,
            error_class: error_class.map(String::from),
            request_id: None,
            latency_ms: latency,
            input_tokens: None,
            cost_usd: cost,
            eval_id: None,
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
            transcript_ref: None,
            redaction_count: 0,
            truncated: false,
            applied: false,
        }
    }

    /// 064 review K: calls that sent nothing are not requests.
    #[test]
    fn the_jev_summary_leaves_unsent_calls_out() {
        use crate::storage::jev::JevOutcome::Call;
        let rows = [
            jev_row(
                Call(Outcome::ProviderRejected),
                Some("disabled_after_401"),
                None,
                None,
            ),
            jev_row(Call(Outcome::Timeout), Some("no_slot"), None, None),
            jev_row(Call(Outcome::Success), None, Some(0.001), Some(90)),
        ];
        let summary =
            JevSpanSummary::from_rows(&rows, 0, crate::traits::classifier::JevMode::Shadow);
        assert_eq!(summary.requests, 1);
        assert_eq!(summary.failures, 0);
    }

    // 073 T027 (telemetry contract): a research run's span counts the claims
    // Jev settled, audited and blocked under `on`, equal to its rows; a run
    // with no on-mode claim rows carries none of the three.
    #[test]
    fn the_research_span_counts_settled_audited_and_blocked_claims() {
        use crate::storage::jev::{JevOutcome::Call, StoredSkipDecision};
        use crate::traits::classifier::JevMode;
        let claim = |decision: StoredSkipDecision| {
            let mut row = jev_row(Call(Outcome::Success), None, None, Some(90));
            row.mode = JevMode::On;
            row.skip_decision = Some(decision);
            row
        };
        let rows = vec![
            claim(StoredSkipDecision::Skip),
            claim(StoredSkipDecision::Skip),
            claim(StoredSkipDecision::Audit),
            claim(StoredSkipDecision::Blocked),
            claim(StoredSkipDecision::Blocked),
            claim(StoredSkipDecision::Blocked),
            claim(StoredSkipDecision::Answers),
            jev_row(Call(Outcome::Success), None, None, Some(90)),
        ];
        let summary = JevSpanSummary::from_rows(&rows, 0, JevMode::On);
        assert_eq!(
            (
                summary.claims_settled,
                summary.claims_audited,
                summary.claims_blocked
            ),
            (Some(2), Some(1), Some(3))
        );
        let attrs = summary.attributes(false);
        assert_eq!(
            int(&attrs, "parallax.jev.claims_settled").as_deref(),
            Some("2")
        );
        assert_eq!(
            int(&attrs, "parallax.jev.claims_audited").as_deref(),
            Some("1")
        );
        assert_eq!(
            int(&attrs, "parallax.jev.claims_blocked").as_deref(),
            Some("3")
        );
        let shadow = JevSpanSummary::from_rows(
            &[jev_row(Call(Outcome::Success), None, None, Some(90))],
            0,
            JevMode::Shadow,
        );
        assert_eq!(shadow.claims_settled, None);
        assert!(shadow
            .attributes(false)
            .iter()
            .all(|kv| !kv.key.as_str().starts_with("parallax.jev.claims_")));
    }

    #[test]
    fn the_jev_summary_counts_requests_exclusions_and_failures() {
        use crate::storage::jev::JevOutcome::{Call, Excluded};
        let rows = [
            jev_row(Call(Outcome::Success), None, Some(0.001), Some(90)),
            jev_row(Call(Outcome::Timeout), Some("verify_finished"), None, None),
            jev_row(Call(Outcome::Timeout), Some("no_time_left"), None, None),
            jev_row(Excluded, Some("number"), None, None),
            jev_row(
                Call(Outcome::ClassifierProvider),
                Some("classifier_provider"),
                None,
                Some(5),
            ),
        ];
        let summary =
            JevSpanSummary::from_rows(&rows, 7, crate::traits::classifier::JevMode::Shadow);
        assert_eq!(summary.mode, crate::traits::classifier::JevMode::Shadow);
        assert_eq!(summary.excluded, 1);
        // no_time_left sent nothing, so it is not a request.
        assert_eq!(summary.requests, 3);
        assert_eq!(summary.failures, 2);
        assert_eq!(summary.cost_usd, Some(0.001));
        assert_eq!(summary.critical_path_ms, 7);
        assert_eq!(
            JevSpanSummary::from_rows(&[], 0, crate::traits::classifier::JevMode::Shadow).cost_usd,
            None
        );
    }

    fn summary() -> JevSpanSummary {
        JevSpanSummary {
            mode: crate::traits::classifier::JevMode::Shadow,
            requests: 2,
            excluded: 1,
            failures: 1,
            cost_usd: Some(0.000_04),
            latency_ms: Some(95),
            critical_path_ms: 3,
            injection_warned: None,
            injection_unscreened: None,
            turn_applied: None,
            skip_decision: None,
            claims_settled: None,
            claims_audited: None,
            claims_blocked: None,
        }
    }

    fn int(attrs: &[KeyValue], key: &str) -> Option<String> {
        attr(attrs, key).map(opentelemetry::Value::to_string)
    }

    #[test]
    fn the_mode_comes_from_configuration_not_the_rows() {
        use crate::traits::classifier::JevMode;
        let none = JevSpanSummary::from_rows(&[], 0, JevMode::On);
        assert_eq!(none.mode, JevMode::On);
        assert_eq!(
            int(&none.attributes(false), "parallax.jev.mode").as_deref(),
            Some("on")
        );
        let claim = crate::jev::shadow::tests_support::claim_row();
        assert_eq!(
            JevSpanSummary::from_rows(&[claim], 0, JevMode::On).mode,
            JevMode::On
        );
    }

    #[test]
    fn a_successful_injection_answer_without_a_band_counts_as_screened() {
        use crate::storage::jev::JevOutcome;
        use crate::traits::classifier::JevSite;
        let mut r = crate::jev::shadow::tests_support::claim_row();
        r.site = JevSite::ResearchInjection;
        r.questions_json = serde_json::json!([{ "id": "directs_ai", "answer": 0.2, "band": null }]);
        r.outcome = JevOutcome::Call(Outcome::Success);
        let s = JevSpanSummary::from_rows(&[r], 0, crate::traits::classifier::JevMode::Shadow);
        assert_eq!(s.injection_unscreened, Some(0));
        assert_eq!(s.injection_warned, Some(0));
    }

    #[test]
    fn injection_rows_add_warned_and_unscreened_counts_and_set_the_mode() {
        use crate::storage::jev::JevOutcome;
        use crate::traits::classifier::{JevMode, JevSite};
        let row = |mode: JevMode, band: serde_json::Value, outcome: Outcome| {
            let mut r = crate::jev::shadow::tests_support::claim_row();
            r.site = JevSite::ResearchInjection;
            r.mode = mode;
            let answer = match band.as_str() {
                Some("warned") => serde_json::json!(0.9),
                Some("clear") => serde_json::json!(0.1),
                _ => serde_json::Value::Null,
            };
            r.questions_json =
                serde_json::json!([{ "id": "directs_ai", "answer": answer, "band": band }]);
            r.outcome = JevOutcome::Call(outcome);
            r
        };
        let rows = vec![
            row(JevMode::On, "warned".into(), Outcome::Success),
            row(JevMode::On, "clear".into(), Outcome::Success),
            row(
                JevMode::On,
                serde_json::Value::Null,
                Outcome::ClassifierProvider,
            ),
        ];
        let s = JevSpanSummary::from_rows(&rows, 0, JevMode::On);
        assert_eq!(s.mode, JevMode::On);
        assert_eq!(s.injection_warned, Some(1));
        assert_eq!(s.injection_unscreened, Some(1));
        let attrs = s.attributes(false);
        assert_eq!(int(&attrs, "parallax.jev.mode").as_deref(), Some("on"));
        assert_eq!(
            int(&attrs, "parallax.jev.injection.warned").as_deref(),
            Some("1")
        );
        assert_eq!(
            int(&attrs, "parallax.jev.injection.unscreened").as_deref(),
            Some("1")
        );

        let claims = JevSpanSummary::from_rows(
            &[crate::jev::shadow::tests_support::claim_row()],
            0,
            JevMode::Shadow,
        );
        assert_eq!(claims.injection_warned, None);
        assert!(claims
            .attributes(false)
            .iter()
            .all(|kv| !kv.key.as_str().starts_with("parallax.jev.injection.")));
    }

    // 067 review finding 6: a tool-risk row is exported when it is written,
    // off the gate's response path, as its own span.
    #[test]
    fn a_tool_risk_row_is_exported_as_its_own_span() {
        let (spans, _, guard) = test_handles();
        let mut row = crate::jev::shadow::tests_support::claim_row();
        row.site = crate::traits::classifier::JevSite::ToolRisk;
        row.harness_session_id = Some("tool-risk-span-probe".into());
        emit_tool_risk(&row, 0);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.jev.tool_risk"
                    && int(&s.attributes, "parallax.session_id").as_deref()
                        == Some("tool-risk-span-probe")
            })
            .expect("tool-risk span exported");
        assert_eq!(span.span_kind, SpanKind::Internal);
        let attrs = &span.attributes;
        assert_eq!(int(attrs, "parallax.jev.mode").as_deref(), Some("shadow"));
        assert_eq!(int(attrs, "parallax.jev.requests").as_deref(), Some("1"));
        assert_eq!(
            int(attrs, "parallax.jev.critical_path_ms").as_deref(),
            Some("0")
        );
        assert_eq!(int(attrs, "parallax.jev.applied").as_deref(), Some("false"));
    }

    // 070 T008 (FR-013): an on row reports its mode, the gate's wait and
    // whether the note was sent.
    #[test]
    fn an_on_tool_risk_row_reports_its_mode_wait_and_applied() {
        let (spans, _, guard) = test_handles();
        let mut row = crate::jev::shadow::tests_support::claim_row();
        row.site = crate::traits::classifier::JevSite::ToolRisk;
        row.mode = crate::traits::classifier::JevMode::On;
        row.applied = true;
        row.harness_session_id = Some("tool-risk-on-probe".into());
        emit_tool_risk(&row, 120);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.jev.tool_risk"
                    && int(&s.attributes, "parallax.session_id").as_deref()
                        == Some("tool-risk-on-probe")
            })
            .expect("tool-risk span exported");
        let attrs = &span.attributes;
        assert_eq!(int(attrs, "parallax.jev.mode").as_deref(), Some("on"));
        assert_eq!(
            int(attrs, "parallax.jev.critical_path_ms").as_deref(),
            Some("120")
        );
        assert_eq!(int(attrs, "parallax.jev.applied").as_deref(), Some("true"));
    }

    // 071 T009 (contract delta): an `on` turn-review row reports its mode,
    // whether the review was skipped, and its skip decision.
    #[test]
    fn a_turn_review_on_row_reports_mode_applied_and_skip_decision() {
        let mut row = crate::jev::shadow::tests_support::claim_row();
        row.site = crate::traits::classifier::JevSite::TurnReview;
        row.mode = crate::traits::classifier::JevMode::On;
        row.applied = true;
        row.skip_decision = Some(crate::storage::jev::StoredSkipDecision::Skip);
        let attrs =
            JevSpanSummary::from_rows(std::slice::from_ref(&row), 0, row.mode).attributes(true);
        assert_eq!(int(&attrs, "parallax.jev.mode").as_deref(), Some("on"));
        assert_eq!(int(&attrs, "parallax.jev.applied").as_deref(), Some("true"));
        assert_eq!(
            int(&attrs, "parallax.jev.skip_decision").as_deref(),
            Some("skip")
        );
    }

    // 071 T009: a shadow turn-review row reports applied false and no skip
    // decision.
    #[test]
    fn a_shadow_turn_row_has_applied_false_and_no_skip_decision() {
        let mut row = crate::jev::shadow::tests_support::claim_row();
        row.site = crate::traits::classifier::JevSite::TurnReview;
        row.mode = crate::traits::classifier::JevMode::Shadow;
        let attrs =
            JevSpanSummary::from_rows(std::slice::from_ref(&row), 0, row.mode).attributes(true);
        assert_eq!(int(&attrs, "parallax.jev.mode").as_deref(), Some("shadow"));
        assert_eq!(
            int(&attrs, "parallax.jev.applied").as_deref(),
            Some("false")
        );
        assert_eq!(int(&attrs, "parallax.jev.skip_decision"), None);
    }

    // 073 T026 (FR-014, telemetry contract): a stored research-claims revert
    // is exported as its own span.
    #[test]
    fn a_research_claims_revert_is_exported_as_its_own_span() {
        use crate::storage::jev_claim_revert::{ClaimRevert, ClaimRevertKey};
        let (spans, _, guard) = test_handles();
        let revert = ClaimRevert {
            id: "claims-revert-probe".into(),
            created_at: Utc::now(),
            key: ClaimRevertKey {
                jev_model: "jev-1.14.0".into(),
                big_model: "claims-revert-probe-model".into(),
                question_version: 1,
                verify_prompt_version: 1,
            },
            caught: 59,
            audited_misses: 1,
            estimate: 59.0 / 69.0,
            bound: 0.772,
            target: 0.95,
        };
        emit_research_claims_revert(&revert);
        guard.tracer_provider.force_flush().unwrap();
        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.jev.research_claims_revert"
                    && int(&s.attributes, "parallax.jev.drift.review_model").as_deref()
                        == Some("claims-revert-probe-model")
            })
            .expect("claims revert span exported");
        let attrs = &span.attributes;
        assert_eq!(
            int(attrs, "parallax.jev.site").as_deref(),
            Some("research_claims")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.jev_model").as_deref(),
            Some("jev-1.14.0")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.question_version").as_deref(),
            Some("1")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.caught").as_deref(),
            Some("59")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.audited_misses").as_deref(),
            Some("1")
        );
        assert!(int(attrs, "parallax.jev.drift.bound").is_some());
        assert!(int(attrs, "parallax.jev.drift.target").is_some());
    }

    // 071 T009 (owner decision: a separate span): a stored drift revert is
    // exported as its own span.
    #[test]
    fn a_turn_review_revert_is_exported_as_its_own_span() {
        use crate::storage::jev_revert::{JevKey, JevRevert};
        let (spans, _, guard) = test_handles();
        let revert = JevRevert {
            id: "revert-span-probe".into(),
            created_at: Utc::now(),
            key: JevKey {
                site: crate::traits::classifier::JevSite::TurnReview,
                jev_model: "jev-1.14.0".into(),
                big_model: "revert-span-probe-model".into(),
                question_version: 2,
            },
            caught: 59,
            audited_misses: 1,
            estimate: 59.0 / 69.0,
            bound: 0.772,
            target: 0.9,
        };
        emit_turn_review_revert(&revert);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.jev.turn_review_revert"
                    && int(&s.attributes, "parallax.jev.drift.review_model").as_deref()
                        == Some("revert-span-probe-model")
            })
            .expect("revert span exported");
        let attrs = &span.attributes;
        assert_eq!(
            int(attrs, "parallax.jev.site").as_deref(),
            Some("turn_review")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.jev_model").as_deref(),
            Some("jev-1.14.0")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.question_version").as_deref(),
            Some("2")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.caught").as_deref(),
            Some("59")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.audited_misses").as_deref(),
            Some("1")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.bound").as_deref(),
            Some("0.772")
        );
        assert_eq!(
            int(attrs, "parallax.jev.drift.target").as_deref(),
            Some("0.9")
        );
    }

    // 068 T012 (plan D7a): a turn-signal row is exported when it is written,
    // off the Stop hook's response path, as its own span.
    #[test]
    fn a_turn_signal_row_is_exported_as_its_own_span() {
        let (spans, _, guard) = test_handles();
        let mut row = crate::jev::shadow::tests_support::claim_row();
        row.site = crate::traits::classifier::JevSite::TurnSignals;
        row.harness_session_id = Some("turn-signal-span-probe".into());
        emit_turn_signals(&row);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.jev.turn_signals"
                    && int(&s.attributes, "parallax.session_id").as_deref()
                        == Some("turn-signal-span-probe")
            })
            .expect("turn-signal span exported");
        assert_eq!(span.span_kind, SpanKind::Internal);
        let attrs = &span.attributes;
        assert_eq!(int(attrs, "parallax.jev.mode").as_deref(), Some("shadow"));
        assert_eq!(int(attrs, "parallax.jev.requests").as_deref(), Some("1"));
        assert_eq!(
            int(attrs, "parallax.jev.critical_path_ms").as_deref(),
            Some("0")
        );
    }

    // 072 T009 (owner answer: spans after delivery): an `on` turn-signal row's
    // span carries mode `on` and whether it was delivered; a shadow row's span
    // has no applied attribute, as 068.
    #[test]
    fn an_on_turn_signal_rows_span_carries_mode_on_and_applied() {
        let (spans, _, guard) = test_handles();
        let mut row = crate::jev::shadow::tests_support::claim_row();
        row.site = crate::traits::classifier::JevSite::TurnSignals;
        row.mode = crate::traits::classifier::JevMode::On;
        row.applied = true;
        row.harness_session_id = Some("turn-signal-on-span-probe".into());
        emit_turn_signals(&row);
        let mut shadow = crate::jev::shadow::tests_support::claim_row();
        shadow.site = crate::traits::classifier::JevSite::TurnSignals;
        shadow.harness_session_id = Some("turn-signal-shadow-span-probe".into());
        emit_turn_signals(&shadow);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let find = |session: &str| {
            exported
                .iter()
                .find(|s| {
                    s.name == "parallax.jev.turn_signals"
                        && int(&s.attributes, "parallax.session_id").as_deref() == Some(session)
                })
                .expect("turn-signal span exported")
        };
        let on = find("turn-signal-on-span-probe");
        assert_eq!(
            int(&on.attributes, "parallax.jev.mode").as_deref(),
            Some("on")
        );
        assert_eq!(
            int(&on.attributes, "parallax.jev.applied").as_deref(),
            Some("true")
        );
        let shadow = find("turn-signal-shadow-span-probe");
        assert_eq!(int(&shadow.attributes, "parallax.jev.applied"), None);
    }

    // 072 T009: a stored turn-signal drift revert is exported as its own span.
    #[test]
    fn a_turn_signal_revert_is_exported_as_its_own_span() {
        use crate::storage::jev_signal_revert::{SignalKey, SignalRevert};
        let (spans, _, guard) = test_handles();
        let revert = SignalRevert {
            id: "signal-revert-span-probe".into(),
            created_at: Utc::now(),
            key: SignalKey {
                jev_model: "signal-revert-span-probe-model".into(),
                question_id: "unverified_fact".into(),
                question_version: 1,
            },
            correct: 40,
            incorrect: 20,
            bound: 0.552,
            target: 0.8,
        };
        emit_signal_revert(&revert);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = exported
            .iter()
            .find(|s| {
                s.name == "parallax.jev.signal_revert"
                    && int(&s.attributes, "parallax.jev.drift.jev_model").as_deref()
                        == Some("signal-revert-span-probe-model")
            })
            .expect("signal revert span exported");
        let attrs = &span.attributes;
        for (key, value) in [
            ("parallax.jev.site", "turn_signals"),
            ("parallax.jev.drift.question_id", "unverified_fact"),
            ("parallax.jev.drift.question_version", "1"),
            ("parallax.jev.drift.correct", "40"),
            ("parallax.jev.drift.incorrect", "20"),
            ("parallax.jev.drift.bound", "0.552"),
            ("parallax.jev.drift.target", "0.8"),
        ] {
            assert_eq!(int(attrs, key).as_deref(), Some(value), "{key}");
        }
    }

    #[test]
    fn the_checkpoint_span_carries_jev_attributes_only_when_jev_ran() {
        let (spans, _, guard) = test_handles();
        let mut with = sample_checkpoint();
        with.session_id = "jev-checkpoint-probe".into();
        emit_checkpoint(&with, None, Some(&summary()));
        let mut without = sample_checkpoint();
        without.session_id = "no-jev-checkpoint-probe".into();
        emit_checkpoint(&without, None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let by_session = |sid: &str| {
            exported
                .iter()
                .find(|s| int(&s.attributes, "parallax.session_id").as_deref() == Some(sid))
                .unwrap()
                .attributes
                .clone()
        };
        let attrs = by_session("jev-checkpoint-probe");
        assert_eq!(int(&attrs, "parallax.jev.mode").as_deref(), Some("shadow"));
        assert_eq!(int(&attrs, "parallax.jev.requests").as_deref(), Some("2"));
        assert_eq!(int(&attrs, "parallax.jev.failures").as_deref(), Some("1"));
        assert_eq!(
            int(&attrs, "parallax.jev.cost_usd").as_deref(),
            Some("0.00004")
        );
        assert_eq!(
            int(&attrs, "parallax.jev.latency_ms").as_deref(),
            Some("95")
        );
        assert_eq!(
            int(&attrs, "parallax.jev.critical_path_ms").as_deref(),
            Some("3")
        );
        let plain = by_session("no-jev-checkpoint-probe");
        assert!(plain
            .iter()
            .all(|kv| !kv.key.as_str().starts_with("parallax.jev.")));
    }

    #[test]
    fn the_invocation_span_carries_jev_attributes_only_when_jev_ran() {
        let (spans, _, guard) = test_handles();
        emit_invocation(&probe("jev_invocation_probe"), None, Some(&summary()));
        emit_invocation(&probe("no_jev_invocation_probe"), None, None);
        guard.tracer_provider.force_flush().unwrap();

        let exported = spans.get_finished_spans().unwrap();
        let span = |name: &str| exported.iter().find(|s| s.name == name).unwrap();
        let attrs = &span("parallax.jev_invocation_probe").attributes;
        assert_eq!(int(attrs, "parallax.jev.mode").as_deref(), Some("shadow"));
        assert_eq!(int(attrs, "parallax.jev.requests").as_deref(), Some("2"));
        assert_eq!(int(attrs, "parallax.jev.excluded").as_deref(), Some("1"));
        assert_eq!(int(attrs, "parallax.jev.failures").as_deref(), Some("1"));
        assert_eq!(
            int(attrs, "parallax.jev.cost_usd").as_deref(),
            Some("0.00004")
        );
        assert_eq!(
            int(attrs, "parallax.jev.critical_path_ms").as_deref(),
            Some("3")
        );
        assert!(span("parallax.no_jev_invocation_probe")
            .attributes
            .iter()
            .all(|kv| !kv.key.as_str().starts_with("parallax.jev.")));
    }

    /// 074 T020: the research span carries the record's label-pass usage; a
    /// record without it carries no such attribute.
    #[test]
    fn the_label_usage_is_on_the_span_only_when_the_record_has_it() {
        let (spans, _, guard) = test_handles();
        let mut measured = sample_invocation(Outcome::Success);
        measured.tool = "label_usage_probe".into();
        measured.label_input_tokens = Some(60);
        measured.label_output_tokens = Some(30);
        measured.label_cost_usd = Some(0.002);
        emit_invocation(&measured, None, None);
        let mut plain = sample_invocation(Outcome::Success);
        plain.tool = "no_label_usage_probe".into();
        emit_invocation(&plain, None, None);
        guard.tracer_provider.force_flush().unwrap();
        let exported = spans.get_finished_spans().unwrap();
        let span = |name: &str| exported.iter().find(|s| s.name == name).unwrap();
        let value = |name: &str, key: &str| {
            attr(&span(name).attributes, key).map(|v| v.as_str().to_string())
        };
        assert_eq!(
            value(
                "parallax.label_usage_probe",
                "parallax.jev.label_input_tokens"
            )
            .as_deref(),
            Some("60")
        );
        assert_eq!(
            value(
                "parallax.label_usage_probe",
                "parallax.jev.label_output_tokens"
            )
            .as_deref(),
            Some("30")
        );
        assert_eq!(
            value("parallax.label_usage_probe", "parallax.jev.label_cost_usd").as_deref(),
            Some("0.002")
        );
        for key in [
            "parallax.jev.label_input_tokens",
            "parallax.jev.label_output_tokens",
            "parallax.jev.label_cost_usd",
        ] {
            assert!(
                value("parallax.no_label_usage_probe", key).is_none(),
                "{key}"
            );
        }
    }

    /// The span carries the record's hook-text figures; a record without them
    /// carries no such attribute.
    #[test]
    fn the_outside_text_figures_are_on_the_span_only_when_the_record_has_them() {
        let (spans, _, guard) = test_handles();
        let mut told = sample_invocation(Outcome::Success);
        told.tool = "outside_text_probe".into();
        told.outside_text_calls = Some(2);
        told.outside_text_chars = Some(40);
        emit_invocation(&told, None, None);
        let mut plain = sample_invocation(Outcome::Success);
        plain.tool = "no_outside_text_probe".into();
        emit_invocation(&plain, None, None);
        guard.tracer_provider.force_flush().unwrap();
        let exported = spans.get_finished_spans().unwrap();
        let value = |name: &str, key: &str| {
            let span = exported.iter().find(|s| s.name == name).unwrap();
            attr(&span.attributes, key).map(|v| v.as_str().to_string())
        };
        for (key, expected) in [
            ("parallax.outside_text.calls", "2"),
            ("parallax.outside_text.characters", "40"),
        ] {
            assert_eq!(
                value("parallax.outside_text_probe", key).as_deref(),
                Some(expected)
            );
            assert!(value("parallax.no_outside_text_probe", key).is_none());
        }
    }
}

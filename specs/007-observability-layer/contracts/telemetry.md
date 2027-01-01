# Telemetry Contract — what a backend receives

This is the operator-facing contract for 007 (the analog of the tool JSONs
in prior features): the complete exported surface. Anything not listed here
is not exported. Stability: `parallax.*` names are this project's contract
and change only with a recorded amendment; `gen_ai.*` names track the GenAI
semantic conventions (Development stability upstream).

## Enablement (the only switch)

| Condition | Effect |
|---|---|
| No `OTEL_EXPORTER_OTLP_ENDPOINT` (or `_TRACES_`/`_METRICS_` variant) in the environment | Telemetry fully disabled: no providers, no egress, no overhead beyond one atomic check |
| Endpoint set | Traces + metrics export over OTLP (`http/protobuf` default; the standard `OTEL_EXPORTER_OTLP_*` family is honored by the exporter) |
| `OTEL_SDK_DISABLED=true` | Disabled regardless of endpoint (honored app-side; the Rust SDK does not implement it — upstream #1936) |
| Malformed endpoint URL | Startup configuration error naming the variable (never a silent fallback) |

> **Inheritance note (spec clarification 2026-06-12):** these variables are
> shared across OTel-aware processes by design. A globally exported
> endpoint enables Parallax too. What that can ever export is bounded to
> the fields below — no input text, no memory/transcript content, no
> credentials.
>
> **0.32 gotcha:** schemeless endpoints default to `https://` — point local
> collectors at an explicit `http://localhost:4318`.

## Resource

`service.name` (default `mcp-parallax`; `OTEL_SERVICE_NAME` wins),
`service.version` (crate version), `service.instance.id` (per-process
session UUID), plus anything from `OTEL_RESOURCE_ATTRIBUTES`.

## Spans

### `parallax.{tool}` — one per tool invocation (kind CLIENT)

Timing = the invocation's measured window (start = end − latency). Status:
OK on success; ERROR with the outcome class otherwise.

| Attribute | Type | Values/source |
|---|---|---|
| `gen_ai.operation.name` | string | `execute_tool` |
| `gen_ai.request.model` | string | attributed model id |
| `gen_ai.usage.input_tokens` | int | summed input tokens |
| `gen_ai.usage.output_tokens` | int | summed output tokens |
| `gen_ai.provider.name` | string | `anthropic` (registry well-known value) \| `voyageai` (verified 2026-06-12: the conventions' registry has **no** Voyage entry, so this is a deliberate custom value in the registry's naming style) |
| `error.type` | string | outcome class (absent on success) |
| `parallax.tool` | string | `verify`, `unstick`, `check`, `save`, `recall`, `forget`, `research`, `checkpoint_action`, `checkpoint_batch`, `checkpoint_turn` |
| `parallax.outcome` | string | the outcome taxonomy (`success`, `refusal`, `truncation`, `timeout`, `retries_exhausted`, `invalid_input`, `validation_failure`, `provider_rejected`, `usage_limit`, `search_provider`, `embedding_provider`, `classifier_provider`, `cancelled`) |

**A non-`success` outcome does not imply zero usage** (020). A `refusal` or
`truncation` is an HTTP 200 the provider billed for, and an ensemble that
failed to reach quorum was billed for every pass that did complete. Those spans
and records carry real `gen_ai.usage.*` values and a real `parallax.cost`.
Outcomes that genuinely cost nothing — `timeout`, `retries_exhausted`,
`invalid_input`, `cancelled` — still report zero. Do not filter on
`parallax.outcome = success` when totalling spend; it will under-count.
| `parallax.cost_usd` | double | computed cost — summed over participating models, each at its own rate (018) |
| `parallax.session_id` | string | per-process session UUID |
| `parallax.models` | string[] | **added 018** — every model that actually ran, sorted. One entry when nothing is routed |
| `parallax.cost_estimated` | bool | **added 018** — true when a participating model had no price row and was costed at the conservative fallback; the figure is an over-estimate, not a measurement |
| `parallax.depth` | string | **added 019** — the research rigor tier (`quick`/`standard`/`deep`) the invocation ran under. Emitted **only** when the tool has a tier, so tiered runs stay separable from untiered ones; every non-`research` span omits it |
| `parallax.effort` | string | **added 028** — the reasoning-effort level the *caller* supplied for this invocation (`low`..`xhigh`). Emitted **only** when a caller overrode it; absent means the configured layers applied, which is already knowable from the deployment's routing table. The configured level is deliberately not exported: it is constant, and not single-valued for an invocation spanning several call sites |
| `parallax.passes` | int | **added 028** — the ensemble pass count the *caller* supplied. Emitted **only** when a caller overrode it; absent means the configured count ran. Recorded on the same criterion as `parallax.effort`: a caller asking for one pass against a configured three moves spend further than any effort level does |
| `parallax.search.cost_usd` | double | **added 059** — the research run's Exa cost in USD: the sum of what every Exa search and contents call reported. Emitted **only** on `research` spans, and only when every Exa call reported a cost; absent otherwise. Separate from `parallax.cost_usd`, which stays the summed model cost |
| `parallax.jev.label_input_tokens` / `.label_output_tokens` / `.label_cost_usd` | int / int / double | **added 074**: research only, when the run measured and at least one label-only verify call was billed (completed, or failed after being billed): their input tokens, output tokens and cost in USD, equal to the record's `label_input_tokens`, `label_output_tokens` and `label_cost_usd`. Kept out of `gen_ai.client.token.usage` and `parallax.cost_usd`; absent otherwise |
| `parallax.outside_text.calls` / `parallax.outside_text.characters` | int / int | `claude_cli` only: the model calls that got text from hooks on the computer, and that text's characters, equal to the record's `outside_text_calls` and `outside_text_chars`. Emitted **only** when a call got any; the text and the hook names are never exported |
| `parallax.cost_basis` | string | **added 060** — what the cost figure rests on: `price_table` (Parallax's price table applied to the tokens) or `cli_estimate` (the sum of the Claude Code CLI's own per-call estimates on the `claude_cli` backend, where the calls ran on the operator's subscription). Both are API-price estimates, never a charge |
| `parallax.research.pages_fetched` / `parallax.research.pages_kept` | int | **added 061** — research only: pages whose text came back, and pages that reached extraction after the rerank; absent on other tools |
| `parallax.jev.mode` / `.requests` / `.excluded` / `.failures` / `.cost_usd` / `.critical_path_ms` | string / int / int / int / double / int | **added 064**: research only, when its Jev site is in shadow: mode, requests sent, claims excluded in code, requests not ending in success, summed Jev cost (equal to the record's `jev_cost_usd`), time waited on Jev beyond the call's own work (0 by design in shadow; **amended 073**: under research claims `on`, the time each claim waited for Jev before verify, summed). **Amended 074**: while 074 measures, `.requests` and `.failures` count each claim's version 1 request only; a claim's version 2 request is not counted there, though its cost is in `.cost_usd`. From the invocation's `jev_records` rows; absent otherwise |
| `parallax.jev.injection.warned` / `.injection.unscreened` | int / int | **added 065**: research only, when the injection site is in shadow or on: kept pages Jev warned on (band `warned`), and kept pages it could not screen. From the invocation's `research_injection` rows; absent without them. `parallax.jev.mode` comes from configuration: it is `on` whenever the call's injection site is `on`, even if the call wrote no rows. **Amended 073**: also `on` whenever the research claims site is `on`. |
| `parallax.jev.claims_settled` / `.claims_audited` / `.claims_blocked` | int / int / int | **added 073**: research only, when the run has research-claim rows decided under `on`: claims Jev settled (`skip_decision` `skip`), claims drawn for the ensemble audit (`audit`), and claims with no settle decision possible (`blocked`). From the run's `jev_records` rows; absent otherwise |

> **Amendment (2026-07-24, feature 018 — per-call-site model routing).** Call
> sites can now run on different models, so one invocation may span several.
> The span stays **one per invocation**; `gen_ai.request.model` carries the
> *attributed* model, defined as the participant with the most **measured
> tokens** (ties lexicographic). Dominance is deliberately not computed from
> cost: `parallax.cost_usd` may fall back to Opus-tier rates for a model with
> no price row, so a cost-dominant rule could hand attribution to a model that
> merely lacks a price. With one model — every invocation when nothing is
> routed — the attributed model is trivially the only one, so every attribute
> here is byte-identical to pre-018.

### `parallax.checkpoint.{boundary}` — one per checkpoint evaluation (kind INTERNAL)

Boundary ∈ `action` | `batch` | `turn`. Status: always OK (fail-open is
data).

| Attribute | Type | Values/source |
|---|---|---|
| `parallax.checkpoint.boundary` | string | `action` \| `batch` \| `turn` |
| `parallax.checkpoint.verdict` | string | `silence` \| `flag` \| `hold` |
| `parallax.checkpoint.signals` | string[] | fired signal kinds (`repetition`, `repeated_failure`, `memory_conflict`, `self_contradiction`, `preference_violation`) — kinds only, never evidence text |
| `parallax.checkpoint.suppressed` | bool | cooldown-suppressed delivery |
| `parallax.checkpoint.fail_open` | bool | evaluation degraded |
| `parallax.checkpoint.review_ran` | bool | the review hop ran (turn boundary) |
| `parallax.checkpoint.review_skipped_by` | string | `jev` \| `audit` (066): present only when the review was skipped or audited |
| `parallax.checkpoint.cost_usd` | double | review-hop cost (0 for pure paths) |
| `parallax.session_id` | string | the **harness session id** from the hook params (note: invocation spans carry the server's per-process session UUID; checkpoint spans carry the harness's — the useful correlation key at each level) |
| `parallax.jev.mode` / `.requests` / `.failures` / `.cost_usd` / `.latency_ms` / `.critical_path_ms` | string / int / int / double / int / int | **added 064**: turn boundary only, when its Jev site is in shadow or on and a Jev row exists: mode (the row's: `on` on the skip path, else `shadow`), requests (0 or 1), requests not ending in success, Jev cost (equal to the record's `jev_cost_usd`), the request's wall time, the time the turn waited on Jev (the whole Jev time on the `on` path, where Jev answers before the review; the time beyond the review in shadow). **Amended 071**: plus `parallax.jev.applied` (boolean, true when the review was skipped) and `parallax.jev.skip_decision` (`skip`\|`audit`\|`answers`\|`blocked`, absent when the row has none). From the evaluation's `jev_records` row; absent otherwise |

> **Amendment (2026-11-24, feature 064).** The `parallax.jev.*` attributes come from the call's `jev_records` rows, not the invocation or checkpoint record. They are computed at the same exit point from the rows being written, so they agree with `jev_records`; `parallax.jev.cost_usd` equals the record's `jev_cost_usd`, except on the turn span since 068: there it covers the turn-review request only, because each turn-signal row's cost is added to the record after the span is exported.

### `parallax.jev.tool_risk` — one per tool-risk row (kind INTERNAL)

**Added 067.** Exported when the row is written, off the gate's response path and after the checkpoint record; with the site on (070), a gate call that was cancelled or whose record write failed leaves its row with no record, so it is its own trace root with no caller trace. Attributes: `parallax.jev.mode` (`shadow`), `parallax.jev.requests` (0 or 1), `parallax.jev.failures`, `parallax.jev.cost_usd` (when known; equal to the row's `cost_usd`), `parallax.jev.latency_ms` (when a request ran), `parallax.jev.critical_path_ms` (0 by design), `parallax.session_id` (the harness session). Never the projection, the answer or the label.

**Amended 070.** With `PARALLAX_JEV_MODE_TOOL_RISK=on`, `parallax.jev.mode` is `on`, `parallax.jev.critical_path_ms` is the time the gate waited for Jev (0 in shadow and for calls settled in code), and a boolean `parallax.jev.applied` says whether the note was sent (equal to the row's `applied`). The span is still exported when the row is written, as its own trace root. Never the note text.

### `parallax.jev.turn_signals` — one per turn-signal row (kind INTERNAL)

**Added 068.** Exported when the row is written, off the Stop hook's response path, usually before the checkpoint record (with none when the call is cancelled), so it is its own trace root with no caller trace. Attributes: as `parallax.jev.tool_risk` (mode `shadow`, requests 0 or 1, failures, cost_usd when known and equal to the row's `cost_usd`, latency_ms when a request ran, critical_path_ms 0 by design, session_id). Never the state, the answer or the user text.

**Amended 072.** With `PARALLAX_JEV_MODE_TURN_SIGNALS=on`, `parallax.jev.mode` is `on` and a boolean `parallax.jev.applied` says whether the signal was delivered (equal to the row's `applied`); the span is exported after delivery is decided, still as its own trace root, and a call cancelled before then, or whose checkpoint record fails, exports no span for its rows; `parallax.jev.applied` is true only when the row was marked applied. Never the note text.

### `parallax.jev.turn_review_revert` — one per stored drift revert (kind INTERNAL)

**Added 071.** Exported when a failed turn-review drift check's revert is stored, after the turn's checkpoint record, so it is its own trace root with no caller trace. Attributes: `parallax.jev.site` (`turn_review`), `parallax.jev.drift.jev_model`, `parallax.jev.drift.review_model`, `parallax.jev.drift.question_version`, `parallax.jev.drift.caught`, `parallax.jev.drift.audited_misses`, `parallax.jev.drift.bound`, `parallax.jev.drift.target`.

### `parallax.jev.signal_revert` — one per stored turn-signal drift revert (kind INTERNAL)

**Added 072.** Exported at server startup for each stored turn-signal revert for the configured key (the labels command that stores reverts runs in another process). Attributes: `parallax.jev.site` (`turn_signals`), `parallax.jev.drift.jev_model`, `parallax.jev.drift.question_id`, `parallax.jev.drift.question_version`, `parallax.jev.drift.correct`, `parallax.jev.drift.incorrect`, `parallax.jev.drift.bound`, `parallax.jev.drift.target`.

### `parallax.jev.research_claims_revert` — one per stored research-claims drift revert (kind INTERNAL)

**Added 073.** Exported when a failed research-claims drift check's revert is stored, after the research run's invocation record, so it is its own trace root with no caller trace. Attributes: `parallax.jev.site` (`research_claims`), `parallax.jev.drift.jev_model`, `parallax.jev.drift.review_model` (the verify ensemble's model), `parallax.jev.drift.question_version`, `parallax.jev.drift.caught`, `parallax.jev.drift.audited_misses`, `parallax.jev.drift.bound`, `parallax.jev.drift.target` (0.95).

## Metrics

| Name | Instrument | Unit | Attributes |
|---|---|---|---|
| `parallax.invocations` | counter (u64) | `{invocation}` | `parallax.tool`, `gen_ai.request.model`, `parallax.outcome` |
| `parallax.invocation.duration` | histogram (f64) | `s` | `parallax.tool`, `parallax.outcome` |
| `parallax.cost` | counter (f64) | `USD` | `parallax.tool`, `gen_ai.request.model` |
| `gen_ai.client.token.usage` | histogram (u64) | `{token}` | `gen_ai.token.type` (`input`\|`output`), `gen_ai.request.model`, `gen_ai.provider.name`, `parallax.tool` |

> **Amendment (2026-07-24, feature 018).** `parallax.cost` and
> `gen_ai.client.token.usage` are recorded **once per participating model**,
> each carrying that model's own `gen_ai.request.model` (and, for tokens, that
> model's provider). Both instruments were already keyed by model, so this is
> what they always meant: the sum is unchanged and the granularity is new —
> spend per model is now exact rather than attributed wholesale to one.
>
> `parallax.invocations` and `parallax.invocation.duration` are deliberately
> **not** split, and continue to record once per invocation using the
> attributed model. Splitting them would stop them counting invocations.
>
> With a single model every emission is byte-identical to pre-018.
| `parallax.checkpoint.evaluations` | counter (u64) | `{evaluation}` | `parallax.checkpoint.boundary`, `.verdict`, `.suppressed`, `.fail_open` |
| `parallax.checkpoint.duration` | histogram (f64) | `s` | `parallax.checkpoint.boundary`, `.verdict` |

Derivable without the local DB (FR-002/SC-002): spend per tool, error rate
per outcome class, latency distributions, token totals per model, and
per-boundary checkpoint flag/hold/suppression/fail-open rates.

## Trace context (058)

When a tool request carries W3C trace context in `_meta` (`traceparent`,
optionally `tracestate`; MCP 2026-07-28), the invocation span, a
checkpoint tool's evaluation span, and the push and consolidation spans a
call emits start as children of it. Without a valid
`traceparent` they are root spans, as before; `baggage` is never read; a
sampled-off `traceparent` exports no span, while metrics still count the
call. The full rule: `specs/058-otel-trace-context/contracts/trace-context.md`.

## Out of scope (FR-011 named deferrals)

Log export; intra-invocation child spans (verify passes, research phases);
dashboards. (Trace-context propagation from the calling harness, deferred
here until 2026-11-21, is specified by 058.)

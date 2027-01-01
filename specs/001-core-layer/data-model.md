# Data Model: Core Layer

**Date**: 2026-06-11 · **Source**: spec.md Key Entities + research.md decisions

## 1. CorrectiveMode (modes are data)

The registry entry for one corrective. Verify is the only instance in this
feature, but the type is the contract for every future mode.

| Field | Type | Notes |
|---|---|---|
| `id` | string | tool name as exposed over MCP (`"verify"`) |
| `description` | string | the MCP tool description — does the routing work (client selects by description) |
| `prompt_template` | string | instruction template; placeholders for claim/context only (blindness is structural: stance/history have no placeholder to flow through) |
| `output_schema` | JSON Schema | the *unsanitized* schemars-derived per-pass schema; sanitized form derived at startup, cached (grammar cache favors stable schemas) |
| `ensemble_k` | u8 | parallel passes; from config, default 3 |
| `thinking_budget` | option | reserved; Spike 4 confirmed adaptive thinking composes with structured outputs — wired when a mode first needs it |

**Invariant**: every `output_schema` is flat (one level of named fields; arrays
of scalars allowed) and closed. Enforced by a startup assertion over the
registry — a mode with an illegal schema fails boot, not the first call.

## 2. VerifyParams (tool input)

| Field | Type | Validation |
|---|---|---|
| `claim` | string | required; non-empty after trim (else `invalid_input` before any model call); length ≤ `VERIFY_MAX_CLAIM_CHARS` (oversize → `invalid_input`, never silent trim) |
| `context` | string, optional | verbatim context the verifier may use; the *only* extra information a pass ever receives |

## 3. PassVerdict (per-pass model output — the constrained schema)

What each of the k model passes is grammar-constrained to produce.

| Field | Type | Grammar-enforced | Validator-enforced |
|---|---|---|---|
| `verdict` | enum `"supported"` \| `"refuted"` | ✅ enum | — |
| `findings` | array of string | ✅ shape | non-empty when `verdict == "refuted"` (a refutation must name its concrete error — calibrated profile) |

Flat, closed, no numeric fields — deliberately nothing for the sanitizer to
strip except boilerplate, minimizing grammar-subset risk on the first mode.

## 4. Verdict (tool output — aggregated)

| Field | Type | Constraint |
|---|---|---|
| `verdict` | enum `"supported"` \| `"refuted"` | majority across k passes; tie → `"refuted"` (fail toward scrutiny) with the tie noted in findings |
| `findings` | array of string | deduplicated findings from the majority-side passes |
| `confidence` | number | **agreement ratio** (majority count / passes completed), range [0,1] — computed by the server, validated locally; never model self-report |
| `passes` | integer | k actually completed (transparency when a pass errors but quorum held) |

Aggregation rule: if any pass fails with a non-quorum-breaking error, aggregate
over the completed passes and report the reduced `passes`; if fewer than ⌈k/2⌉
complete, the invocation fails with the dominant failure class — a verdict is
never synthesized from a minority.

**Amendment 2026-12-31 — how the claim was worded.** The result gains four
nullable strings, written by the server from calls that only the `verify` tool
makes. They never change `verdict`, `findings`, `confidence` or `passes`, and
memory `save`, research claim checks and `grounded_verify` do not make them.

| Field | Content |
|---|---|
| `claim_form` | `testable`, `absolute` or `cannot_fail`; null when the check did not answer |
| `caution` | a sentence the server writes; set for `cannot_fail`, and for a refuted `absolute` |
| `claim_to_test` | a narrower claim, only for a refuted `absolute`; a proposal, never verified |
| `claim_check_skipped` | which part did not run or gave no answer, and why; null otherwise |

The form call gets the claim and context only and runs beside the passes. The
narrowing call also gets the findings and follows them. Both use the `verify`
call site's model and the caller's `effort`, and their tokens, when known, are
added to the invocation record. Once the verdict is ready, a finished form
answer is always used; otherwise the server waits at most 20 s more, and not
past 50 s from the start of the call. The narrowing call gets what is left of
50 s, at most 20 s, and is not made under 5 s. Neither call can fail `verify`.

The narrowing call also labels its own proposal (`claim_to_test_form`, not a
result field), and only a `testable` one is offered. That is the same model's
label of its own proposal, so an absolute can still get through.

## 5. InvocationRecord (observability row — one per invocation)

Table `invocation_records` (SQLite, created by idempotent startup migration):

| Column | Type | Notes |
|---|---|---|
| `id` | TEXT PK | UUID v4 |
| `session_id` | TEXT | UUID v4 generated per server process at startup (one stdio connection per process, so process = session); becomes per-connection if a multi-connection transport is ever added |
| `tool` | TEXT | mode id |
| `model` | TEXT | model id used |
| `input_tokens` | INTEGER | summed across passes |
| `output_tokens` | INTEGER | summed across passes |
| `cost_usd` | REAL | tokens × configured per-model pricing (invoice-exactness not required) |
| `latency_ms` | INTEGER | wall-clock via `TimeProvider` |
| `outcome` | TEXT | one of the Outcome taxonomy values (below) |
| `created_at` | TEXT | RFC 3339, via `TimeProvider` |

Table `invocation_texts` holds what a call was asked and answered, beside its
record, for `verify`, `unstick`, `diverge`, `decide`, `elicit`,
`grounded_verify`, `check` and `research` only (none under
`PARALLAX_RECORD_CONTENT=off`):

| Column | Type | Notes |
|---|---|---|
| `invocation_id` | TEXT PK | the `id` of the `invocation_records` row |
| `tool` | TEXT | tool name |
| `created_at` | TEXT | RFC 3339, the record's |
| `arguments` | TEXT | tool arguments as JSON, redacted, at most 64,000 characters |
| `result` | TEXT | structured result, or `{"error": ...}` with the caller's message, as JSON, redacted, at most 64,000 characters |

A cut field ends in a mark and is then not valid JSON. If redaction fails there
is no row. A failed write is logged and does not fail the call. Rows older than
30 days are deleted when the database is opened. The text is not exported.

**Invariant** (FR-010 / SC-007): exactly one row per invocation, written on
every exit path — success and each failure class. Enforced by writing the record
in a single exit point that all paths funnel through.

## 6. Outcome taxonomy (one enum, two uses)

`success` · `refusal` · `truncation` · `timeout` · `retries_exhausted` ·
`invalid_input` · `validation_failure` · `config_error` · `cancelled`

**Note**: `config_error` is error-surface-only — it occurs at startup, before
any invocation exists, so it never appears on an invocation record (and is
excluded from the record contract's enum). All other classes appear in both
uses.

- Use 1: `AppError` variants surfaced to the MCP client — each renders a
  distinct, descriptive message naming the class (FR-007, SC-005).
- Use 2: the `outcome` column on `InvocationRecord` (FR-010).
- Mapping from the model client: `stop_reason end_turn` → continue;
  `refusal` → `refusal`; `max_tokens` → `truncation`; transport timeout →
  `timeout`; retries exhausted → `retries_exhausted`; local schema validation
  failure → `validation_failure`.

**Amendment 2026-11-20 (057) — `provider_rejected`.** A model-provider HTTP
4xx response other than 429 now maps
to `provider_rejected`; through the client error it had been
`validation_failure`. It covers billing, authentication, access, unknown-model
and rejected-request responses on both model backends, including a pinned
structured-output strategy the provider refuses. `validation_failure` now
means only a failed contract check on a response the provider returned. The
recorded error text keeps the status and the provider's message. The record
and telemetry contracts list the new value, and a test binds both lists to the
code. (The class list above predates `search_provider` and
`embedding_provider`; `src/error.rs` holds the full list.)

## 7. Config (extended)

| Var | Default | New? |
|---|---|---|
| `ANTHROPIC_API_KEY` | — (required) | existing |
| `ANTHROPIC_MODEL` | `claude-opus-4-8` | **new** |
| `VERIFY_ENSEMBLE_K` | `3` | **new** — must be ≥ 1; `0` is a config error |
| `VERIFY_MAX_CLAIM_CHARS` | `50000` | **new** — upper bound on claim length |
| `DATABASE_PATH` | `./data/parallax.db` | existing |
| `LOG_LEVEL` | `info` | existing |
| `REQUEST_TIMEOUT_MS` | `30000` | existing |
| `MAX_RETRIES` | `3` | existing |

Existing contract holds: required-and-missing → refuse to start naming the
item; present-but-unparseable → hard error, never a silent default (FR-009).

## Relationships

```text
Config ──────────────► AnthropicClient (impl ModelClient)
   │                          ▲ k parallel complete(prompt, sanitized(schema))
   ▼                          │
CorrectiveMode("verify") ── verify tool ──► PassVerdict ×k ──► Verdict
                              │                                   (aggregate)
                              ▼ every exit path
                        InvocationRecord ──► Storage (impl: sqlx SQLite)
                              ▲ timestamps/latency
                        TimeProvider
```

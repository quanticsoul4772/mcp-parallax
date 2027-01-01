# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

**Parallax** — an LLM-augmentation MCP server (Rust, stdio). When Claude calls a
reasoning tool, Claude is calling Claude, so the value is **not** reasoning *harder*.
The value is an external, **independent** pass that catches the ways the model
reliably goes wrong and cannot see from inside its own context (anchoring,
sycophancy, drift, confidently-wrong answers). The name is the thesis: a second
vantage point reveals what one frame can't. It is a **catalog of correctives for the
calling model's predictable failure modes** — metacognition the model can't run on
itself.

**Status: all corpus layers built — core + memory + research + deterministic + checkpoint + observability.** The server
speaks MCP over stdio and serves **`verify`** (k parallel stance-blind
passes, each under a distinct critical lens so disagreement can surface,
agreement-derived confidence — 010; the tool also says how the claim was
worded: `claim_form`, a server-written `caution` and, for a refuted absolute,
an unverified `claim_to_test`, from one more model call beside the passes and a
second after them for a refuted absolute, advice only, not yet measured live,
and not made by `verify::run`'s other callers), **`unstick`** (one committed next
step, single pass), **`diverge`** (k stance-blind passes under distinct
*generative* lenses — invert/actor/horizon/assumption/class — returning a
set of distinct problem framings, near-copies dropped in code and rewordings,
between lenses and against `already_have`, by one model call; the
divergence counterpart to verify, always on — 012), **`decide`** (one
scored pass per option order, listed and reversed, over 2 to 10 options — the model
picks a methodology (weigh/causal/probabilistic) and scores each option, the server
averages the two scores, argmax-picks the top, derives confidence from the averaged
margin, and reports the spread between the orders; choose-among-options, always
on — 013), **`elicit`** (the wrong-objective corrective: a single stance-blind
pass surfaces the assumed objective, the governing preferences traced to their
signals (revealed>stated), and the divergence points worth resolving before
committing; when memory is configured the server recalls trusted stored
preferences via the recall seam and injects them; surfaces only, no enforcement;
always on — 014), **`check`** (always on, no gate — pure in-process
engines: the model classifies checkability and translates to a small typed
formal target, evalexpr or Z3 executes, and verdict + explanation are
server-assembled; one violation-fed retry on real engine signals only; an optional `goal`
returns the best value in `optimum`, called best only when a solver run proves
nothing beats it), the
memory tools **`save`/`recall`/`forget`** (gated on `VOYAGE_API_KEY`;
verified-before-stored trust, brute-force cosine ranking — the named
sqlite-vec deviation, `SDK_LANDSCAPE.md` §memory), and **`research`** (gated
on `EXA_API_KEY`; five-phase scope→search→contents+extract→verify→synthesize
pipeline with refute-biased per-claim verification and a deterministic
grounding gate — the model writes the answer prose, the gaps, and the
sub-question each gap concerns; findings, labels, confidences, coverage,
sources, and stats are server-assembled), and the **checkpoint
layer** — the watchdog re-grounded for MCP (`WATCHDOG_LAYER.md` 2026-06-12
amendment): three harness-triggered tools (`checkpoint_action` gate /
`checkpoint_batch` loop screening / `checkpoint_turn` review with the
layer's only verdict-changing model hop; 064's Jev shadow may run beside it, recording only), always in the catalog but **off by default** — the
sensor plane is an installable hooks config in `integrations/claude-code/`
(live-verified by the S1 spike, `examples/spike_hooks.md`); verdicts are
silence/flag/hold, server-assembled, fail-open, one `checkpoint_records`
audit row per evaluation. One invocation record per call in SQLite;
**OTLP export** (gated on the standard `OTEL_EXPORTER_OTLP_ENDPOINT` —
unset means no providers, no egress) mirrors every invocation record and
checkpoint record as traces + metrics with GenAI semconv names, derived at
the same exit points so the surfaces cannot disagree
(`specs/007-observability-layer/contracts/telemetry.md` is the exported
surface). Build
note: `z3` (bundled) needs cmake — first clean build ~5 min; on Windows set
`CMAKE` to the VS Build Tools cmake path. Feature artifacts:
`specs/001-core-layer/` through `specs/014-preference-elicitation/` (core +
memory + research + deterministic + checkpoint + observability, then
grounded-verify 008 / glob-locators 009 / verification-reliability 010 /
grounded-compute-settle 011 / diverge 012 / decide 013 / elicit 014 — the
four-corrective cognitive set plus preference elicitation now complete, then
016–022 and 027–028 for memory push, routing, budgets, metered failures,
research confidence, per-call-site effort, and the per-call arguments).

## The design is the source of truth

Read these before proposing architecture. The master doc indexes the rest.

- [`docs/design/NEW_SERVER_DESIGN.md`](docs/design/NEW_SERVER_DESIGN.md) — **start here.**
  Value model, the four-layer architecture, failure-mode catalog, primitives,
  routing, what's validated, what stops existing.
- [`docs/design/SDK_LANDSCAPE.md`](docs/design/SDK_LANDSCAPE.md) — the chosen SDK/crate
  stack per layer (web-grounded, 2026-06), with versions and caveats.
- [`docs/design/SDK_USAGE_CORE.md`](docs/design/SDK_USAGE_CORE.md) — *how* to wire the
  core SDKs: rmcp tools with `Json<T>` structured output, the thin Anthropic
  structured-outputs client behind `ModelClient`, the schema-sanitizer gotcha, and the
  spikes to run before building core.
- Layer deep-dives: `WATCHDOG_LAYER.md`, `MEMORY_LAYER.md`, `DETERMINISTIC_LAYER.md`,
  `CORRECTIVE_SELECTION.md`, `RESEARCH_PRIMITIVE.md`, `THEORY_OF_MIND.md`,
  `PREFERENCE_ELICITATION.md`, `OFFLOAD_LANDSCAPE.md`, `NEXT_REASONING_SERVER.md`.

### The four layers (split by whether the model can ask for the help)

1. **Cognitive correctives** — the *what*; invoked when the model can self-diagnose
   (Verify, Diverge, Decide, Step, Recall, Search, Research).
2. **Watchdog** — the *when*; fires correctives the model can't self-diagnose to call,
   running beside generation on the activity/event stream.
3. **Memory / experience** — verified-before-stored skills, lessons, world-state.
4. **Deterministic / symbolic** — anything checkable is settled by a solver, not a
   probabilistic judge.

### The core contract: constrained output (now native)

Every mode declares an output JSON Schema and the model is constrained to it via
Anthropic's **native structured outputs** (`output_config.format` / strict tools),
GA and supported on Opus 4.8. No `tool_choice` hack, no free-text parsing, no
`extract_json`. The API grammar drops numeric/length constraints and recursion, so a
**thin schema validator** enforces those, and mode schemas stay **flat + closed**
(`additionalProperties: false`). See `SDK_LANDSCAPE.md` §core.

## Build & test

```bash
cargo build                       # debug build
cargo test --all-features --tests # all tests
cargo fmt --all -- --check        # formatting
cargo clippy --all-features --all-targets -- -D warnings   # lint (gating)
cargo test <module>               # e.g. cargo test config
cargo test <name> -- --exact      # single test by full path

# Aliases from .cargo/config.toml:
cargo ci                          # check --all-features
cargo lint                        # clippy --all-features --all-targets -- -D warnings
cargo cov                         # llvm-cov coverage report (no gate yet)

# Full gate before every commit (also the /validate command):
cargo fmt --all -- --check && cargo clippy --all-features --all-targets -- -D warnings && cargo test --all-features --tests
```

Toolchain is pinned (`rust-toolchain.toml`: an exact version, 1.100.0, + clippy/rustfmt/llvm-tools;
the workflows pin the same version — move all three together).
MSRV is 1.94 (CI verifies it with a dedicated job — bump `Cargo.toml` `rust-version`
and the CI job in lockstep). A separate weekly `cargo audit` workflow gates
advisories. `pre-commit install` adds hooks that format the code and run clippy
and the markdown and file checks; they run no tests, so the full gate is still
run before each commit.

Mutation testing: `mutants.yml` runs cargo-mutants on a pull request's changed
lines and fails on a missed mutant; write a test, or exclude it in
`.cargo/mutants.toml` with the reason (local use: `CONTRIBUTING.md`).

## Runtime configuration (`Config::from_env()`)

All config is environment variables: `PARALLAX_BACKEND` (default `anthropic`;
`openai_compat` selects Chat Completions — BYOM, one backend for every call
site, with `OPENAI_STRUCTURED_OUTPUT`, default `auto`, choosing or pinning the
structured-output ladder rung), `ANTHROPIC_API_KEY` (required on the anthropic
backend — the binary errors at startup without it), `OPENAI_API_KEY`
(required on the openai_compat backend only for the default OpenAI endpoint;
keyless local endpoints need none) and `OPENAI_MODEL` (required on the
openai_compat backend), `OPENAI_API_BASE`
(default `https://api.openai.com/v1`), `ANTHROPIC_MODEL` (default
`claude-opus-4-8`),
`ANTHROPIC_API_BASE` (default `https://api.anthropic.com` — added by 028 so the
whole client pool, including the per-effort variants, can be pointed at a test
double; before it, any call carrying an effort left the `ModelClient` seam and
reached the live endpoint from inside the suite),
`VERIFY_ENSEMBLE_K` (default `3`; `verify` and `grounded_verify`),
`DIVERGE_ENSEMBLE_K` (default `5`, one pass per `diverge` lens), `INPUT_MAX_CHARS` (default `50000`;
`VERIFY_MAX_CLAIM_CHARS` honored as alias), `VOYAGE_API_KEY` (optional —
presence enables the memory tools; absent, they are not in the catalog; every
text sent to Voyage is redacted first, in `VoyageClient`),
`VOYAGE_MODEL` (default `voyage-4`), `MEMORY_RECALL_LIMIT` (default `5`,
1..=20), `EXA_API_KEY` (optional — presence enables the `research` tool),
`EXA_MAX_AGE_HOURS` (default `168`, -1..=720 — freshness of research page
text), `RESEARCH_CONCURRENCY` (default `8`, 1..=32), `BRAVE_API_KEY`,
`FETCH_TIMEOUT_MS` and `FETCH_ALLOW_PRIVATE` (no longer used since 059: the two
`FETCH_*` are startup errors if set, `BRAVE_API_KEY` only when `EXA_API_KEY` is
unset), `CHECKPOINT_GATE_PATTERNS` (default empty — comma-separated
substrings extending the gate's built-in risk patterns),
`GROUNDED_VERIFY_ROOT` (optional — presence enables the `grounded_verify`
tool; the single root that locators resolve within (`.` means the folder the
server was started in, so each session gets its own project folder), confined at startup,
and left out of the catalog, with the reason logged, when it is inside a
secret folder (055) or is a drive root or the home folder; absent, the tool is not in the catalog), `GROUNDED_VERIFY_MAX_BYTES`
(default `262144`), `GROUNDED_VERIFY_MAX_LOCATORS` (default `64`),
`DATABASE_PATH`
(default `./data/parallax.db`), `PARALLAX_RECORD_CONTENT` (`on`|`off`, default
`on`: each reasoning call's redacted arguments and result are kept locally in
`invocation_texts` for 30 days, never exported, sent or logged), `LOG_LEVEL` (default `info`),
`REQUEST_TIMEOUT_MS` (default `120000` — raised from 30 s by 018 D7 in step with
the output budget), `MAX_RETRIES` (default `3`), and 064's Jev variables: `TYPESAFE_API_KEY` (optional; with it set every Jev site is on by default, never logged, removed from `claude -p` children), `PARALLAX_JEV_MODE_RESEARCH_CLAIMS` (`off`|`shadow`; unset is `shadow` with the key, `off` without; `shadow` needs the key; an unknown suffix is a startup error), `PARALLAX_JEV_MODE_TURN_SIGNALS` (`off`|`shadow`|`on`; unset is `on` with the key once a threshold and an order check are pinned for at least one question, else `shadow`; `on` waits up to 1000 ms at the turn end and delivers an answer at or above its pinned threshold, not cooldown-suppressed, as a Stop hook note naming the corrective; an unpinned or reverted question is recorded only; 072), `PARALLAX_JEV_MODE_TURN_REVIEW` (`off`|`shadow`|`on`; unset is `on` with the key when a threshold entry and an order check are pinned for the Jev and review models, else `shadow`; `on` skips the end-of-turn review when both Jev answers are below 0.3 and no candidate blocks it, except a 10% audit share; a failed drift check stores a revert that keeps the site recording only until the key changes; 071), `PARALLAX_JEV_MODE_TOOL_RISK` (`off`|`shadow`|`on`; unset is `on` with the key, `off` without; `on` makes the gate wait up to 400 ms and add a note on `spend_or_destructive` calls and on risk-pattern Bash, Write or Edit calls or tool names; 070), `PARALLAX_JEV_MODE_RESEARCH_INJECTION` (`off`|`shadow`|`on`; `on` needs a pinned threshold for the configured model; unset is `on` with the key when a threshold is pinned), `PARALLAX_JEV_SEND_USER_TEXT` (`true`|`false`; unset is `true`; `true` sends that turn's user text, redacted, to `pushback_reversal` only; any other value is a startup error), `PARALLAX_JEV_074_MEASURE` (`off`, or unset to measure; while research claims are in `shadow` with the key, research runs add 074's label passes and version 2 claim question until both 074 looks are recorded; `off` stops that; any other value is a startup error; 074) and `PARALLAX_JEV_MODEL` (`jev-1.14.0` unless set).
A present-but-unparseable value is an error, never a silent fallback to the
default. Telemetry is enabled solely by the standard OTel variables
(`OTEL_EXPORTER_OTLP_ENDPOINT` et al.; `OTEL_SDK_DISABLED=true` honored
app-side, OTel-spec lenient semantics — the one named exception to the
loud-malformed convention).

### Per-call-site routing (`src/routing.rs`)

Twelve named call sites are independently routable to a **model** (018,
`PARALLAX_MODEL_*`) and a provider **reasoning effort** (022,
`PARALLAX_EFFORT_*`). Both namespaces are off by default and resolve
most-specific-first and independently: `PARALLAX_<NS>_<SITE>`, else
`PARALLAX_<NS>_<TIER>`, else the default — so a site can take its model from a
tier and its effort from its own variable. Unset effort sends no `effort` field
at all, leaving the request byte-identical to pre-022.

Sites: `VERIFY` `UNSTICK` `DIVERGE` `DECIDE` `ELICIT` `GROUNDED_VERIFY`
`CHECK_TRANSLATE` `RESEARCH_SCOPE` `RESEARCH_EXTRACT` `RESEARCH_VERIFY`
`RESEARCH_SYNTHESIZE` `CHECKPOINT_REVIEW`. Tiers: `BULK` (research extraction
alone — the one site whose volume scales with sources fetched) and `JUDGMENT`
(everything else). Effort levels: `low` `medium` `high` `max` `xhigh`. An
unknown suffix in either reserved namespace, or an unparseable level, is a
startup error naming the variable.

**Effort support varies by model family and is not checked at startup.**
`claude-haiku-4-5` rejects the parameter and is also the model
`018/quickstart.md` recommends for bulk, so `PARALLAX_MODEL_BULK` +
`PARALLAX_EFFORT_BULK` together fail every extraction call — observed in
production 2026-07-25. No capability table ships: it would go stale in the
direction that refuses a working configuration. Instead the client appends the
model, the level, and both remedies to the provider's rejection (027).

### Caller-facing per-call arguments (028)

The namespaces above are **defaults**; the calling model overrides the per-task
ones per invocation, no restart. `effort` on the seven correctives; `passes` on
`verify`/`diverge`/`grounded_verify`; `constraints.concurrency` on `research`.
`recall`'s `limit` and `research`'s `depth` predate this and are the cited prior
art. All optional — omit them and requests are byte-identical.

**Lowering only for anything that multiplies model calls.** `passes` above the
configured count is an **error** (a silently narrowed ensemble would make the
returned confidence rest on a basis the caller does not know about);
`concurrency` above the ceiling is **clamped** (advice about running authorised
work, so failing the run costs more than it protects). Effort is exempt —
`MAX_TOKENS` already caps one call.

`invocation_records.effort` holds the **override only**, never the configured
level: the latter is constant, printed at startup, and not single-valued for an
invocation spanning several call sites. The operator-owned vs caller-owned test
is in `NEW_SERVER_DESIGN.md` §10; the remaining config variables were not
audited against it.

## Conventions (carried over from `mcp-reasoning`, compiler-enforced)

- `#![forbid(unsafe_code)]`. No `unwrap`/`expect` in production paths — denied via
  `clippy::unwrap_used`/`expect_used`. Test modules opt out with a local
  `#[allow(...)]`. On an error: read it, fix the actual broken thing — do **not** add
  fallbacks/try-catch to hide it.
- `clippy::all` + `pedantic` + `nursery`, warnings denied in CI. The lint policy
  is declared in **both** `Cargo.toml [lints]` and the `lib.rs` preamble — change
  them together.
- Structured `tracing` to **stderr only** — stdout is the MCP JSON-RPC channel.
- Composition over trait inheritance (the `ModelClient`/`Storage`/
  `TimeProvider`/`Embedder`/`SearchProvider` seams). Every external
  dependency sits behind a mockable trait so the server tests without network
  or disk.
- Target ≤500 lines per `.rs` file for new modules.
- No feature is opt-in (2026-11-27): every capability runs once its key or path is
  set; an explicit `off` turns a switch off. Sandboxed code execution stays deferred.
- **CHANGELOG maintenance** (`CHANGELOG.md`): PRs that ship user-visible behavior,
  new docs artifacts, or new conventionsalso append to `## [Unreleased]` in Keep a Changelog 1.1.0 format. The next
  SemVer cut moves the `[Unreleased]` block into a dated
  `## [X.Y.Z] - YYYY-MM-DD` section.

## Repo layout

```
src/
├── main.rs           # entry point: --version/--help, stderr tracing, config load
├── lib.rs            # crate docs + lint preamble
├── error.rs          # AppError, ConfigError, the outcome taxonomy (thiserror)
├── config.rs         # Config::from_env()
├── server.rs         # rmcp handler: tool declarations, catalog gating, run_recorded (one record per call)
├── server/
│   ├── correctives.rs  # the five single-shape corrective handlers (032)
│   └── record.rs       # RecordGuard: one invocation record per call, on every exit path
├── client/           # AnthropicClient, VoyageClient (embeddings), ExaClient (search + page text)
├── modes/            # mode registry + verify (per-pass lenses, 010) / claim_form (verify's wording check: form and narrowing calls) / unstick / diverge (generative lenses + repeats dropped in code and by one comparison call, 012) / decide (scored in both option orders → average, argmax + margin confidence + spread, 013) / elicit (wrong-objective: surface objective + preferences, optional memory recall, 014) / grounded_verify (010 abstain → 011 compute-settle: count line/byte/match over read bytes, arithmetic engine decides, executed form)
├── deterministic/    # check: translate -> execute (evalexpr/Z3) -> assembled verdict
├── memory/           # Memory/Kind/Trust, pure ranking, save/recall/forget logic
├── research/         # five-phase pipeline, pure verdict/grounding
├── grounded/         # grounded_verify: root-confined reader + all-or-nothing assembly (008); glob/ = extended-glob engine (009); secrets.rs = secret-name refusal (055)
├── schema/           # sanitizer (grammar subset) + local validator
├── storage/          # SqliteStorage (sessions, memories, invocation records)
├── telemetry.rs      # InvocationRecord + per-model pricing
└── traits/           # the mockable seams (clock/client/embedder/search/source/storage/trajectory)
    ├── clock.rs      # TimeProvider + SystemClock
    ├── client.rs     # ModelClient — the constrained-output contract (prompt + schema → JSON)
    ├── embedder.rs   # Embedder — asymmetric document/query embeddings
    ├── search.rs     # SearchProvider — web search hits
    ├── source.rs     # SourceReader — root-confined verbatim source reads (008)
    └── storage.rs    # Storage — sessions, memories, records
docs/design/          # the full design corpus (north star)
```

## Spec-driven workflow (Spec Kit)

The `/speckit-*` skills are installed (`.claude/skills/`, `.specify/`): `constitution`
→ `specify` → `clarify` → `plan` → `tasks` → `analyze` → `implement`. The constitution
(`.specify/memory/constitution.md`) is the template placeholder — run
`/speckit-constitution` to set Parallax's governance before the first feature. Git
hooks (branch/commit) are wired via the speckit-git extension.

## Sequencing (from `SDK_LANDSCAPE.md`)

The scaffold's trait seams are the slots the SDKs fill. Rough order: **core**
(rmcp + thin Anthropic structured-outputs client behind `ModelClient` — done) →
**memory** (Voyage 4 + brute-force cosine over f32 BLOBs, the named sqlite-vec
deviation — done) → **research** (Brave provider + local extraction — done; Exa since 059) →
**deterministic** (z3 + evalexpr + the existing validator — done; sandboxed
code-exec stays deferred, off) →
**observability** (OTLP from the first server commit). This is a recommended order,
not a mandate — confirm priorities before building.

## Active feature (Spec Kit)

**074 (`074-jev-claim-labels`); built, live acceptance passed, review findings being fixed (2026-12-03)** ([plan](specs/074-jev-claim-labels/plan.md)) - while research claims are in `shadow` with the Jev key set and the 074 looks for both question versions are not both recorded, every research run adds label-only verify passes so each Jev-answered claim has four votes (quick 1+3, standard 2+2, deep 3+1; outside the run's deadline and token ceiling; at most 2 claims and 1 label call at a time during live work, 3 after, then a 120 s wait) and asks Jev a version 2 claim question (do the excerpts explicitly establish every part of the claim?) in a separate request beside version 1. 3-4 refuting votes or a 2-2 split make a positive. Label-pass tokens and cost go on the invocation record and span (`label_input_tokens`, `label_output_tokens`, `label_cost_usd`), apart from the research totals. An explicit `PARALLAX_JEV_074_MEASURE=off` stops the extra work. `jev_backtest research-claims-074-threshold` fixes the tune set by membership once both versions have 59 tune positives (a `jev_tune_marks` row); `research-claims-074-confirm` then records one look per version, keyed with `label_pass_version`, or a closing look when a version's tune rule pins nothing, so the window can close; 073's promotion terms are unchanged. Nothing settles live until a pin, which a later change adds (version 2 if both pass).

**073 (`073-jev-research-settle`); built; tune rule unpinned (2026-12-02)** ([plan](specs/073-jev-research-settle/plan.md)) - with `PARALLAX_JEV_MODE_RESEARCH_CLAIMS=on`, Jev answers each research claim first (500 ms); a claim whose every source answers `supports` at or above the pinned threshold, `contradicts` at most 0.10 and `same_subject` at least 0.90, with every page's injection probability below 0.35, skips the verify ensemble as `Unverified` with `settled_by: jev`, except a 10% audit share; `refutation_rate` leaves settled claims out. The threshold is pinned only by `jev_backtest research-claims-confirm`: one recorded look (`jev_confirm_looks`) on research runs recorded after the 2026-12-01 cutoff (the 55 earlier runs are tune only), at least 59 positives, a recall lower bound of at least 0.95, a wrong-settle cap of 2% and a skip-share minimum of 20%. A failed drift check (target 0.95) stores a `jev_claim_reverts` row that stops settles until the key (Jev model, verify model, question version, `RESEARCH_VERIFY_PROMPT_VERSION`) changes. The tune rule pinned nothing: on the 55 tune runs the best recall lower bound was 0.7996 (at supports 1.00, 34 of 220 positives settled, 32 of them single-source), so no confirm look was taken and the unset default stays `shadow`; the findings are in the plan's §7.

**072 (`072-jev-turn-signals-on`); shipped, no question pinned (2026-12-01)** ([plan](specs/072-jev-turn-signals-on/plan.md)) - with `PARALLAX_JEV_MODE_TURN_SIGNALS=on`, a turn-signal answer at or above its pinned threshold, not cooldown-suppressed, reaches the model as a Stop hook `additionalContext` note naming the signal and its corrective; thresholds are pinned only from the checkpoint review model's labels (`turn-signals-autolabel`; lowest cutoff with at least 30 labeled rows and a one-sided 95% Wilson lower bound of at least 0.80), none pinned yet, so the unset default stays `shadow`; a failed drift check on labeled delivered flags stores a per-question revert that holds until that question's key changes.

**071 (`071-jev-turn-review-on`); in progress** ([plan](specs/071-jev-turn-review-on/plan.md)) - with `PARALLAX_JEV_MODE_TURN_REVIEW=on` (the default with the key when the entries are pinned, as they are for `jev-1.14.0` with `claude-sonnet-5-5` and `claude-opus-4-8`), the end-of-turn review is skipped when Jev's `contradiction` and `capture_worthy` answers are both below 0.3 and no candidate, missing memory or truncation blocks it, except a 10% audit share; an exception to the Jev plan's promotion rule by owner decision, as 070's was. Order check 2026-11-28: flips at 0.3 were 0/100 and 1/100. A drift check (last 60 positives, one-sided 95% Wilson bound on weighted counts, target 0.90) stores a revert that keeps the site recording only until the key changes.

**070 (`070-jev-tool-risk-note`); shipped** ([plan](specs/070-jev-tool-risk-note/plan.md)) - with `PARALLAX_JEV_MODE_TOOL_RISK=on` (the default with the key), the PreToolUse gate waits up to 400 ms for Jev's tool-risk answer and adds a factual note (`hookSpecificOutput.additionalContext`) when the top answer is `spend_or_destructive`, or a Bash, Write or Edit call or a tool's own name matched a risk pattern; the call is never blocked. Live after #193 (2026-11-28): 83 calls reached Jev with the site on, gate p99 288 ms, none over 500 ms (SC-001); a `shred -u` of a scratch file got the note at 0.94 and its row is applied, while `read_only` rows are not (SC-002); the question tool no longer gets the pattern note.

**068 (`068-jev-turn-signals`); shipped** ([plan](specs/068-jev-turn-signals/plan.md)) - 066's code detectors, their switch and their table are removed. With `PARALLAX_JEV_MODE_TURN_SIGNALS=shadow`, each non-continuation turn end asks Jev `pushback_reversal` and `unverified_fact`, one request each, off the Stop hook's path, and records the answers only (`jev_records`, site `turn_signals`), with `recommends`, `number_diff`, `excluded_claims` and the would-be cooldown in `cooldown_suppressed`. `PARALLAX_JEV_SEND_USER_TEXT=true` sends that turn's user text, redacted, to `pushback_reversal` only. On by default with the key (2026-11-27). Since #190, a Stop-hook call cancelled during the review still records both rows, and only rows with a checkpoint record count toward the cooldown and the cost report; live after #190: rows before the record, cost matched, no timeouts, no cancelled turn end yet observed.

**067 (`067-jev-tool-risk`); shipped** ([plan](specs/067-jev-tool-risk/plan.md)) - with `PARALLAX_JEV_MODE_TOOL_RISK=shadow`, every tool call the widened `PreToolUse` matcher catches (every tool except Parallax's own) gets a code exclusion or one Jev `action_class` answer on its redacted projection, plus a label from the checkpoint review's routed model, off the gate's response path; recorded only, the verdict never changes. The memory hold stays on risk-matched `Bash`, `Write` and `Edit`. Off in code. Live example on claude_cli: 28 of 28 rows, every Jev answer labeled, no gate response waited; gate p99 under load: 75 ms (56 calls, two runs beside a research question).

<!-- SPECKIT START -->
**066 (`066-jev-turn-end`); shipped** ([plan](specs/066-jev-turn-end/plan.md)) - each turn end ran the pushback-reversal and unverified-fact detectors in code and recorded one row; nothing was sent. 068 removes these detectors, their switch and their table. The turn-review Jev questions moved to version 2; the review skip is built but `on` is refused until thresholds are pinned (the tables are empty). Unknown `PARALLAX_JEV_*` names are now startup errors. Off in code; on in the operator's setup since 2026-11-26. Live example: 5 of 5 turn ends joined, no sentinel sent. Version-2 measurements: self-agreement 100 of 100; order flips 1 and 0 in 100 at a 0.5 cutoff, repeated once a threshold is pinned.

**065 (`065-jev-injection-warning`); shipped** ([plan](specs/065-jev-injection-warning/plan.md)) - Jev's `directs_ai` question on each page research keeps, asked beside that page's extraction call; with `PARALLAX_JEV_MODE_RESEARCH_INJECTION=on`, pages at or above the pinned threshold (0.35 on `jev-1.14.0`) carry an advisory warning, separate from 063's pattern screen. Off in code; on in the operator's setup since 2026-11-26. Live run: 5 pages kept, all screened (SC-005 pass). Option order: 4 flips in 612 pages (0.65%), under the 5% gate. Claim settling moved to a later feature.

**064 (`064-jev-first-pass`); shipped, every T038 measurement recorded** ([plan](specs/064-jev-first-pass/plan.md)) - TypeSafe's Jev (a fast typed-answer model) as a cheap judgment tier, run in shadow beside the end-of-turn review and research claim verification: answers recorded next to the big model's, nothing changes. Off in code; on in the operator's setup since 2026-11-25. Mandatory redaction before every request; no stored memories sent. The back-test harness (`examples/jev_backtest`) measures noise, self-agreement, option order, base rate and the injection back-test, saves them to `./data/jev-measurements.json` and reprints them with `reproduce`; results are in `claudedocs/jev-064-measurements-2026-11-24.md`. Full roadmap 064-067 in the Jev roadmap file.

**063 (`063-research-injection-screen`); all 9 tasks
closed** ([plan](specs/063-research-injection-screen/plan.md)) — research
screens each page chosen for extraction (title plus the capped text) for
instruction-override phrases, chat role markers and zero-width or
text-direction characters. Warn only: the page is still read; sources carry
`injection_patterns` and `stats.flagged_pages` lists every flagged page.
Live on claude_cli: 1 flag in 255 pages over three runs, a false positive
(zero-width heading anchors). The live example now fails if any question
stopped early; quick runs can pass their 120 s deadline without stopping.

**062 (`062-claude-cli-research-deadlines`); all 9 tasks
closed** ([plan](specs/062-claude-cli-research-deadlines/plan.md)) — on
`PARALLAX_BACKEND=claude_cli`, research's default deadlines are 120 s (quick),
660 s (standard) and 1980 s (deep), about 1.2x full runs measured at
concurrency 4 (93 / 538 / 1632 s); other backends keep 120 / 240 / 480 s and a
caller's `deadline_ms` still wins. The first values (360 / 720 s) failed live
because they were estimated from runs that had themselves been cut off. Deep
runs use about 80% of the 5.5 M token budget.

**061 (`061-research-rerank`); all 18 tasks closed**
([plan](specs/061-research-rerank/plan.md)) — with `VOYAGE_API_KEY` set,
research reranks the fetched pages against the question with Voyage
`rerank-3` and extracts claims only from the top 5 / 15 / 35 by depth; a
failed or late rerank reads every page and records why in
`stats.rerank_skipped`. Since 2026-12-27 the claims are ranked too
(`src/research/claim_rank.rs`): at most 20 / 60 / 140 are verified, multi-source
claims first, and extraction sees the question. Before that, one model call
joins claims from different sources that say the same thing
(`src/research/same_meaning.rs`), so they can be confirmed. Records gain `pages_fetched`/`pages_kept`; rerank
tokens are priced but kept out of the model-token totals. A live run on
claude_cli read 40% fewer pages (141 → 85), all answers grounded; the
standard-depth time limit fails with or without the reranker (claude_cli
research speed, a separate issue).

**060 (`060-claude-cli-backend`); all 29 tasks closed,
the research live check deferred**
([plan](specs/060-claude-cli-backend/plan.md)) — `PARALLAX_BACKEND=claude_cli`
runs every model call through the operator's own signed-in Claude Code
(`claude -p`), so Parallax works without API credit. Each call is isolated (no
MCP servers or tools, `--safe-mode`, CLAUDE.md and auto memory off, a fresh
private folder, API-billing variables removed), capped at
`CLAUDE_CLI_CONCURRENCY` processes, and classified into named outcomes (new:
`usage_limit`). Records carry the CLI's own cost estimate as
`cost_basis = cli_estimate`. A live run passed on the subscription (7 tools,
20/20 schema-valid, 33/33 isolated). The review fixes reached main in #156,
after #155 merged without them.

**059 (`059-exa-research-provider`); all 26 tasks closed,
part of the live check deferred**
([plan](specs/059-exa-research-provider/plan.md)) — `research` runs on Exa:
one Exa search per angle finds sources and one contents request returns the
kept sources' text (paired by the requested address; redirects re-checked
against the domain lists), so Parallax no longer fetches pages.
`BRAVE_API_KEY`, `FETCH_ALLOW_PRIVATE` and `FETCH_TIMEOUT_MS` are removed (the
two `FETCH_*` are startup errors if set, `BRAVE_API_KEY` only when
`EXA_API_KEY` is unset). Exa calls retry with a capped `Retry-After` and are
bounded by the run's deadline; each run's Exa cost is recorded as
`search_cost_usd`. Nine live questions passed; the deep, false-premise and
tiny-budget checks wait for API credit.

**058 (`058-otel-trace-context`); all 20 tasks closed,
the optional live check (T019) deferred**
([plan](specs/058-otel-trace-context/plan.md)) — when a tool request carries
W3C trace context in `_meta` (`traceparent`, optionally `tracestate`; MCP
2026-07-28), every span the call exports (invocation, checkpoint evaluation,
push, consolidation) joins the caller's trace; without it, telemetry is
unchanged, `baggage` is not read, and a sampled-off caller gets no span.
`main` is at **v0.5.0** (tagged 2026-07-27) plus rmcp 3.11 (#151) and 058 (#152).

**057 (`057-provider-rejected-outcome`); all 17 tasks closed**
([plan](specs/057-provider-rejected-outcome/plan.md)) — a model-provider HTTP
4xx other than 429 is recorded as `provider_rejected` instead of
`validation_failure`, on both backends; the outcome list is declared with the
enum and bound by test to the record and telemetry contracts.

**056 (`056-decide-per-option-fields`); all 21 tasks closed**
([plan](specs/056-decide-per-option-fields/plan.md)) — decide's per-option
scores and rationales moved from parallel lists to one required field per
option (`option_01_score` …), registered per option count, with options capped
at 10; a live check on the rebuilt server passed at 2, 4 and 6 options.

The last full Spec Kit run before 054 was `040-unresolvable-default-fails` — complete, all
34 tasks closed
([plan](specs/040-unresolvable-default-fails/plan.md)). Its branch is `029-`
because the hook numbers from `specs/`, which lags: 029–039 and 041–045 shipped
without spec directories.

**041–045 shipped after it**, each from a defect report rather than a spec: a
default model with no price row now fails the build (041); one `Config` fixture
for the library's unit tests (042); `--help`'s routing vocabularies derive from
the enums (043); tests and examples brought under the lint gate (044); block
comments no longer mint configuration variables (045).

**054 (`054-decide-reliability`) followed, as a full Spec Kit run.** A
measurement on recorded `decide` inputs showed the same input sent twice can
name a different winner, including at score gaps the design document had
called stable. The change was words only: `decide`'s description now says its
confidence restates the run's score gap, and states what was measured, the
design document carries a dated amendment, and the evidence is in
`claudedocs/experiments/decide-stability`. Deferred, each needing its own
measurement first: running more than one pass, and any change to the
confidence number. Since 2026-12-30 `decide` does run two passes, one per
option order, at the owner's request and without that measurement; the
confidence formula is unchanged (`NEW_SERVER_DESIGN.md` §4, same date).

**055 (`055-grounded-verify-secret-refusal`) followed, as a full Spec Kit run;
all 47 tasks closed** ([plan](specs/055-grounded-verify-secret-refusal/plan.md)).
`grounded_verify` now refuses files whose names mark
them as secrets: an exact path fails the call, a glob leaves them out and
reports them in four new result fields, and a root inside a secret folder
leaves grounded_verify out of the catalog. A live check on the rebuilt server passed (one
refusal, one ordinary call). Deferred, among others: the session-folder root,
content-based detection, and closing the check-to-open race. Refusing hard
links was considered and not pursued (2026-11-21; the reasons are in the
spec's Deferred list).

**The through-line of 040–045, worth carrying forward.** Every one of them was
a check that passed for a reason unrelated to what it claimed to verify:

- A scan that reduced a default to its digits and, finding none, **moved on
  without recording that it had skipped one** (040).
- A comparison that joined a six-line window and asked whether the value
  appeared *anywhere in it*, so a wrong single-digit default matched a
  neighbouring row (040). `999999` had failed only because six digits rarely
  collide — sensitivity that depends on how unusual the value is.
- A coverage equation comparing the fact vector **against itself**, so a
  dropped variable shrank both sides and stayed balanced (040).
- A resolver succeeding on a **prefix** of the expression, so
  `RESEARCH_CONCURRENCY_MAX / 4` resolved to `32` (040 review).
- A vocabulary test pinning **three of twelve** call sites by hand, and
  `contains("high")` passing on `xhigh` (043).
- A lint gate that never looked at test or example targets, reporting zero while
  39 errors stood (044).
- A comment stripper that handled `//` only (045).

**A wrongly-read value is worse than a skipped one.** It balances every
invariant, then fails accusing two *correct* documents — and the cheapest path
to green is to copy the fabricated value into both. A skip leaves documents
merely unchecked; this leaves them actively wrong with a green suite. That
asymmetry is the argument for attacking a checker's parsing assumptions, not
just its coverage.

**What is still hand-written, in rough order of risk:** `EXCLUSIONS` and
`SOURCES` in `src/config_facts/mod.rs`, by design: a stale `EXCLUSIONS` entry
fails its liveness check, and a constant whose file is missing from `SOURCES`
fails `assert_all_resolved` as not found. All four config scans excuse
test-module keys through `test_only_keys`, within the limits its doc states.
(The gate's fmt, clippy and test commands are bound to `ci.yml` by the
`every_declared_*` tests in `src/main.rs`.)
<!-- SPECKIT END -->

## Working style

Build the full agreed scope; don't silently narrow it or swap the stack. If something
must be cut or deferred, say so and name it. Report outcomes straight — if a check
fails, show the output; don't minimize a real problem. No filler.

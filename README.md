# Parallax

Parallax is an MCP server that gives a language model tools to check its own work: verify a claim, run a deterministic check, store and recall memory, research a question, and review its trajectory.

[![CI](https://github.com/quanticsoul4772/mcp-parallax/actions/workflows/ci.yml/badge.svg)](https://github.com/quanticsoul4772/mcp-parallax/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](#license)

Status: experimental; see [`CHANGELOG.md`](CHANGELOG.md) for the current release. Built from source; not published to a registry.

## Contents

- [What it does](#what-it-does)
- [Requirements](#requirements)
- [Installation](#installation)
- [Quick start](#quick-start)
- [Tools](#tools)
- [Configuration](#configuration)
- [Jev and TypeSafe](#jev-and-typesafe)
- [Architecture](#architecture)
- [Development](#development)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)

## What it does

The server exposes fifteen tools in five groups:

- **Cognitive correctives**, called by the model: `verify` judges whether a claim holds, `unstick` returns one next step when looping, `diverge` returns alternative framings of a problem, `decide` selects among supplied options and reports the scoring, `elicit` surfaces the objective and governing preferences a request implies before the model commits.
- **Deterministic checks**: `check` settles arithmetic, logic, and constraint claims by executing a formal translation rather than judging it; `grounded_verify` checks a claim against verbatim files the caller names, settling computable properties (for example a line count) on the engine and abstaining otherwise.
- **Memory**: `save`, `recall`, and `forget` give cross-session storage, verified before it is trusted; `surface` pushes the relevant trusted memories into a turn without a model pass.
- **Research**: `research` runs a web query on a separate budget and returns a cited, per-claim-verified answer.
- **Trajectory checkpoints**: `checkpoint_action`, `checkpoint_batch`, and `checkpoint_turn`, called by the harness's hooks for failures the model does not self-diagnose.

Network egress and code execution are gated and off by default. With only `ANTHROPIC_API_KEY` set, the always-on correctives are available and the only outbound traffic is to the Anthropic API.

## Requirements

- **Rust 1.94+** (edition 2021; the minimum version is enforced in CI).
- **cmake** and a **C++ toolchain**: the bundled `z3` solver builds from source, and the first clean build takes about 5 minutes. On Windows the VS 2022 Build Tools' bundled cmake works; set `CMAKE` to its full path.
- A model backend: an **Anthropic API key** (the default), an OpenAI-compatible endpoint, or a signed-in **Claude Code** CLI (see [Model backends](docs/configuration.md#model-backend-byom)).
- Optional keys: **Voyage** enables the memory tools and research reranking, **Exa** enables `research`, and **TypeSafe** enables the Jev checks (see [Jev and TypeSafe](#jev-and-typesafe)).

## Installation

```bash
git clone https://github.com/quanticsoul4772/mcp-parallax
cd mcp-parallax
cargo build --release
# binary: ./target/release/mcp-parallax
```

## Quick start

Parallax is a stdio MCP server: a client launches the binary and speaks JSON-RPC over its stdin/stdout. Add it to an MCP client (Claude Desktop, Claude Code) by pointing at the built binary and supplying the API key:

```json
{
  "mcpServers": {
    "parallax": {
      "command": "/absolute/path/to/target/release/mcp-parallax",
      "env": { "ANTHROPIC_API_KEY": "sk-ant-..." }
    }
  }
}
```

Restart the client and the catalog appears. Ask the model to settle a checkable claim and the deterministic engine answers:

```text
> use check: "256 = 2 * 128"
{ "verdict": "supported", "engine": "arithmetic",
  "formal_form": "256 == 2 * 128", "engine_result": "true" }
```

Verify the binary independently of any client:

```bash
./target/release/mcp-parallax --version
# => mcp-parallax <version>   (matches Cargo.toml)
```

## Tools

Transport is **stdio**. The six always-on tools (the five correctives and `check`) and the three checkpoint tools are always in the catalog. `grounded_verify`, the memory tools, and `research` appear only when their root or key is configured (see [Configuration](#configuration)).

| Tool | Purpose | Availability |
|---|---|---|
| `verify` | Verify a claim across parallel passes, each applying a distinct critical lens; returns supported/refuted, findings, and a confidence derived from how much the passes agree. It also says how the claim is worded (`testable`, `absolute` or `cannot_fail`), with a `caution` when that limits what the verdict is worth and, for a refuted absolute, an unverified narrower `claim_to_test`. That is one more model call per `verify`, two for a refuted absolute; not yet measured live. | always |
| `unstick` | Returns exactly one concrete next step with a rationale, not a menu or a plan. | always |
| `diverge` | Returns alternative framings of a problem: parallel passes each apply a distinct angle (invert the goal, change the actor, shift the horizon, deny a load-bearing assumption, reframe the problem class); the server labels each framing with its angle and names any angle that did not run. A framing that repeats another angle's is returned once, and the dropped one is listed in `left_out`; ideas passed in `already_have` are kept out too. One extra model call does both comparisons. Each angle first states the obvious framing and then has to differ from it; without `already_have` the result shows it in `common_framing`. Each number in a framing comes with a phrase of your text that holds it, or is marked `unsourced`. | always |
| `decide` | Selects among two to ten supplied options: a pass applies a methodology (weigh / causal / probabilistic) and scores each option, once with the options as listed and once reversed; the server averages each option's two scores, picks the highest and reports the runner-up, the deciding factors, the methodology, a confidence derived from the score margin, how far each score moved between the two orders, and whether the order changed the winner. | always |
| `elicit` | Surfaces the objective a request implies and the preferences that should govern it: returns the assumed objective, the governing preferences (each traced to its signal; revealed and stored preferences outrank stated ones), and the divergence points worth resolving first. Reports when signal is low rather than inventing preferences. With a Voyage key set it also consults stored verified preferences. Surfaces only; it does not block or modify (that is the checkpoint layer). | always |
| `check` | Settle a checkable claim by execution: the model translates to a small formal target (arithmetic or an SMT/constraint system), a deterministic engine decides, and the executed form and raw result are returned for audit. A claim bundling several statements is checked part by part, each part's verdict returned in `parts`. With an optional `goal` ("smallest number of rounds"), `optimum` holds the best value, the assignment that reaches it, and whether that was proved. Unformalizable claims return `not_checkable`. | always |
| `save` | Store a skill, lesson, or fact for future sessions with provenance; external memories are untrusted unless verification is requested. | `VOYAGE_API_KEY` |
| `recall` | Retrieve memories relevant to the current work, ranked by semantic relevance and labeled with trust standing. | `VOYAGE_API_KEY` |
| `forget` | Permanently delete a memory by id. Irreversible. | `VOYAGE_API_KEY` |
| `surface` | Prompt-time memory push: ranks stored memories against the turn's opening prompt and surfaces the few relevant trusted ones as advisory context (verbatim content, id, and trust standing). Pure ranking, no model pass, hard 500 ms budget, fail-open. Each memory surfaces at most once per session. | `VOYAGE_API_KEY` |
| `research` | Run a web query and return a short, cited, per-claim-verified answer: scoped parallel Exa searches, source text from Exa, refute-biased per-claim verification, and a grounding gate that drops unsupported citations. Each page chosen for extraction is screened for text that tries to instruct an AI; flagged pages are still read and are listed in the result. With `VOYAGE_API_KEY` also set, the fetched pages are reranked against the question and only the top 5 / 15 / 35 (quick / standard / deep) are read; a failed rerank reads them all and says why in `stats.rerank_skipped`. Claims from different pages that say the same thing in different words are joined first (one model call), so a fact two sources state can be confirmed; `stats.claims_joined` counts them, and a failed check leaves them apart and says why in `stats.claim_join_skipped`. The claims are then ranked against the question and its sub-questions, and at most 20 / 60 / 140 are verified, with claims that several sources share first; `stats.claims_ranked_out` counts the rest, and a failed ranking verifies every claim and says why in `stats.claim_rerank_skipped`. | `EXA_API_KEY` |
| `grounded_verify` | Verify a claim against verbatim source the caller names (file paths, line ranges, or glob patterns within a configured root): the server reads the exact text. Files whose names mark them as secrets (`.env`, keys, credential files) are refused: an exact path fails the call, a glob leaves them out and lists them under `refused`. Returns supported/refuted; for a computable property of a single source (a line/byte/match count vs a threshold) the server counts over the read bytes and the deterministic engine settles it, returning the executed form (for example `1224 > 1000`); anything broader or compound returns `inconclusive`. Also returns findings, an audit manifest of what was read, and a completeness signal naming omitted evidence. | `GROUNDED_VERIFY_ROOT` |
| `checkpoint_action` | Pre-action gate: evaluate one risk-matched pending action against verified stored constraints; returns `hold` (quoting the conflicting memory) or silence. With the Jev tool-risk check on, it can also add a factual risk note next to the call's result. Fails open; never blocks or modifies the action on its own. | always; called by hooks (off until installed) |
| `checkpoint_batch` | Post-batch screen: detect loops and repeated failures in the recent trajectory; flags the repeated action and count, or silence. Local, no model call. | always; called by hooks (off until installed) |
| `checkpoint_turn` | End-of-turn review: check the turn for contradictions against earlier committed statements and verified decisions; a confirmed contradiction is delivered as forced continuation. One blind review pass, server-assembled verdict. With the Jev turn-review check on, the review is skipped when Jev answers confidently that there is nothing to find, except for an audit share. | always; called by hooks (off until installed) |

The `checkpoint_*` tools are designed to be invoked by the harness's hooks, not by the model itself; calling them directly behaves identically. Install the sensor plane from [`integrations/claude-code/`](integrations/claude-code/README.md) to enable them; the same hooks file also installs the prompt hook that calls `surface`. Every verdict fails open and never rewrites the model's work.

## Configuration

All configuration is environment variables, read once at startup by `Config::from_env`. A present-but-unparseable value is an error, never a silent fallback to the default. Rows are ordered by group: model backends, correctives, memory, research, Jev, `grounded_verify`, checkpoints, runtime and storage, telemetry, and variables no longer used. The model backends, per-call-site routing, the arguments a calling model can set per call, and cost recording are described in [`docs/configuration.md`](docs/configuration.md).

| Variable | Required | Default | Purpose |
|---|---|---|---|
| `ANTHROPIC_API_KEY` | when `PARALLAX_BACKEND=anthropic` (the default) | — | Anthropic API key (empty or unset fails startup when the anthropic backend is selected) |
| `ANTHROPIC_MODEL` | no | `claude-opus-4-8` | Default model id for the anthropic backend |
| `ANTHROPIC_API_BASE` | no | `https://api.anthropic.com` | API endpoint; point the whole client pool, including the per-effort clients, at a test double or a proxy |
| `PARALLAX_BACKEND` | no | `anthropic` | Model backend for every call site: `anthropic` (native Messages), `openai_compat` (Chat Completions — OpenAI, Azure's compat surface, Ollama, vLLM, LM Studio), or `claude_cli` (your own signed-in Claude Code; no API key — see [`docs/configuration.md`](docs/configuration.md#running-on-your-claude-subscription-claude_cli)) |
| `OPENAI_API_KEY` | when `PARALLAX_BACKEND=openai_compat` and the endpoint is the default OpenAI one | — | OpenAI-compatible API key. A custom endpoint may run keyless — Ollama, LM Studio, vLLM leave it unset, and the `Authorization` header is then omitted entirely |
| `OPENAI_MODEL` | when `PARALLAX_BACKEND=openai_compat` | — | Model id on the openai_compat endpoint — model names are provider-specific, so there is no default and startup fails without one |
| `OPENAI_API_BASE` | no | `https://api.openai.com/v1` | OpenAI-compatible API endpoint, `/v1`-suffixed by convention |
| `OPENAI_STRUCTURED_OUTPUT` | no | `auto` | Structured-output ladder for `openai_compat`: `auto` walks `json_schema` → `json_object` → `tool_shim` → `prompt_only`, degrading one rung per capability rejection; a rung name pins exactly that rung |
| `CLAUDE_CLI_PATH` | no | `claude` | The Claude Code CLI the `claude_cli` backend runs: a command on the path, or a full path |
| `CLAUDE_CLI_MODEL` | no | `claude-sonnet-5-5` | Default model on the `claude_cli` backend |
| `CLAUDE_CLI_CONCURRENCY` | no | `4` | Live Claude Code processes allowed at once, server-wide, on the `claude_cli` backend (1–32) |
| `VERIFY_ENSEMBLE_K` | no | `3` | Parallel passes per `verify` and `grounded_verify` (≥ 1) |
| `DIVERGE_ENSEMBLE_K` | no | `5` | Parallel passes per `diverge` (≥ 1), one per lens. Below 5, the last lenses do not run and the result names them in `lenses_not_run` |
| `INPUT_MAX_CHARS` | no | `50000` | Max input length; `VERIFY_MAX_CLAIM_CHARS` honored as a fallback alias |
| `VOYAGE_API_KEY` | no | unset | Presence enables the memory tools and research's page and claim reranking (`rerank-3`); absent, the memory tools are not in the catalog and research reads every fetched page and verifies every claim. With it set, text is sent to Voyage, redacted first (see [Security](#security)) |
| `VOYAGE_MODEL` | no | `voyage-4` | Embedding model (stay within one family — vectors share a space) |
| `MEMORY_RECALL_LIMIT` | no | `5` | Default recall top-k (1–20) |
| `EXA_API_KEY` | no | unset | Presence enables `research` (Exa search and page text); absent, it is not in the catalog |
| `EXA_MAX_AGE_HOURS` | no | `168` | Freshness limit for research page text, in hours: `0` always fetches live, `-1` uses Exa's cache only (-1 to 720) |
| `RESEARCH_CONCURRENCY` | no | `8` | Concurrent extract/verify cap (1–32) |
| `TYPESAFE_API_KEY` | no | unset | With it set, every Jev site is on by default. A blank value counts as unset. Never logged. Removed from the claude_cli child environment. |
| `PARALLAX_JEV_MODE_TURN_REVIEW` | no | unset | `off`, `shadow` or `on`; unset is `on` when `TYPESAFE_API_KEY` is set and a threshold entry and an order check are pinned for the Jev and review models (`jev-1.14.0` with `claude-sonnet-5-5` or `claude-opus-4-8`), else `shadow` with the key, `off` without. `shadow`: Jev answers beside every end-of-turn review, recorded only. `on`: when both Jev answers are below 0.3 and no candidate blocks it, the big-model review is skipped, except for a 10% audit share; a failed drift check stores a revert and the site records only until the key changes. Sends a redacted turn summary, transcript-only statement pairs and the final assistant text. Requires the key. |
| `PARALLAX_JEV_MODE_RESEARCH_CLAIMS` | no | unset | `off`, `shadow` or `on`; unset is `on` when `TYPESAFE_API_KEY` is set and a threshold entry and an order check are pinned for the Jev model, the research verify model, the claim question version and the verify prompt version (none yet), else `shadow` with the key, `off` without. `shadow`: Jev answers beside every verified research claim, recorded only. `on`: Jev answers first (500 ms); a claim every source supports at the pinned threshold skips the verify ensemble and is reported `Unverified` with `settled_by: jev`, except a 10% audit share. Sends the redacted claim and its source excerpts. Requires the key; `on` needs a pinned entry, research injection not `off` and a pinned injection threshold for the Jev model; unset falls back to `shadow` without them. |
| `PARALLAX_JEV_MODE_RESEARCH_INJECTION` | no | unset | `off`, `shadow` or `on`; unset is `on` when `TYPESAFE_API_KEY` is set and the model has a pinned threshold, else `shadow` with the key, `off` without. Jev screens each kept research page for text addressed to an AI. `shadow`: recorded only. `on`: pages at or above the pinned threshold (0.35 on `jev-1.14.0`) carry an advisory warning; no warning does not mean clean. Sends the redacted page URL and capped text. Requires the key; `on` needs a pinned threshold for `PARALLAX_JEV_MODEL`. |
| `PARALLAX_JEV_MODE_TOOL_RISK` | no | unset | `off`, `shadow` or `on`; unset is `on` when `TYPESAFE_API_KEY` is set, else `off`. `shadow`: each pending tool call gets a risk class, recorded only. `on`: the gate waits up to 400 ms for the class (typically 94–159 ms, on every matched call) and, when it is `spend_or_destructive`, or a Bash, Write or Edit call or a tool's own name matched a risk pattern, adds a factual note to Claude's context next to the call's result (`hookSpecificOutput.additionalContext`); the call is never blocked. Sends the redacted Bash command (heredoc bodies dropped), Write and Edit file paths, the `file_path`, `path` and `pattern` values of Read, Grep and Glob, or other tools' names and argument names, to Jev and to the configured model for a label. Requires the key. |
| `PARALLAX_JEV_MODE_TURN_SIGNALS` | no | unset | `off`, `shadow` or `on`; unset is `on` when `TYPESAFE_API_KEY` is set and a threshold and an order check are pinned for at least one question for `PARALLAX_JEV_MODEL` (none yet), else `shadow` with the key, `off` without. `shadow`: at each turn end Jev is asked `pushback_reversal` and `unverified_fact`, one request each, recorded only. `on`: the turn end waits up to 1000 ms; an answer at or above its question's pinned threshold, not cooldown-suppressed, reaches Claude as a Stop hook note naming the signal and its corrective; an unpinned or reverted question is recorded only. Sends the redacted turn activity summary, transcript statement pairs and final assistant text (claims with dates or numbers removed for `unverified_fact`). Requires the key. |
| `PARALLAX_JEV_SEND_USER_TEXT` | no | unset | `true` or `false`; unset is `true`. `true` sends that turn's user text, redacted, to the `pushback_reversal` question only. |
| `PARALLAX_JEV_074_MEASURE` | no | unset | `off`, or unset to measure. While research claims are in `shadow` with the Jev key set, every research run adds label-only verify passes (four votes per claim) and a version 2 claim question until both of 074's confirmation looks are recorded; `off` stops that extra work. Any other value is a startup error. |
| `PARALLAX_JEV_MODEL` | no | unset | Pinned model; `jev-1.14.0` unless set. A `JEV_MODEL` variable is never read. |
| `GROUNDED_VERIFY_ROOT` | no | unset | Presence enables `grounded_verify`; the single root that locators resolve within (canonicalized at startup; reads are confined to it). Absent, the tool is not in the catalog. If the root is inside a folder whose files are refused as secrets (such as `.ssh`), or is a drive root or the home folder, `grounded_verify` is left out of the catalog with the reason logged; every other tool still starts. Set it to `.` to give each session its own folder: each Parallax uses the folder its session was started in. |
| `GROUNDED_VERIFY_MAX_BYTES` | no | `262144` | Total assembled-evidence byte ceiling per `grounded_verify` call |
| `GROUNDED_VERIFY_MAX_LOCATORS` | no | `64` | Maximum locators accepted per `grounded_verify` call |
| `CHECKPOINT_GATE_PATTERNS` | no | empty | Comma-separated substrings extending the pre-action gate's built-in risk patterns; an empty entry (`a,,b`) is an error |
| `DATABASE_PATH` | no | `./data/parallax.db` | SQLite path (sessions, memories, invocation + checkpoint records, call texts) |
| `PARALLAX_RECORD_CONTENT` | no | `on` | `on` or `off`; anything else is a startup error. `on`: the arguments and the result (or error) of every `verify`, `unstick`, `diverge`, `decide`, `elicit`, `grounded_verify`, `check` and `research` call are kept in the `invocation_texts` table of `DATABASE_PATH`, redacted first and cut at 64,000 characters each, so an answer can be checked later. Rows older than 30 days are deleted when the server starts. The text is never exported to telemetry, sent to another service or logged. Redaction is pattern matching, not a guarantee. `off`: no new text is written; rows already kept stay until they expire. |
| `LOG_LEVEL` | no | `info` | `error\|warn\|info\|debug\|trace` |
| `REQUEST_TIMEOUT_MS` | no | `120000` | Per-request timeout (ms). Long enough that a model which reasons before answering on a large output budget is not cut off by the timeout |
| `MAX_RETRIES` | no | `3` | Maximum API retry attempts |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | no | unset | Presence enables OTLP telemetry export (traces + metrics, GenAI semantic conventions); the standard `OTEL_*` family is honored. Schemeless endpoints default to `https` — use an explicit `http://localhost:4318` for local collectors. Exported data is record metadata only (tool, model, tokens, cost, latency, outcome) — never input text, memory/transcript content, or credentials |
| `OTEL_SDK_DISABLED` | no | unset | `true` (case-insensitive) force-disables telemetry regardless of endpoint |
| `BRAVE_API_KEY` | no | unset | No longer used: research runs on Exa. Set while `EXA_API_KEY` is unset, it stops startup with an error naming both; with `EXA_API_KEY` set it is ignored, so other tools can share it |
| `FETCH_TIMEOUT_MS` | no | unset | No longer used: Parallax does not fetch pages. Set, it stops startup with an error naming it |
| `FETCH_ALLOW_PRIVATE` | no | unset | No longer used: Parallax does not fetch pages. Set, it stops startup with an error naming it |

## Jev and TypeSafe

Jev is a fast typed-answer model from TypeSafe (the tool-risk check typically gets its answer in 94–159 ms). Parallax uses it as a cheap judgment tier beside the big model: it answers narrow yes/no or multiple-choice questions, and Parallax's code decides what to do with the answers. Every request is redacted first, and stored memories are never sent.

With `TYPESAFE_API_KEY` set, each Jev check runs at its highest allowed mode unless its `PARALLAX_JEV_MODE_*` variable is set to `off` (see [Configuration](#configuration) for what each sends):

| Check | What it does when on |
|---|---|
| Tool risk | Classifies each pending tool call and adds a factual note to risky ones; never blocks |
| Turn review | Skips the end-of-turn big-model review when Jev is confident there is nothing to find, except for a 10% audit share |
| Research injection | Warns on research pages that address instructions to an AI; no warning does not mean clean |
| Research claims | Records Jev's answer beside each verified claim (recorded only) |
| Turn signals | Records whether a turn reversed under pushback or stated an unverified fact (recorded only) |

TypeSafe's terms: no training on inputs; retention as long as reasonably necessary; telemetry processed without restriction; some data kept indefinitely; zero retention for enterprise only.

## Architecture

Four layers, split by whether the model can ask for the help:

1. **Cognitive correctives**: the *what*; invoked when the model can self-diagnose (`verify`, `unstick`, `diverge`, `decide`, `elicit`).
2. **Watchdog**: the *when*; fires correctives the model can't self-diagnose to call. Re-grounded for MCP as the **checkpoint layer**, with harness hooks as the sensor plane (see the 2026-06-12 amendment in [`docs/design/WATCHDOG_LAYER.md`](docs/design/WATCHDOG_LAYER.md)).
3. **Memory / experience**: verified-before-stored skills, lessons, world-state, recalled by semantic relevance.
4. **Deterministic / symbolic**: anything checkable is settled by a solver, not a probabilistic judge.

Every tool declares an output JSON Schema and the model is constrained to it where the backend allows (native structured outputs on `anthropic`, `--json-schema` on `claude_cli`, a ladder from strict schema down to prompt-only on `openai_compat`); every reply is parsed and validated against the schema and fails loudly on a mismatch, and a local validator enforces the numeric and length limits the provider grammar drops. External dependencies (model client, Jev classifier, storage, embedder, reranker, search, source reader, clock, trajectory reader, CLI runner) sit behind mockable traits, so the whole server tests without network or disk. The [master design](docs/design/NEW_SERVER_DESIGN.md) indexes the full corpus and the per-layer deep-dives.

## Development

```bash
cargo build                                              # debug build
cargo test --all-features --tests                        # all tests
cargo fmt --all -- --check                               # formatting
cargo clippy --all-features --all-targets -- -D warnings # lint (gating)
cargo cov --summary-only                                 # coverage gate (90% line floor)
```

CI runs format, clippy, the test suite and the coverage gate on Linux, clippy and the tests on Windows, and a `cargo check` on the minimum Rust version (1.94); `cargo audit` runs on pushes and pull requests to main and weekly. The conventions are compiler-enforced: `#![forbid(unsafe_code)]`, no `unwrap`/`expect` in production paths (denied via `clippy::unwrap_used`/`expect_used`), and structured `tracing` to **stderr only**. stdout is the MCP JSON-RPC channel, so a stray `println!` corrupts the protocol (also denied).

## Contributing

Issues and pull requests are welcome. See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the gate to run before each commit and the pull request process.

## Security

Parallax handles credentials and, when enabled, reaches the network, so treat it accordingly:

- **No code execution.** The deterministic layer evaluates formal targets with an exact in-process arithmetic evaluator (parsed by `evalexpr`) and an in-process Z3; sandboxed code execution is deliberately deferred and off.
- **Network egress is gated and off by default.** Research egress happens only with `EXA_API_KEY` set, and goes only to Exa: Parallax requests no source page itself. Telemetry egress happens only when an `OTEL_*` endpoint is set. Jev egress happens only with `TYPESAFE_API_KEY` set; with it set, every Jev check is on by default and sends redacted turn summaries, statement pairs, final text, the turn's user text, research claims and pages, and tool-call projections to TypeSafe; set a check to `off` (or `PARALLAX_JEV_SEND_USER_TEXT=false`) to stop it.
- **Text sent to Voyage.** Voyage egress happens only with `VOYAGE_API_KEY` set. Parallax then sends Voyage the text of each memory you save, `recall` queries, the task text of `elicit` calls, and, for `research`, the question, its sub-questions, and text taken from the fetched pages, including the claims drawn from them. With the checkpoint hooks installed it also sends the start of each prompt (up to 2,000 characters), the input of `Bash`, `Write` and `Edit` calls that match a risk pattern (for a write, that includes the file content), the final message of a reviewed turn, and each lesson captured from one. Every text is redacted first: the values of environment variables with secret-shaped names, passwords, tokens and keys in common forms, and long random-looking strings are replaced with `[REDACTED]`. This is pattern matching, so a secret in an unusual form can still get through. The memory stored on your disk keeps its original text. Unset `VOYAGE_API_KEY` to send nothing.
- **The checkpoint layer reads transcript files** (bounded tail reads) and is off until you install the hooks. It is fail-open and never blocks an action on error or timeout. It reads Claude Code transcripts and pi session files (the active branch only); a result that failed open says why in `fail_reason`.
- **Call text is kept locally by default.** Each reasoning call's arguments and result are stored, redacted, in `DATABASE_PATH` for 30 days; `PARALLAX_RECORD_CONTENT=off` stops it. See [`SECURITY.md`](SECURITY.md).
- **Secrets** are supplied via environment only and are never written to records or exported telemetry.
- Report security issues via a private advisory on the [repository](https://github.com/quanticsoul4772/mcp-parallax).
- See [`SECURITY.md`](SECURITY.md) for the security policy.

## License

[MIT](LICENSE)

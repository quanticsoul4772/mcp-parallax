# Configuration

Every environment variable except the `PARALLAX_MODEL_*` and `PARALLAX_EFFORT_*` routing namespaces, which this page covers, is in the [README's configuration table](../README.md#configuration) with its default and purpose. This page covers how the model backends behave, per-call-site routing, the arguments a calling model can set per call, and cost recording.

## Model backend (BYOM)

`PARALLAX_BACKEND` selects the wire format for **every** model call; the tool
catalog, schemas, verdict semantics and per-call-site routing are identical on
every backend. Switching providers is a config change — no call-site edits.

- **Structured output** (`openai_compat`): the sanitized mode schema is the
  single source of truth on all four ladder rungs — `json_schema` mode,
  `json_object` mode with the schema in the prompt, a forced single-function
  tool call, and prompt-only. `auto` degrades one rung per capability
  rejection; every schema parse still fails loudly (`ValidationFailure`),
  never silently accepted.
- **Outcome taxonomy**: identical across backends, except `usage_limit`, which only `claude_cli` reports — truncation bills as
  `Truncation` (`stop_reason: max_tokens` / `finish_reason: length`), refusals
  as `Refusal`, and any unexplained signal or empty body as an out-of-contract
  `Client` error. A wrong answer is never mistaken for a truncated one.
- **Token accounting**: `usage` maps onto every call's metered record; a
  provider that omits usage records zeros **and** logs a warning per call, so a
  mispriced record is never silent. Pricing for non-Anthropic model ids is
  unknown — cost figures stay flagged as estimated.
- **Effort**: `PARALLAX_EFFORT_*` and the per-call `effort` argument are a
  documented no-op on `openai_compat` — the level is dropped at the wire with
  a logged notice, never silently mistranslated.
- **Credentials** stay in environment variables only, never in tool arguments.
  `OPENAI_API_KEY` is required only for the default OpenAI endpoint; a custom
  endpoint may run keyless, and the `Authorization` header is then omitted.

## Running on your Claude subscription (`claude_cli`)

`PARALLAX_BACKEND=claude_cli` sends every model call through the Claude Code
CLI already installed and signed in on your machine, so Parallax runs on your
Claude subscription instead of API credit. No `ANTHROPIC_API_KEY` is needed.

- **Your login, your use.** Parallax runs the operator's own `claude` and never
  reads, stores or passes credentials; signing in stays in Claude Code. The
  backend is off by default.
- **Isolated calls.** Each call runs `claude -p` with no MCP servers (so it
  cannot call Parallax back), no tools, `--safe-mode` (no CLAUDE.md, hooks,
  skills or plugins), memory files disabled, a fresh private working folder,
  and API-billing variables removed from its environment.
- **Settings.** `CLAUDE_CLI_PATH` (default `claude`; the native executable, not
  a `.cmd` launcher), `CLAUDE_CLI_MODEL` (default `claude-sonnet-5-5`; research
  extraction defaults to `claude-haiku-5-5`), `CLAUDE_CLI_CONCURRENCY` (default
  4 processes at once). `PARALLAX_MODEL_*` and `PARALLAX_EFFORT_*` still apply.
- **Limits and cost.** Calls count against your subscription's usage limits. A
  reached limit is reported as `usage_limit` and not retried. Records carry the
  CLI's API-price estimate with `cost_basis = cli_estimate`, never a charge.

## Per-call-site routing: `PARALLAX_MODEL_*` and `PARALLAX_EFFORT_*`

The server asks a model for a schema-constrained answer in twelve named places. Each is independently routable to a model and to a provider reasoning-effort level, over two parallel namespaces. Both are **off by default**: with neither set, every site uses the selected backend's default model — `ANTHROPIC_MODEL` on `anthropic`, `OPENAI_MODEL` on `openai_compat`, `CLAUDE_CLI_MODEL` on `claude_cli` (where research extraction defaults to `claude-haiku-5-5`), as the startup table's `source=` field reports — and the request carries no `effort` field at all, byte-identical to a server without the feature.

Resolution is **most-specific-first and independent per namespace**: the call site's own variable, else its tier's, else the default. A site can take its model from a tier and its effort from its own variable.

| Suffix | Call site | Tier |
|---|---|---|
| `VERIFY` `UNSTICK` `DIVERGE` `DECIDE` `ELICIT` `GROUNDED_VERIFY` | the correctives | `JUDGMENT` |
| `CHECK_TRANSLATE` | claim → formal target | `JUDGMENT` |
| `RESEARCH_SCOPE` `RESEARCH_VERIFY` `RESEARCH_SYNTHESIZE` | research phases 1, 4, 5 | `JUDGMENT` |
| `RESEARCH_EXTRACT` | research phase 3 — the one site whose volume scales with sources fetched | `BULK` |
| `CHECKPOINT_REVIEW` | end-of-turn review hop | `JUDGMENT` |

```sh
PARALLAX_MODEL_BULK=claude-haiku-4-5      # every bulk site
PARALLAX_MODEL_VERIFY=claude-opus-4-8     # one site, overriding its tier
PARALLAX_EFFORT_JUDGMENT=high             # every judgment site
PARALLAX_EFFORT_RESEARCH_SCOPE=low        # one site, overriding its tier
```

Effort levels are `low`, `medium`, `high`, `max`, `xhigh`. An unrecognized suffix or an unparseable level is a **startup error naming the variable** — a setting that silently does nothing would leave you believing a call site changed when it did not.

**Effort support varies by model family, and the pairing is not checked at startup.** `claude-haiku-4-5` rejects the parameter, and it is also the natural choice for `PARALLAX_MODEL_BULK` — so `PARALLAX_MODEL_BULK=claude-haiku-4-5` with `PARALLAX_EFFORT_BULK` set will fail every extraction call in a research run. The server does not carry a capability table (it would go stale in the direction that refuses a configuration which would have worked); instead the provider's rejection is surfaced with the model, the level, and both remedies named. The startup routing table prints the resolved model, effort, and the endpoint the active backend will call for all twelve sites — `source=` names the setting that supplied the model, `endpoint=` names where traffic goes, so a keyless local run (Ollama behind `OPENAI_MODEL`) is self-describing rather than vendor-suggestive.

## Caller-facing arguments: what the model can set per call

The environment namespaces above set the **defaults**. A calling model can override the per-task ones on a single invocation, with no file edited and no restart:

| Argument | Tools | Rule |
|---|---|---|
| `effort` | `verify` `unstick` `diverge` `decide` `elicit` `grounded_verify` `check` | Any level, case-insensitive (`"Medium"` works; the schema shows the lowercase canonical spellings); unknown values are rejected by name |
| `passes` | `verify` `diverge` `grounded_verify` | **Lowering only** — above the configured count is an error naming the ceiling |
| `constraints.concurrency` | `research` | **Lowering only** — above the ceiling is reduced to it, and the run proceeds |
| `limit` | `recall` | Any value in range |
| `depth`, `constraints.*` | `research` | Any value in range |

Omit them all and outbound requests are byte-identical to a server without the feature.

**Why these and not others.** A setting is the operator's when it sets the terms the account is billed on or governs resources beyond the call — which model runs a call site or the egress rate. It is the caller's when it is a judgment about *this task*: how much reasoning a question warrants, how many passes a claim deserves. Anything that multiplies the number of model calls is lowering-only, because a raise buys work you did not authorize.

**What you give up.** Spend is no longer fully predictable from configuration — a caller can raise effort on one call. `invocation_records.effort` records the override (NULL means none was supplied), so an unexpected cost stays attributable:

```sql
SELECT tool, model, effort, cost_usd FROM invocation_records ORDER BY cost_usd DESC LIMIT 20;
```

## Cost recording

Every invocation is recorded in SQLite (tool, model, tokens, cost, latency, outcome). The console line carries the same facts plus `cost.estimated`: `false` means the figure is priced from the catalog, `true` that it is the conservative Opus-tier fallback for an unknown model id (local models such as Ollama's hit this fallback — their real spend is $0.00, the figure is an over-estimate, and tokens are the resource actually consumed). When an OTLP endpoint is set, spans and metrics are derived from the same records (the flag exports as `parallax.cost_estimated`), so the surfaces cannot disagree; telemetry failures never affect the server. Research records carry summed model tokens. Three costs sit outside the token totals: Voyage reranking is billed per token and included in `cost_usd`; each run's Exa cost is recorded separately as `search_cost_usd`, only when every Exa call reported a cost; and Jev requests are recorded separately as `jev_cost_usd` (empty when none was made).

## Remote (HTTP) transport

`PARALLAX_TRANSPORT=http` serves MCP over Streamable HTTP at `/mcp`, so a claude.ai custom connector can reach the server through a tunnel. stdio stays the default; with PARALLAX_TRANSPORT unset and no PARALLAX_HTTP_* variable set, the stdio server behaves as before. A present but invalid PARALLAX_HTTP_* value stops startup under either transport. The decisions behind this section, with their Parallax scores, are in [`docs/decisions/http-transport.md`](decisions/http-transport.md).

### Variables

| Variable | Default | Rule |
|---|---|---|
| `PARALLAX_TRANSPORT` | `stdio` | `stdio` or `http`; any other value stops startup |
| `PARALLAX_HTTP_BIND` | `127.0.0.1:8787` | Listen address; a non-loopback address stops startup |
| `PARALLAX_HTTP_TOKEN` | none | Required for `http`; at least 32 characters; never logged |
| `PARALLAX_HTTP_ALLOWED_HOSTS` | none | Comma-separated `Host` values allowed besides `localhost`, `127.0.0.1` and `::1`; an empty entry stops startup |

### Running it

The token is kept in a file outside the repository and read into the process environment:

```powershell
$env:PARALLAX_TRANSPORT = "http"
$env:PARALLAX_HTTP_TOKEN = Get-Content "$env:USERPROFILE\.parallax-http\token" -Raw
$env:PARALLAX_HTTP_ALLOWED_HOSTS = "parallax.example.com"
$env:DATABASE_PATH = "$env:USERPROFILE\.parallax-http\parallax.db"
.\target\release\mcp-parallax.exe
```

`GROUNDED_VERIFY_ROOT` and `VOYAGE_API_KEY` are left unset for this process.

### Access control

- Every request to `/mcp` and the paths under it must carry the token, as `Authorization: Bearer <token>` or as `x-api-key: <token>`. A claude.ai custom connector does not send a custom `Authorization` header when it reconnects, so the connector uses `x-api-key`. When a Bearer token is present it is the one checked. The token is compared in constant time (a token of a different length is rejected before the comparison). A missing or wrong token gets `401` with no `WWW-Authenticate` header, because Claude reads a `WWW-Authenticate` `resource_metadata` header as the start of an OAuth sign-in. Any other path answers `404` without a token, so claude.ai's sign-in discovery finds no OAuth setup.
- Each request is logged to stderr as one line with its method, path and status, and whether `Authorization`, `x-api-key` and `mcp-session-id` headers came. No header value is logged.
- rmcp passes every request header, including the one carrying the token, to each tool call. Tool handlers must not log request headers.
- A Cloudflare rule blocks requests to the hostname from outside `160.79.104.0/21`, the range Anthropic's connector traffic comes from. That range is shared by every claude.ai user, so the token is what limits callers to one connector.
- The server binds only to a loopback address, so it is reachable only through the local tunnel.
- rmcp's `Host` check stays on: `localhost`, `127.0.0.1`, `::1` and each `PARALLAX_HTTP_ALLOWED_HOSTS` entry are accepted; any other `Host` gets `403`.
- Each HTTP session gets its own session id and lists and dispatches six tools only: `verify`, `check`, `decide`, `unstick`, `diverge` and `elicit`. These read no local files. A call to any other tool name is refused.
- The HTTP instance uses its own `DATABASE_PATH`, an absolute path in its own folder, so its tools cannot read, add to or delete the stdio instance's memories or records.
- `grounded_verify` is off for the HTTP instance (`GROUNDED_VERIFY_ROOT` unset).
- On the `claude_cli` backend, `PARALLAX_HTTP_TOKEN` is removed from the environment of every `claude -p` child.

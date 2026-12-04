# HTTP transport decisions

The HTTP instance is a second way to run mcp-parallax: Streamable HTTP on a loopback address, published to claude.ai as a
custom connector through a Cloudflare Tunnel. Each decision ran through parallax `decide`, then `verify` on the pick.
`decide` scores come from one pass; an identical call can give different scores.

## D1: transport

**Question.** "How should the Rust MCP server mcp-parallax (rmcp 3.11.0, currently stdio only) be made reachable as a
claude.ai custom connector over Streamable HTTP?"

**Context.** "rmcp 3.11.0 has a transport-streamable-http-server feature with StreamableHttpService::new(factory, session
manager, config); its config defaults to SSE keep-alive 15 s, json_response false, and loopback-only allowed hosts. The
server type Parallax derives Clone. stdio must stay the default with unchanged behavior. Requests arrive through a
Cloudflare Tunnel, which ends a proxied request that sends nothing for 100 s with a 524."

**Options.**
- (a) Native rmcp Streamable HTTP inside parallax, selected by an environment variable, stdio unchanged.
- (b) A separate stdio-to-HTTP bridge process that wraps the existing binary.

**Decide.** (a) 83, (b) 49; lead 34 points; confidence 0.67; method weigh.

**Verify.** Claim: "Adding rmcp 3.11.0's Streamable HTTP server to mcp-parallax behind an environment variable that
defaults to stdio leaves the stdio code path and its behavior unchanged when the variable is unset, and serves MCP over
HTTP in one process when it is set to http." Context: the decide context plus "main.rs serves with server.serve(stdio())
after config, storage, client and server construction; the http branch would replace only that serve call."
Supported; confidence 0.67; 3 passes. Findings:
- With the variable unset, the same `server.serve(stdio())` runs after the same construction.
- `Parallax` derives `Clone`, so it can back the per-session factory.
- The 15 s keep-alive is inside Cloudflare's 100 s idle limit.
- The default allowed hosts are loopback-only, so the public hostname must be allowed (D5).

**Pick.** (a).

**Conditions.** `PARALLAX_TRANSPORT` defaults to `stdio`; the `http` branch replaces only the serve call.

## D2: access control

**Question.** "How should access to mcp-parallax's public Streamable HTTP endpoint (reached through a Cloudflare Tunnel)
be controlled so only its owner's claude.ai connector can call it?"

**Context.** "claude.ai custom connectors accept fixed request headers (Authorization, x-api-key, x-auth-token) when 'No
sign in' is chosen. Anthropic's outbound connector traffic comes from 160.79.104.0/21 for every claude.ai user, not only
this owner. Tool calls from claude.ai can be steered by web content in a chat. A 401 carrying WWW-Authenticate
resource_metadata makes Claude start an OAuth sign-in."

**Options.**
- (a) A bearer token in the Authorization header, checked by parallax in constant time, plus a Cloudflare rule allowing
  only 160.79.104.0/21.
- (b) The Cloudflare IP rule only.
- (c) OAuth 2.1 with an authorization server.

**Decide.** (a) 83, (c) 58, (b) 8; lead 25 points; confidence 0.625; method weigh.

**Verify.** Claim: "With a 64-hex-character random bearer token checked by parallax in constant time on every /mcp
request, plus a Cloudflare rule blocking requests to the hostname from outside 160.79.104.0/21, only a client holding the
token and sending from Anthropic's connector range can reach parallax's tools, and a missing or wrong token gets 401
without WWW-Authenticate resource_metadata." Context: the decide context.
Supported; confidence 0.67; 3 passes. Findings:
- The IP range is shared by every claude.ai user; the token is what restricts access to one client.
- The claim holds only if the origin is reachable solely through Cloudflare.
- Web content in a chat can still steer the owner's token-holding connector into tool calls.
- Requests from outside the range are blocked by Cloudflare (403) before reaching parallax.

**Pick.** (a).

**Conditions.** `PARALLAX_HTTP_BIND` refuses non-loopback addresses. The 401 carries no `WWW-Authenticate`
`resource_metadata`. The token is at least 32 characters and never logged.

**Amendment (2026-12-04, Stage D).** Live testing contradicted two assumptions. (1) At Continue, claude.ai's sign-in
detection requests `/mcp` and three `/.well-known/oauth-*` paths without credentials; a 401 on all four made it report
"Couldn't reach parallax". The token check now covers only `/mcp` and the paths under it; other paths answer 404
(decide: 404-off-/mcp 82, open initialize 52, ask support 30, stop 8). (2) With the connector added using a custom
`Authorization` header, claude.ai's reconnects carried no `Authorization` header (request log: `has_auth=false`, 401).
The token is now also accepted as `x-api-key`; a Bearer token, when present, is the one checked (decide: keep and
document 82, accept either 58, leave 38). The context's statement that connectors accept a fixed `Authorization` header
does not hold for reconnects.

## D3: grounded_verify on the HTTP instance

**Question.** "Should mcp-parallax's HTTP instance, reachable from claude.ai chats, expose grounded_verify, a tool that
reads files under GROUNDED_VERIFY_ROOT on the owner's PC (refusing files named as secrets)?"

**Context.** "Tool calls from claude.ai can be steered by web content in a chat. grounded_verify is enabled only when
GROUNDED_VERIFY_ROOT is set; unset, it is absent from the catalog. File contents read by the tool go back into the
claude.ai chat. The owner's stdio setup has its own root."

**Options.**
- (a) Off: GROUNDED_VERIFY_ROOT unset for the HTTP process.
- (b) A dedicated folder used only for remote checks.
- (c) The same root as the stdio setup.

**Decide.** (a) 82, (b) 64, (c) 18; lead 18 points; confidence 0.59; method causal.

**Verify.** Claim: "If GROUNDED_VERIFY_ROOT is unset in the HTTP process's environment, mcp-parallax's HTTP instance does
not list grounded_verify and has no file-read path through it, so a claude.ai chat cannot make it read local files."
Context: "grounded_verify's dependencies are None without GROUNDED_VERIFY_ROOT; the tool is then absent from the catalog
and no file-read path exists (008 FR-001). The HTTP process gets its environment from its own launcher, not from the
stdio setup."
Supported; confidence 1; 3 passes. Finding: the conclusion holds only if grounded_verify is the server's only file-read
path. The checkpoint tools are a second one (see D7).

**Pick.** (a).

**Conditions.** The HTTP launcher leaves `GROUNDED_VERIFY_ROOT` unset. D7 removes the checkpoint tools' file reads.

## D4: database for the HTTP instance

**Question.** "Which SQLite database should mcp-parallax's HTTP instance (reachable from claude.ai chats) use?"

**Context.** "The database holds invocation records, sessions and, when VOYAGE_API_KEY is set, memories that
save/recall/forget act on; forget deletes permanently. Tool calls from claude.ai can be steered by web content in a chat.
The owner's stdio instance uses its own DATABASE_PATH. SQLite allows several processes on one file with locking."

**Options.**
- (a) Its own DATABASE_PATH, separate from the stdio instance.
- (b) The same database as the stdio instance.

**Decide.** (a) 85, (b) 30; lead 55 points; confidence 0.775; method causal.

**Verify 1.** Claim: "If mcp-parallax's HTTP instance runs with a DATABASE_PATH different from the stdio instance's, no
tool call made through the HTTP instance can read, add to or delete the stdio instance's memories, sessions or invocation
records." Context: the decide context plus "Each process opens only the SQLite file at its own DATABASE_PATH; no tool
takes a database path as an argument."
Refuted; confidence 1; 3 passes. Findings: two different path strings can open one file (Windows paths are
case-insensitive; relative paths resolve against each process's working directory; symlinks, junctions, hard links, 8.3
names and mapped drives alias paths). Isolation needs the paths to resolve to different physical files.

**Verify 2.** Claim: "If mcp-parallax's HTTP instance runs with DATABASE_PATH set to an absolute path in its own folder
(%USERPROFILE%\.parallax-http\parallax.db) that resolves to a different physical file than the stdio instance's database,
no tool call made through the HTTP instance can read, add to or delete the stdio instance's memories, sessions or
invocation records." Context: as verify 1.
Supported; confidence 1; 3 passes. Findings: each process opens only its own file and no tool takes a database path, so
the HTTP instance's tools reach only its own file; SQLite sidecar files are named after each database's own path.

**Pick.** (a), with `DATABASE_PATH` set to `%USERPROFILE%\.parallax-http\parallax.db`.

**Conditions.** The launcher sets an absolute path in that folder. The premise "no tool takes a database path as an
argument" was given as context and not confirmed from the code.

## D5: Host check

**Question.** "How should mcp-parallax's HTTP instance handle rmcp's Host header check when requests arrive through a
Cloudflare Tunnel with a public hostname?"

**Context.** "rmcp 3.11.0's StreamableHttpServerConfig allows only localhost, 127.0.0.1 and ::1 by default and answers
other Host values with 403; with_allowed_hosts replaces the list rather than adding to it, and disable_allowed_hosts
clears it, turning the check off. The server binds only to a loopback address. The check guards against DNS rebinding."

**Options.**
- (a) Keep the check; set the allowed list to the three loopback names plus the public hostname.
- (b) Disable the check.

**Decide.** (a) 87, (b) 28; lead 59 points; confidence 0.795; method weigh.

**Verify.** Claim: "With rmcp 3.11.0's allowed hosts set to localhost, 127.0.0.1, ::1 and the public hostname, the HTTP
instance accepts requests whose Host header is one of those names, including requests arriving through a Cloudflare
Tunnel that forwards the public hostname as Host, and answers any other Host value with 403." Context: the decide context.
Supported; confidence 1; 3 passes. Findings: cloudflared forwards the visitor's Host by default unless `httpHostHeader`
overrides it; Host values that carry a port (`127.0.0.1:8787`, `[::1]:port`) were not confirmed and are covered by the
integration test and smoke script.

**Pick.** (a).

**Conditions.** `with_allowed_hosts` replaces rmcp's list (`tower.rs:355-359`), so the code passes `localhost`,
`127.0.0.1`, `::1` and each `PARALLAX_HTTP_ALLOWED_HOSTS` entry together.

## D6: session ID per HTTP session

**Question.** "In mcp-parallax's HTTP mode, where rmcp's StreamableHttpService calls a factory once per MCP session, what
session ID should each session's Parallax instance carry?"

**Context.** "Parallax holds session_id: String, documented as a per-process UUID (one stdio connection per process). It
is written to every invocation record and used by telemetry and checkpoint records; GROUNDED_VERIFY_ROOT='.' gives each
session its own folder (grounded_verify is off on the HTTP instance per D3). Parallax derives Clone; a clone keeps the
same session_id. The process is long-lived (started at logon) and serves many claude.ai sessions."

**Options.**
- (a) Clone one Parallax; every HTTP session shares the process's session ID.
- (b) Each HTTP session gets a fresh UUID: the factory clones Parallax and replaces session_id.

**Decide.** (b) 88, (a) 25; lead 63 points; confidence 0.815; method causal.

**Code facts checked before verify.** `session_id` is generated in memory with `Uuid::new_v4()` when `Parallax` is built
(`src/server.rs:400`); no code inserts into a sessions table or declares a foreign key to one. Shared components are held
in `Arc`.

**Verify.** Claim: "A factory that clones one Parallax and sets a fresh UUID session_id for each HTTP session gives each
claude.ai MCP session its own session ID on its invocation, telemetry and checkpoint records, while shared components
(client pool, storage, the per-process TypeSafe client) stay shared, and nothing else changes." Context: the decide
context plus the code facts above.
Supported; confidence 1; 3 passes. Finding: the doc comment calling `session_id` a per-process UUID becomes out of date.

**Pick.** (b).

**Conditions.** The `session_id` doc comment is updated.

## D7: tools exposed by the HTTP instance

**Code facts checked before decide.** `checkpoint_action`, `checkpoint_batch` and `checkpoint_turn` take a caller-supplied
`transcript_path` (`src/checkpoint/contract.rs:19,35,46`). `FsTrajectoryReader` canonicalizes the path, requires a regular
`.jsonl` file whose contents match the caller-supplied `session_id`, and reads a bounded tail; it applies no folder
restriction (`src/traits/trajectory.rs:45-77`).

**Question.** "Which tools should mcp-parallax's HTTP instance, reachable from claude.ai chats, expose?"

**Context.** "Tool calls from claude.ai can be steered by web content in a chat. checkpoint_action, checkpoint_batch and
checkpoint_turn are always in the catalog; each takes a caller-supplied transcript_path and reads the tail of any .jsonl
file on the PC whose contents match a caller-supplied session_id, with no folder restriction; checkpoint_turn sends that
tail to a model. The memory tools (save/recall/forget/surface) appear only with VOYAGE_API_KEY, research only with
EXA_API_KEY, and the Jev features only with TYPESAFE_API_KEY. verify, check, decide, unstick, diverge and elicit read no
local files. grounded_verify is off on the HTTP instance (D3)."

**Options.**
- (a) Leave the catalog as the code builds it from the HTTP process's environment.
- (b) The HTTP launcher leaves VOYAGE_API_KEY, EXA_API_KEY and TYPESAFE_API_KEY unset; the checkpoint tools stay listed.
- (c) Unset those keys and, in HTTP mode, leave the checkpoint tools out of the catalog in code.
- (d) In HTTP mode, expose only a fixed list: verify, check, decide, unstick, diverge, elicit.

**Decide.** (d) 90, (c) 76, (b) 35, (a) 12; lead 14 points; confidence 0.57; method causal.

**Verify.** Claim: "If mcp-parallax's HTTP mode lists and dispatches only verify, check, decide, unstick, diverge and
elicit, refusing any other tool name, then a claude.ai chat connected to it cannot make it read local files, and with
VOYAGE_API_KEY unset for that process, elicit recalls no stored memories." Context: the decide context plus "elicit
recalls trusted stored preferences only when memory is configured (VOYAGE_API_KEY)."
Supported; confidence 1; 3 passes. Finding: the claim covers tools only and assumes the server exposes no resources or
prompts that read files.

**Pick.** (d).

**Conditions.** HTTP mode lists and dispatches only the six tools and refuses any other name. The launcher leaves
`VOYAGE_API_KEY` unset. Whether the server exposes MCP resources or prompts is checked during the build.

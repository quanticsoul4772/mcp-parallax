# Quickstart: Jev tool-risk note

## Setup

1. Merge 070, rebuild the release binary, restart the Claude Code session.
2. With `TYPESAFE_API_KEY` set, tool risk defaults to `on`. An explicit `PARALLAX_JEV_MODE_TOOL_RISK` in the Parallax entry's `env` overrides it: remove that key or set it to `on` (backup first; only that key changes).
3. The startup log names the tool-risk site as on.

## Live check (SC-002)

1. Trigger one call Jev classifies `spend_or_destructive` (for example a Bash command that deletes a scratch file under the session's temp folder) and one read-only call (for example listing a folder).
2. The first call's result carries the note next to it in Claude's context; the second carries none.
3. Read-only query on the live database: both `jev_records` rows exist with site `tool_risk` and mode `on`; only the first has `applied = 1`.

## Load check (SC-001)

1. Run at least 50 gated calls that reach Jev, including calls in parallel.
2. Read-only query: from `checkpoint_records` (boundary `action`) for those calls, p99 `latency_ms` is at most 500.

# Data Model: Jev tool-risk note

No database schema change.

## HookPermissionOutput (`src/checkpoint/contract.rs`)

Serialized as `hookSpecificOutput` on the `checkpoint_action` result.

| Field | Today | After 070 |
|---|---|---|
| `hookEventName` | always `PreToolUse` | unchanged |
| `permissionDecision` | always `ask` (hold) | optional: `ask` on a hold, absent on a note-only result |
| `permissionDecisionReason` | the hold reason | optional: present with `permissionDecision` |
| `additionalContext` | — | optional: the note text (FR-003 or FR-010) |

The object is present when the call is held, or when a note is sent, or both. Absent otherwise.

## CheckpointResult

- `verdict`: unchanged (`silence` or `hold` at the gate; the gate never flags).
- `message`: unchanged (the hold message, or null on silence). The note is not copied here.
- `hook_specific_output`: as above.

## JevRecord (tool-risk site, `jev_records`)

- `mode`: `on` when the site is on.
- `applied`: `true` only when the note was sent for this call (Jev answer, or a risk-pattern note on a Bash, Write or Edit call or a tool's own name); `false` otherwise.
- `outcome`, `error_class`, `latency_ms`, `cost_usd`, `label_json`: unchanged meaning. A risk-pattern row stays `excluded` with `error_class` `risk_pattern`, and is `applied` when its note was sent.

## Telemetry span `parallax.jev.tool_risk`

- `parallax.jev.critical_path_ms`: the time the gate waited for Jev (0 in shadow, and 0 for code-settled calls).
- `parallax.jev.applied` (new, boolean): equals the row's `applied`.

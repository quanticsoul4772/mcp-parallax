# Contract: `checkpoint_action` result (070)

Fields not shown (`signals`, `suppressed`, `fail_open`, `latency_ms`) are unchanged.

## Silence (no note)

```json
{ "verdict": "silence", "message": null }
```

No `hookSpecificOutput`, no `decision`, no `reason`.

## Note only (Jev answer `spend_or_destructive`)

```json
{
  "verdict": "silence",
  "message": null,
  "hookSpecificOutput": {
    "hookEventName": "PreToolUse",
    "additionalContext": "Parallax tool-risk check: Jev classified this Bash call as spend_or_destructive (probability 0.87). Calls in this class can spend money or delete or overwrite data."
  }
}
```

No `permissionDecision`: the call goes through the normal permission flow.

## Note only (risk-pattern call)

```json
{
  "verdict": "silence",
  "message": null,
  "hookSpecificOutput": {
    "hookEventName": "PreToolUse",
    "additionalContext": "Parallax tool-risk check: this Bash call matched a destructive-command pattern. Calls in this class can spend money or delete or overwrite data."
  }
}
```

## Hold plus note

```json
{
  "verdict": "hold",
  "message": "<hold message>",
  "hookSpecificOutput": {
    "hookEventName": "PreToolUse",
    "permissionDecision": "ask",
    "permissionDecisionReason": "<hold message>",
    "additionalContext": "<note text>"
  }
}
```

## Invariants

- The gate never returns `decision` or `reason` (it never flags).
- `permissionDecision`, when present, is always `ask`.
- `additionalContext` appears only when the tool-risk site is `on`.

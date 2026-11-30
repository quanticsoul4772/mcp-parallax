# Contract change: `checkpoint_turn` result under turn signals `on` (072)

The `checkpoint_turn` result (the Stop hook's output, read by Claude Code) gains an optional note:

```json
{
  "hookSpecificOutput": {
    "hookEventName": "Stop",
    "additionalContext": "<one line per delivered turn signal, naming the signal and its corrective>"
  }
}
```

- Present only when at least one turn signal is delivered (plan D1, D6).
- May appear together with `decision: "block"` and `reason` when the review delivers a contradiction in the same turn (research R2).
- `hookEventName` is `"Stop"` on this path; the `checkpoint_action` paths keep `"PreToolUse"`.
- The existing turn contract file (`checkpoint_turn.tool.json`) is updated in the same change, with its binding test.

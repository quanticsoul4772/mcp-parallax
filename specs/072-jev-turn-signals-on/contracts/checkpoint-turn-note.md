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
- When no contradiction is delivered, `verdict` stays `silence`, as 070's note; deliveries are counted from `jev_records.applied`.
- `hookEventName` is `"Stop"` on this path; the `checkpoint_action` paths keep `"PreToolUse"`.
- The existing turn contract file (`checkpoint_turn.tool.json`) is updated in the same change, with its binding test.
- The turn end that follows a delivered note arrives as a continuation; it is reviewed and can capture like any turn end, but no turn signal is asked or delivered on it, so notes cannot chain. A continuation after a review block is still not reviewed.

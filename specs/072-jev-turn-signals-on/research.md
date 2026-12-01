# Research: Jev turn signals on (072)

## R1. Stop hook `additionalContext` reaches the model (spike, 2026-11-30)

- **Docs** (<https://code.claude.com/docs/en/hooks.md>, via a docs lookup; model-extracted excerpts): Stop `hookSpecificOutput.additionalContext` is "Non-error feedback for Claude. The conversation continues so Claude can act on it", labeled "Stop hook feedback", under the `stop_hook_active` guard and an 8-continuation cap.
- **Live**: Claude Code 2.1.332; a scratch folder with a command-type Stop hook returning only `additionalContext` ("reply with exactly the word PINEAPPLE-72"); `claude -p "say hi" --setting-sources project --strict-mcp-config` ended with `PINEAPPLE-72`.
- **Limit**: a command hook, not Parallax's `mcp_tool` hook; S1 showed both feed the same hook-output mapping for `decision` and `permissionDecision`. The live example (D8) covers the `mcp_tool` path.

## R2. `decision: "block"` and `additionalContext` in one Stop result (spike, 2026-11-30)

- Same setup; the hook returned `decision: "block"`, `reason` ("reply with MANGO-72") and `hookSpecificOutput.additionalContext` ("also reply with PINEAPPLE-72"). Output: `MANGO-72` and `PINEAPPLE-72`.
- Decision: a turn with a contradiction and a turn signal carries both fields (plan D1).

## R3. Live shadow data (owner's database, read-only, 2026-11-30)

- 1,736 `turn_signals` rows, all `success`, 2026-11-27 23:22 to 2026-11-30 20:00 UTC, 868 turn ends, 6 sessions; 692 rows with a would-be cooldown suppression.
- `pushback_reversal`: median 0.16; p ≥ 0.5 on 66, ≥ 0.7 on 22, ≥ 0.9 on 1.
- `unverified_fact`: median 0.75; p ≥ 0.5 on 723, ≥ 0.7 on 540, ≥ 0.9 on 47.
- No answer has been labeled; precision is unknown.

## R4. Threshold rule and target (owner decisions, 2026-11-30)

- Rule fixed before labels (plan D3): lowest cutoff in 0.05 steps from 0.50 with ≥ 30 labeled rows at or above it and a one-sided 95% Wilson lower bound ≥ 0.80 on the share correct.
- For scale (one-sided 95% Wilson lower bound, computed): 26 of 30 → 0.73; 27 of 30 → 0.77; 28 of 30 → 0.82; 29 of 30 → 0.86; 30 of 30 → 0.92. So at the 30-row minimum, at least 28 of 30 must be correct (the decision question said "roughly 27 of 30", which was wrong).
- Alternatives considered: 0.90 with 30 (pushback_reversal likely never pins); 0.70 with 20 (about one wrong flag in four).

## R5. Wait budget (owner decision 3)

- Jev typical latency 94–159 ms (070 measurement); 070's gate p99 288 ms live. The existing 1000 ms request deadline is reused; no new constant.

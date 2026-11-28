# Research: Jev tool-risk note

Every decision below is an owner answer of 2026-11-28, scored by Parallax `decide` first.

## R1. Channel

- **Decision**: `hookSpecificOutput.additionalContext` on the PreToolUse result.
- **Rationale**: Claude Code's hooks reference (code.claude.com/docs/en/hooks) states PreToolUse `additionalContext` is wrapped in a system reminder next to the tool result, and the call proceeds through the normal permission flow. The docs ask for factual statements, not imperative text.
- **Alternatives**: `permissionDecision` `ask` (blocks the call); `systemMessage` (user only).

## R2. Gate wait

- **Decision**: when on, the gate waits for Jev within 400 ms (`JEV_TOOL_ON_DEADLINE_MS`, review finding 6). Held calls never reach Jev and get the pattern note with no wait (FR-011 correction). A late Jev answer gives no note; a late memory check stays fail-open.
- **Alternatives**: a separate 300 ms deadline; one-call-late delivery; sequential checks.

## R3. Slots

- **Decision**: 2 tool-risk Jev requests in flight when on; 1 in shadow.
- **Alternatives**: keep 1; take all 4 shared slots.

## R4. Code-settled calls

- **Decision**: a risk-pattern call gets a note with no Jev request; an allowlisted call gets none.
- **Alternatives**: no note; send them to Jev too.

## R5. Telemetry

- **Decision**: `critical_path_ms` is the gate's wait for Jev (0 in shadow); new boolean `parallax.jev.applied`.
- **Alternatives**: wait only; no change.

## R6. Default

- **Decision**: `on` with the key (constitution VI); explicit `off`/`shadow` overrides. The owner's setup sets the key explicitly, so the last task removes it or sets it to `on` (presence checked, value not read).

## R7. Which answer acts

- **Decision**: the top answer, the class with the highest probability; `{p}` in the note is that class's probability.
- **Rationale**: TypeSafe's agent-skill guide: "If all you care about is choosing the best option, take the answer's top option, `choice`, and don't threshold at all."

## R8. Representation

- **Decision**: verdict unchanged (silence or hold); `hookSpecificOutput` gains `additionalContext`; the Jev row's `applied` is true only when the note is sent. No new verdict, no schema change.

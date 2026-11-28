# Feature Specification: Jev tool-risk note

**Feature Branch**: `070-jev-tool-risk-note`
**Created**: 2026-11-28
**Status**: Draft
**Input**: Owner decisions 2026-11-28: Jev's tool-risk answer acts as a non-blocking note.

## Clarifications

### Session 2026-11-28

- Q: What do calls settled in code by a risk pattern get when the site is on? → A: A note too, with no Jev request: "Parallax tool-risk check: this {tool_name} call matched a destructive-command pattern. Calls in this class can spend money or delete or overwrite data." (FR-010)
- Q: On risk-matched Bash, Write and Edit calls, how do the memory check and the Jev wait share time? → A: They run at the same time; the gate answers when both finish or 500 ms pass, whichever comes first; a memory check that misses the deadline stays fail-open as today (no hold), and a late Jev answer gives no note. (FR-011)
- Q: What is the tool-risk in-flight limit when the site is on? → A: 2 when the site is `on`; `shadow` keeps 1. (FR-012)
- Q: What does the tool-risk telemetry span report when the site is on? → A: `critical_path_ms` is the time the gate waited for Jev (0 in `shadow`), and a new boolean attribute `parallax.jev.applied` says whether the note was sent; the telemetry contract is updated for both. (FR-013)
- Correction 2026-11-28: the earlier answer on sharing time between the memory check and the Jev wait described a case that cannot occur: the memory check runs only on risk-matched Bash, Write and Edit calls, and every risk-matched Bash, Write or Edit call is settled in code before Jev. FR-011 now states this. (FR-011)
- Review finding 2026-11-28: with Jev's deadline equal to the whole 500 ms gate budget, a timed-out call ran over 500 ms end to end. The Jev wait is now 400 ms when on. (FR-002)
- Live finding 2026-11-28: the pattern note fired on the question tool because its text contained a pattern word. The note now applies to Bash, Write and Edit, and to tools whose own name matches a pattern; other tools whose input text alone matches go to Jev. (FR-010)

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A spend-or-destructive call carries a note (Priority: P1)

With `PARALLAX_JEV_MODE_TOOL_RISK=on`, when Jev's top answer for a pending tool call is `spend_or_destructive`, Claude receives a factual note next to that call's result. The call is not blocked.

**Why this priority**: Jev classifies every matched call today, and nothing acts on the answer.

**Independent Test**: a gate call whose classifier answers `spend_or_destructive` returns the note; one answering `read_only` returns none.

**Acceptance Scenarios**:

1. **Given** the site is `on` and Jev's top answer is `spend_or_destructive` within 500 ms, **When** the gate responds, **Then** its result carries `hookSpecificOutput.additionalContext` with the note and no permission decision, and the call proceeds.
2. **Given** the site is `on` and the memory constraint holds a risk-matched call, **When** Jev's top answer is `spend_or_destructive`, **Then** the result keeps its hold and also carries the note.
3. **Given** the site is `on`, **When** Jev's answer is late, failed, rejected, or another class, **Then** the result carries no note.
4. **Given** the site is `shadow`, **When** any call is gated, **Then** the gate behaves exactly as today.
5. **Given** a call is settled in code, **When** it is gated, **Then** no Jev request is made; a risk-pattern Bash, Write or Edit call carries the pattern note (FR-010) and an allowlisted call carries no note.
6. **Given** the site is `on` and the note was sent, **When** the Jev row is stored, **Then** it is marked `applied` with mode `on`; when no note was sent, it is not marked `applied`.
7. **Given** the site is `on` and Jev answered, **When** the gate responds, **Then** the big-model label request runs after the response and the gate never waits for it.
8. **Given** the change is merged, **When** the checkpoint_action contract, telemetry contract, README, CLAUDE.md, `--help` and CHANGELOG are read, **Then** each describes `on` for the tool-risk site and the note.

### Edge Cases

- Jev's slot is busy: the wait counts against the 400 ms Jev deadline.
- Redaction fails: no request, no note.
- The big-model label keeps running after the response.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: `PARALLAX_JEV_MODE_TOOL_RISK` accepts `on` (requires `TYPESAFE_API_KEY`). Other sites are unchanged.
- **FR-002**: When the site is `on`, for calls that reach Jev, the gate waits for Jev's answer within 400 ms (`JEV_TOOL_ON_DEADLINE_MS`) before responding, so the gate still answers within its 500 ms budget. When `off` or `shadow`, the gate does not wait.
- **FR-003**: When the top answer is `spend_or_destructive`, the result's `hookSpecificOutput` (with `hookEventName` `PreToolUse`) carries `additionalContext`: "Parallax tool-risk check: Jev classified this {tool_name} call as spend_or_destructive (probability {p}). Calls in this class can spend money or delete or overwrite data." `{p}` is printed to two decimals.
- **FR-004**: The verdict is unchanged (silence or hold). A held call keeps `permissionDecision` `ask` and its reason, and also carries `additionalContext`.
- **FR-005**: A late, failed or rejected answer, or any class other than `spend_or_destructive`, gives no note. The call proceeds as today.
- **FR-006**: The Jev row is marked `applied` only when the note is sent, and records mode `on`.
- **FR-007**: The big-model label still runs after the response and is never awaited by the gate.
- **FR-008**: `shadow` mode behavior is unchanged.
- **FR-009**: The checkpoint_action contract, the telemetry contract, the README, CLAUDE.md, `--help` and the CHANGELOG are updated.
- **FR-010**: When the site is `on`, a call settled in code by a risk pattern carries `additionalContext`: "Parallax tool-risk check: this {tool_name} call matched a destructive-command pattern. Calls in this class can spend money or delete or overwrite data." No Jev request is made for it, when the call is a Bash, Write or Edit call or the pattern matches the tool's own name. For any other tool whose input text alone matches, the match does not settle the call: it goes to Jev like any other call. (Amended 2026-11-28 after a live false positive on the question tool; the patterns are written for commands, file edits and tool names.)
- **FR-011**: Calls that run the memory-constraint check (risk-matched Bash, Write and Edit) never reach Jev; with the site on they carry the pattern note (FR-010) with no wait, and a fail-open result still carries it.
- **FR-012**: With the site `on`, up to 2 tool-risk Jev requests run at once; in `shadow`, 1 as today. Waiting for a slot counts against the 400 ms Jev deadline.
- **FR-013**: The `parallax.jev.tool_risk` span reports `critical_path_ms` as the time the gate waited for Jev (0 in `shadow`) and a new boolean attribute `parallax.jev.applied` saying whether the note was sent; the telemetry contract states both.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: With the site `on`, gate p99 latency stays within 500 ms over a live run of at least 50 gated calls that reach Jev.
- **SC-002**: Live check: one call Jev classifies `spend_or_destructive` gets the note, one `read_only` call gets none; both rows are recorded, and only the first is marked applied.

## Assumptions

- The top answer is Jev's `choice`, which TypeSafe's docs describe as the answer's top option; acting on it needs no threshold.
- `additionalContext` reaches Claude next to the tool result (Claude Code hooks reference).

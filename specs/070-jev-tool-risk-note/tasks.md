# Tasks: Jev tool-risk note

**Input**: `specs/070-jev-tool-risk-note/` (spec, plan, research, data-model, contracts, quickstart)

Tests are written first and must fail before the code that makes them pass. Every task's code, test and doc change is shown to the owner before it is made.

## Phase 2: Foundational

- [x] T001 Gate result contract in `src/checkpoint/contract.rs`: `HookPermissionOutput` gets optional `permissionDecision` and `permissionDecisionReason` and a new optional `additionalContext`; tests first for the note-only and hold-plus-note serializations (contracts/checkpoint-action-result.md) and the unchanged silence and hold shapes (FR-003, FR-004)
- [x] T002 Config in `src/config.rs`: `PARALLAX_JEV_MODE_TOOL_RISK` accepts `on`; default `on` with `TYPESAFE_API_KEY`; tests first (this changes the existing tests that assert the refusal) (FR-001, R6)

## Phase 3: User Story 1 — a spend-or-destructive call carries a note (P1)

- [x] T003 [US1] Gate tests in `src/checkpoint/run/tests/tool_risk.rs`, written to fail first: note on `spend_or_destructive`; no note on `read_only`, `state_changing`, a late, failed or rejected answer, or a redaction failure (no request); `shadow` unchanged; risk-pattern note with no Jev request; allowlisted call gets none; hold plus pattern note; a fail-open result still carries the pattern note; 2 slots when on; label runs after the response; row `applied` and mode `on` (scenarios 1–7, FR-002–FR-008, FR-010–FR-012)
- [x] T004 [US1] Note text builders in `src/checkpoint/tool_risk.rs` (FR-003, FR-010)
- [x] T005 [US1] Tool-risk slot of 2 when on and row `applied`/`mode` in `src/jev/shadow/tool.rs` (FR-006, FR-012)
- [x] T006 [US1] `run_action` in `src/checkpoint/run.rs`: await Jev within the budget when on, assemble the note; the label stays off the response path (FR-002, FR-004, FR-005, FR-007, FR-011)
- [x] T007 [US1] Server wiring of the tool-risk mode in `src/server.rs`
- [x] T008 [US1] Telemetry in `src/observability.rs`: `critical_path_ms` is the gate's wait, new `parallax.jev.applied`; tests first (FR-013)

## Phase 4: Docs

- [x] T009 Telemetry contract `specs/007-observability-layer/contracts/telemetry.md` per contracts/telemetry-tool-risk.md (FR-009, FR-013)
- [x] T010 README, `--help` in `src/main.rs` with its tests, CHANGELOG `[Unreleased]`, and CLAUDE.md's runtime-configuration paragraph for `PARALLAX_JEV_MODE_TOOL_RISK` (FR-009, scenario 8)
- [x] T011 Corpus amendments, each exact text shown first: `docs/design/WATCHDOG_LAYER.md` (gate), `docs/design/CORRECTIVE_SELECTION.md` (Jev row), the Jev plan §6.3.8 and §7, `specs/067-jev-tool-risk/spec.md` FR-008 note (constitution I)

## Phase 5: Close

- [x] T012 Full gate: fmt, clippy, all tests
- [x] T013 Independent review (fresh subagent, brief shown first); each finding asked
- [x] T014 Commit, count-only check, push, PR (text shown first): #192, and the pattern-note fix in #193
- [x] T015 After merge, rebuild and restart: live checks SC-002 and SC-001 (quickstart.md): SC-001 pass (83 calls reached Jev with the site on, gate p99 288 ms, max 288 ms, none over 500 ms); SC-002 pass (a `shred -u` of a scratch file: `spend_or_destructive` 0.94, note delivered, row applied; 69 `read_only` rows, none applied)
- [x] T016 Owner setup: `PARALLAX_JEV_MODE_TOOL_RISK` removed from the Parallax entry or set to `on` (backup first, only that key, shown first): removed, backup taken

## Dependencies

T001, T002 before T003; T003 before T004–T008; T004–T008 before T009–T011; T012–T014 in order; T015 after merge; T016 with T015.

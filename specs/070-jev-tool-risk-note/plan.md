# Implementation Plan: Jev tool-risk note

**Branch**: `070-jev-tool-risk-note` | **Date**: 2026-11-28 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/070-jev-tool-risk-note/spec.md`

## Summary

With `PARALLAX_JEV_MODE_TOOL_RISK=on` (the default with `TYPESAFE_API_KEY`, per constitution VI), the `checkpoint_action` gate waits up to 400 ms for Jev's tool-risk answer on calls that reach Jev, for calls that reach Jev; held-path calls never reach Jev and get the pattern note with no wait (FR-011). When Jev's top answer is `spend_or_destructive`, or the call matched a risk pattern, the gate's result keeps its verdict and adds `hookSpecificOutput.additionalContext` with a factual note; Claude Code puts it next to the tool result and the call proceeds. The row is marked applied, the span reports the wait and `parallax.jev.applied`.

## Technical Context

**Language/Version**: Rust 1.100.0 (pinned), MSRV 1.94

**Primary Dependencies**: existing only (tokio, rmcp, serde, sqlx); no new crates

**Storage**: SQLite `jev_records` and `checkpoint_records`; no schema change (`applied` and `mode` columns exist)

**Testing**: `cargo test` with the mock classifier and `DepsBuilder`; contract tests on the serialized gate result

**Target Platform**: stdio MCP server (Windows and Linux)

**Project Type**: single Rust crate (library plus binary)

**Performance Goals**: gate p99 within 500 ms over at least 50 live gated calls that reach Jev (SC-001)

**Constraints**: the PreToolUse hook times out at 5 s; Jev takes 94-159 ms per request; 4 shared Jev slots per process

**Scale/Scope**: one gated call at a time per hook invocation; tool-risk Jev requests capped at 2 in flight when on

## Constitution Check

- **I. Design-corpus fidelity**: two deviations, named and amended in the same change:
  1. Tool risk goes `on` without the Jev plan's §7 measurement. Justified: owner decision 2026-11-28; the note is advisory and blocks nothing. Amend the Jev plan §6.3.8 and §7, and add a note to spec 067 FR-008.
  2. The gate's response carries model-informed output for the first time (it was deterministic only). Amend `WATCHDOG_LAYER.md` (gate section) and the `CORRECTIVE_SELECTION.md` Jev row.
- **II. Constrained output**: Jev's typed answers already validated; no new model hop.
- **III. Compiler discipline**: no `unwrap`/`expect` in production paths; full gate before each commit.
- **IV. Seams and tests**: the classifier, storage and clock are mocked; every behavior has a test written to fail first.
- **V. Deterministic over probabilistic**: the note is advisory; holds stay deterministic (memory constraint) and are never changed by Jev.
- **VI. On by default**: with the key, tool risk defaults to `on`; an explicit `off` or `shadow` overrides.
- **VII. Simplicity**: smallest change to the gate path; no new verdict, no schema change.

Result: passes with the two deviations above, each amended in this change.

## Project Structure

### Documentation (this feature)

```text
specs/070-jev-tool-risk-note/
├── spec.md
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── checkpoint-action-result.md
│   └── telemetry-tool-risk.md
├── checklists/requirements.md
└── tasks.md            (next step)
```

### Source Code (repository root)

```text
src/config.rs                     TOOL_RISK accepts on; default on with the key
src/checkpoint/run.rs             run_action awaits Jev when on; parallel with the memory check; note assembly
src/checkpoint/tool_risk.rs       note text for Jev and risk-pattern cases
src/jev/shadow/tool.rs            slot of 2 when on; applied and mode on the row
src/checkpoint/contract.rs        HookPermissionOutput: optional additionalContext, optional permission fields
src/observability.rs              critical_path_ms = gate wait; parallax.jev.applied
src/server.rs                     wiring of the tool-risk mode
src/main.rs                       --help text
src/checkpoint/run/tests/tool_risk.rs, src/config.rs tests, src/checkpoint/contract.rs tests, src/observability.rs tests
README.md, CLAUDE.md, CHANGELOG.md, docs/design/WATCHDOG_LAYER.md, docs/design/CORRECTIVE_SELECTION.md,
specs/007-observability-layer/contracts/telemetry.md, specs/067-jev-tool-risk/spec.md (FR-008 note), Jev plan file
```

**Structure Decision**: single crate, existing modules; tests beside the code they cover.

## Complexity Tracking

None.

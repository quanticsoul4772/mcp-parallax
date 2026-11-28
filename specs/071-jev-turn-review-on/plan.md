# Implementation Plan: Jev turn-review skip on

**Branch**: `071-jev-turn-review-on` | **Date**: 2026-11-28 | **Spec**: [spec.md](spec.md)

**Input**: Feature specification from `specs/071-jev-turn-review-on/spec.md`

## Summary

With `PARALLAX_JEV_MODE_TURN_REVIEW=on`, the 066 end-of-turn review skip acts: when Jev's `contradiction` and `capture_worthy` answers are both below 0.3 and every other 066 skip condition holds, the big-model review does not run, except for the 10% audit share. Two threshold entries are pinned by owner decision (`jev-1.14.0`, question version 2, review models `claude-sonnet-5-5` and `claude-opus-4-8`), and an order-check entry is recorded when the existing `jev_backtest turn-order` run shows a flip rate of 5% or less at 0.3. The startup refusal becomes an entry check; `on` is the default with the key when the entries exist, `shadow` otherwise. A drift check (rolling last 60 positives, one-sided 95% Wilson lower bound on weighted counts, evaluated once 60 positives exist, target 0.90) stores a revert for its key when it fails; a stored revert keeps the site in `shadow` until the key changes.

## Technical Context

**Language/Version**: Rust 1.100 (pinned), MSRV 1.94

**Primary Dependencies**: existing crates only (tokio, sqlx, serde_json, tracing, opentelemetry)

**Storage**: SQLite. One new table `jev_reverts`; one new column `jev_records.skip_decision`; guarded migrations as in `src/storage/sqlite.rs`.

**Testing**: `cargo test` through the existing seams (`Classifier`, `ModelClient`, `Storage`, `TimeProvider`); no network or disk in unit tests.

**Target Platform**: the stdio MCP server, Windows and Linux

**Project Type**: single Rust crate (library plus binary)

**Performance Goals**: when `on`, the Stop hook waits for Jev under the existing turn deadline (`JEV_TURN_DEADLINE_MS`, 1000 ms) before deciding; a skipped turn sends no review request.

**Constraints**: no new egress; the skip never blocks the user; a late, failed or rejected Jev answer means the review runs.

**Scale/Scope**: one Jev site; one drift computation per labeled `on` turn row (one indexed query over at most the last 60 eligible positives).

## Constitution Check

- **I. Design-corpus fidelity**: named deviation: turn review goes `on` without the Jev plan's §7 measurement, by owner decision, recorded as an exception as 070's was. Amendments in the same change: Jev plan §6.2 and §7 (exception item), `MEMORY_LAYER.md` and a 017 spec note (017 decided the review hop runs every turn end), a 066 spec note (FR-010's refusal replaced). PASS with the named deviation.
- **II. Constrained output**: no mode schema changes. PASS.
- **III. Compiler-enforced discipline**: no `unwrap`/`expect` in production paths; a failed drift query or revert write is logged as a warning, never hidden, and the turn's result is still returned (the checkpoint layer fails open; review finding 1, 2026-11-28). PASS.
- **IV. Seams and tests**: drift arithmetic is pure (`src/jev/policy/drift.rs`); storage behind `Storage`; tests written first. PASS.
- **V. Deterministic over probabilistic**: the skip decision, the drift bound and the revert are deterministic code over Jev's answers. PASS.
- **VI. Gated by key, on by default**: `on` is the default with `TYPESAFE_API_KEY` when the entries exist (FR-002). PASS.
- **VII. Simplicity**: reuses the 066 skip path (`review_after_jev`); one new module under 500 lines. PASS.

## Project Structure

### Documentation (this feature)

```text
specs/071-jev-turn-review-on/
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── jev-revert.schema.json
│   └── telemetry-turn-review.md
├── checklists/requirements.md
└── tasks.md            # /speckit-tasks
```

### Source Code (repository root)

```text
src/
├── jev/policy/skip.rs        # two threshold entries; one order-check entry (after the run); the "both tables empty" test changes
├── jev/policy/drift.rs       # new: eligible-positive window, weighted Wilson bound, pass/fail
├── jev/shadow/turn.rs        # the row's mode follows the site (hardcoded Shadow at line 262 today)
├── checkpoint/run.rs         # effective mode per turn (reverted flag); drift check after each labeled on row
├── checkpoint/run/turn_review.rs  # skip_decision stored on the row
├── config.rs                 # the 066 refusal removed; a pure entry check run in Config::from_env after routing (line 584) and Jev settings (line 632); default on/shadow; tests change
├── server.rs                 # stored revert for the key at startup keeps shadow; startup line
├── storage/jev.rs, storage/sqlite.rs, traits/storage.rs  # jev_reverts table, skip_decision column, window query, revert write/read
├── observability.rs          # turn-review span: mode on, applied, revert event
└── main.rs                   # --help wording
examples/jev_backtest/        # turn-order run (existing command), result recorded in skip.rs
```

**Structure Decision**: single crate; follow the existing Jev module layout.

## Complexity Tracking

No violations beyond the named design-corpus deviation in Constitution Check I.

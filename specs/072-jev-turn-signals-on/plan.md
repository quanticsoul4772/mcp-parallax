# Implementation Plan: Jev turn signals on (072)

**Branch**: `072-jev-turn-signals-on` | **Spec**: [spec.md](spec.md)

## 1. Summary

With `PARALLAX_JEV_MODE_TURN_SIGNALS=on`, the Stop hook waits up to 1000 ms for 068's two turn-signal answers and delivers each answer at or above its pinned threshold, not cooldown-suppressed, as a Stop hook `additionalContext` note naming the signal and its corrective. Thresholds are pinned only from the owner's labels by a rule fixed before the labels are read (precision target 0.80, one-sided 95% Wilson lower bound, at least 30 labeled yes answers at the cutoff). An automatic drift check on the owner's labels of delivered flags stores a revert to shadow, as 071. 068's questions, states, exclusions and records are unchanged.

## 2. Technical context

- Rust, the pinned toolchain; the full gate as CLAUDE.md states it.
- Seams used: `Classifier`, `Redactor`, `Storage`, `TrajectoryReader` (unchanged).
- Reused: 068's `shadow_signals` and `cooldown_suppressed` (`src/jev/shadow/signals.rs`); 071's threshold-table and order-check pattern (`src/jev/policy/skip.rs`), drift check (`src/jev/policy/drift.rs`) and revert lookup (`src/jev/startup.rs`); `jev_backtest`'s turn rebuild (`examples/jev_backtest/live.rs::turn_rows`, used by `candidates.rs`); `metrics::wilson`.
- Hook output: `CheckpointResult` (`src/checkpoint/contract.rs`) is read by Claude Code as hook output (S1). `HookPermissionOutput.hook_event_name` is hardcoded `"PreToolUse"` today.

## 3. Constitution check

- I (design-corpus fidelity): the spike was run before this plan (research R1, R2); the roadmap §7 path (labels, precision, drift) is followed, not excepted. Amendments: `WATCHDOG_LAYER.md` (turn signals deliver), the roadmap §7 note for U1.
- II (constrained output): no new model output; Jev answers are typed.
- III (compiler discipline): no `unwrap`/`expect` in production; the new code is pure functions plus wiring.
- IV (seams and tests): every behavior below is test-first against mocks.
- V (deterministic over probabilistic): thresholds, cooldown and drift are code; Jev only answers.
- VI (capabilities gated, on by default): `on` is the unset default with the key once a threshold is pinned; `off` turns it off.
- VII (scope): no new questions, no research-claims change.

## 4. Decisions

### D1. Delivery (spec FR-003; research R1, R2)

A delivered signal is `hookSpecificOutput: { hookEventName: "Stop", additionalContext: <note> }` on the turn's `CheckpointResult`. When the review also delivers a contradiction, the result carries both `decision: "block"` + `reason` and the `additionalContext` note; the second spike showed Claude Code 2.1.332 delivers both. `HookPermissionOutput` gains the Stop event name for this path (the PreToolUse paths are unchanged). The note is server-assembled: one line per delivered signal naming the signal and its corrective (`verify`; `grounded_verify`, else `research`, else no corrective named). A note-only result keeps verdict `silence`, as 070's note; deliveries are counted from `jev_records.applied` and the `parallax.jev.turn_signals` span, not as checkpoint flags, so the flag cooldown is unaffected.

### D2. Waiting (spec FR-001; owner decision 3)

Under `on`, `run_turn` awaits the turn-signal requests started after the transcript read, bounded by the existing `JEV_TURN_DEADLINE_MS` (1000 ms), instead of spawning them off the path. An answer not back by then is recorded (as today) and does not flag. When the review runs, the answers are awaited after it, so no extra wait. `off` and `shadow` keep 068's spawned path unchanged.

### D3. Thresholds (spec FR-007, FR-009; owner decisions 4, 5)

A pinned table per question, `TURN_SIGNAL_THRESHOLDS: &[(jev_model, question_id, question_version, threshold)]`, empty at merge; a question with no entry for the configured model is recorded only. An option-order check entry is required beside each threshold, as 071 (`TURN_SIGNAL_ORDER_CHECKED`). Unset mode is `on` with the key when at least one question has both; `on` with neither is a startup error naming the variable.

**The rule, fixed now (before any label is read)**: for each question, over the owner's labels, the lowest cutoff in 0.50, 0.55, …, 0.95 such that at least 30 labeled rows have an answer at or above it and the one-sided 95% Wilson lower bound on the share labeled correct among them is at least 0.80. No qualifying cutoff: the question stays unpinned. The rule is a pure function with tests; its printed result is what the pin PR copies.

### D4. Labeling tool (owner decision 4)

Three `jev_backtest` subcommands, offline except for transcript reads:

- `turn-signals-sample [per-band] [--delivered-only]` (default 30 per band): up to that many `turn_signals` rows per question in each answer band (<0.5, 0.5–0.7, 0.7–0.9, ≥0.9), fewer where a band has fewer rows (about 120 labels for `unverified_fact` and 80 for `pushback_reversal` on the 2026-11-30 data); `--delivered-only` samples only delivered (`applied`) rows, for the drift check; each turn rebuilt from its transcript; writes `data/turn-signals-sample.jsonl` (gitignored) with row id, question, answer, the rebuilt final message and statement pairs, and an empty `correct` field. Rows whose transcript is gone are skipped and counted.
- `turn-signals-labels <file>`: imports the owner's `correct: true|false` marks into `jev_records.label_json` (`{"correct": bool}`) with `label_source = "owner"`; rows already labeled are left as they are and counted.
- `turn-signals-threshold`: prints each question's cutoff by the D3 rule, the counts and the bound, or "unpinned" with the reason.
- `turn-signals-report <from> <to>`: read-only; per question, the delivered share, suppressed share and yes rate over a date range (spec SC-004).

### D5. Drift check (spec FR-008; owner clarify answer 3)

Per question, over the last 60 owner-labeled rows that were delivered (`applied = true`): the one-sided 95% Wilson lower bound on the share labeled correct; below 0.80, a revert is stored in a new `jev_signal_reverts` table (key: Jev model, question id, question version; counts: correct, incorrect; bound; target) and that question records only until its key changes, as 071 (whose key is site, Jev model, review model and question version; turn signals have no review model). 071's `jev_reverts` table and readers are unchanged. Evaluated when the labels command imports labels. Under `on`, each turn looks up a stored revert for each pinned question before delivering (one indexed read per pinned question), so a revert written by the labels command applies without a restart; `main.rs` logs any stored revert at startup. Fewer than 60 labeled delivered rows: not evaluated. The owner labels delivered flags monthly (`turn-signals-sample --delivered-only`, then `turn-signals-labels`). No audit share.

### D6. Cooldown and records (spec FR-002, FR-010)

068's `cooldown_suppressed` rule is used with the pinned threshold in place of 0.5 under `on`; only delivered signals start a window. A delivered row gets `applied = true` and mode `on`; rows below threshold, suppressed, failed or unpinned keep `applied = false`.

### D7. Configuration and docs (spec FR-009, FR-011)

`JevMode` for `TURN_SIGNALS` gains `on`; `--help`, the README row (its test checks "unset is `shadow` when" for this site; the README text and that test change together, the test change stated in its task), CLAUDE.md, the record and telemetry contracts, `WATCHDOG_LAYER.md` amendment, CHANGELOG.

### D8. Tests (test-first)

Threshold edges (`next_up`/`next_down`), unpinned question records only, cooldown with the pinned threshold, catalog-only correctives, each failure kind never flags, continuation turns, the 1000 ms bound with a never-returning classifier, both channels in one result, `off`/`shadow` results unchanged (equality with pre-072 runs), the D3 rule (including the 30-row minimum and "unpinned"), the D5 drift check and stored revert, the three subcommands on fixtures, config values and startup errors, live example.

### D9. Owner setup (spec FR-012)

After merge and rebuild, and after a threshold is pinned by a later PR, the owner's setup is changed with the exact keys shown first. Until a threshold is pinned, the unset default stays `shadow` and nothing in the setup needs to change.

## 5. Project structure

- **Added**: `src/jev/policy/signals.rs` (threshold table, rule, drift adapter), its tests; `examples/jev_backtest/labels.rs` (the three subcommands).
- **Changed**: `src/checkpoint/run.rs` (await under `on`, deliver), `src/checkpoint/contract.rs` (Stop note), `src/jev/shadow/signals.rs` (threshold-aware cooldown), `src/traits/classifier.rs`, `src/config.rs`, `src/main.rs`, `src/storage/jev_signal_revert.rs` (new table, migration, contract and two-way test), `examples/jev_backtest/main.rs`, README, CLAUDE.md, CHANGELOG, contracts, `WATCHDOG_LAYER.md`.

## 6. Process

Test-first for every change; the full gate before each commit; an independent review of the diff; the live example; the PR. Labeling and the threshold pin are separate, later steps by the owner.

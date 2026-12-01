# Tasks: Jev turn signals on (072)

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [contracts/](contracts/), [quickstart.md](quickstart.md)

Every code task is test first: the test is written, run and seen to fail before the code. A task that changes an existing test says so.

## Phase 1: Foundational

- [x] T001 Storage, tests first: the `jev_signal_reverts` table with a guarded migration in `src/storage/jev_signal_revert.rs` and `src/storage/sqlite.rs`; `Storage` trait methods in `src/traits/storage.rs` for writing a revert, looking one up by key (Jev model, question id, question version), and reading a question's drift window (the last 60 owner-labeled `applied` turn-signal rows); `contracts/jev-signal-revert.schema.json` copied to the published contracts and bound to the table by a two-way `PRAGMA table_info` test (plan D5, data-model.md)
- [x] T002 Policy module `src/jev/policy/signals.rs`, tests first: `TURN_SIGNAL_THRESHOLDS` and `TURN_SIGNAL_ORDER_CHECKED` (both empty), `threshold_for(model, question, version)` requiring both entries, the plan D3 rule as a pure function over labeled answers (grid 0.50–0.95 by 0.05, at least 30 labeled rows at or above the cutoff, one-sided 95% Wilson lower bound ≥ 0.80, else unpinned with the reason), and the drift evaluation (window of 60, bound below 0.80 fails) on `metrics::wilson`; tests include the research R4 counts (28 of 30 passes, 27 of 30 fails) and `next_up`/`next_down` threshold edges
- [x] T003 Config, tests first, in `src/config.rs`: `PARALLAX_JEV_MODE_TURN_SIGNALS` accepts `on`; a pure step after the Jev settings resolve takes whether the mode was set, the Jev model and the two tables: unset with the key is `on` when at least one question has a threshold and an order-check entry for the model, else `shadow`; explicit `on` with neither is a startup error naming the variable (FR-009). Tests pass injected tables. This changes the existing config test that asserts `on` is an error for this site (`turn_signals_on_without_key_or_unknown_value_is_an_error_naming_it`)

## Phase 2: User Stories 1 and 2 - Signals at or above threshold are delivered; failures never flag (P1)

- [x] T004 [US1] [US2] Tests written to fail first, in `src/checkpoint/run/tests/turn_signals_on.rs` (new; split if it would pass 500 lines): each acceptance scenario of US1 and US2 — delivery note naming the signal and corrective; both signals in one note; below threshold not delivered; a second yes within 30 minutes suppressed under the pinned threshold; an unpinned question recorded only; each failure kind (error, timeout, rejected answer, wrong model, redaction failure) never flags; continuation turns make no request; an all-excluded `unverified_fact` never flags; the 1000 ms bound with a never-returning classifier; a contradiction and a signal in one result carry `decision: "block"` and `hookSpecificOutput.additionalContext`; `off` and `shadow` results equal the pre-072 results; `applied` only on delivered rows
- [x] T005 [US1] `src/checkpoint/contract.rs`, tests first: a Stop note path (`hookEventName: "Stop"`, `additionalContext`) beside the existing PreToolUse paths, combinable with a flag's `decision`/`reason`; the server-assembled note text (one line per delivered signal, naming the signal and its corrective); a note-only result keeps verdict `silence` (plan D1, contracts/checkpoint-turn-note.md)
- [x] T006 [US1] `src/jev/shadow/signals.rs`: rows carry the effective mode; `cooldown_suppressed` takes the question's pinned threshold under `on` (0.5 otherwise). This changes the existing `cooldown_suppressed` callers and their tests (plan D6)
- [x] T007 [US1] `src/checkpoint/run.rs`: under `on`, await the turn-signal requests within `JEV_TURN_DEADLINE_MS` (after the review when it runs) instead of spawning them; per question, deliver when pinned, at or above threshold, answered by the pinned model, not suppressed and not reverted; set `applied`; attach the note to the result; `off` and `shadow` keep 068's spawned path (plan D2)
- [x] T008 [US1] Reverts, tests first: under `on`, `deliver_turn_signals` in `src/checkpoint/run.rs` looks up a stored revert for each pinned question (key: Jev model, question id, question version) and treats a reverted question as recorded only; `src/jev/startup.rs` and `src/main.rs` log a startup line naming any stored revert (plan D5)
- [x] T009 [US1] Telemetry in `src/observability.rs`, tests first: `parallax.jev.mode` and `parallax.jev.applied` on the `parallax.jev.turn_signals` span; a `parallax.jev.signal_revert` event

## Phase 3: User Story 3 and the labeling tool (P1)

- [x] T010 [US3] `examples/jev_backtest/labels.rs`, tests first on fixtures: `turn-signals-sample [per-band] [--delivered-only]` (up to 30 rows per band by default across the four bands, fewer where a band has fewer; `--delivered-only` samples applied rows for the drift check; turns rebuilt with `turn_rows`, skipped rows counted, writes `data/turn-signals-sample.jsonl`), `turn-signals-labels <file>` (imports `correct` marks as `label_json` `{"correct": bool}`, `label_source = "owner"`, already-labeled rows left and counted, then runs the drift evaluation and stores any revert), `turn-signals-threshold` (prints each question's cutoff by the T002 rule, or unpinned with the reason), `turn-signals-report <from> <to>` (read-only: per question, delivered share, suppressed share and yes rate over the range; SC-004); wired in `examples/jev_backtest/main.rs` and its usage line (plan D4)
- [x] T011 [US3] `turn-signals-order [rows]` in `examples/jev_backtest/order_check.rs`, tests first: each question asked with its criteria in both orders and once more in the first, flip rates printed at a given cutoff, as 071's `turn-order`; used when a threshold is pinned (plan D3)

## Phase 4: Docs and corpus

- [x] T012 Contracts and docs: the `specs/006` `checkpoint_turn` contract (Stop note), the record contract note on `applied` and `label_json` for turn signals, the `specs/007` telemetry contract, `--help` text and its test in `src/main.rs`, the README Jev row for this site (now "unset is `on` when …"; this changes the README Jev-row test in `src/main.rs`, which lists the sites whose rows say "unset is `on` when", to include turn signals), CLAUDE.md runtime paragraph, CHANGELOG `[Unreleased]` (FR-011)
- [x] T013 Design corpus: `docs/design/WATCHDOG_LAYER.md` dated amendment (turn signals deliver a Stop feedback note), the Jev roadmap §6.2 and §7 notes for U1 (owner's plan file, exact text shown first) (Constitution I)

## Phase 5: Finish

- [x] T014 Live example: `examples/acceptance_jev_signals.rs` gains an `on` run with an injected threshold table, asserting delivery, `applied`, the note, and no delivery below threshold; exits non-zero on failure
- [x] T015 Full gate: `cargo fmt --all -- --check && cargo clippy -j 2 --all-features --all-targets -- -D warnings && cargo test -j 2 --all-features --tests`
- [x] T016 Independent review (fresh subagent, brief shown first); each finding asked
- [ ] T017 Commit, count-only check, push, PR (text shown first)
- [x] T018 After merge and rebuild: the review model labels a sample (`turn-signals-autolabel`), then `turn-signals-threshold` (quickstart steps 1) — done 2026-12-01: 202 rows labeled; neither question pins (spec Outcome).
- [ ] T019 Pin PR, per question that qualifies: `turn-signals-order` flip rates at the printed cutoff (5% or less, else stop and ask), then the threshold and order-check entries (quickstart step 2) — not reachable: no question pins under the rule (spec Outcome; owner decision 2026-12-01).
- [ ] T020 Owner setup, after a pin is merged and rebuilt: exact keys shown first (FR-012); until then the unset default stays `shadow` and nothing changes; after it, delivered flags are labeled monthly with `turn-signals-autolabel --delivered-only` so the drift check runs — not reachable: no question pins under the rule (spec Outcome; owner decision 2026-12-01).
- [ ] T021 One week after the setup change: `turn-signals-report` for that week, recorded here beside the shadow yes rates (SC-004) — not reachable: no question pins under the rule (spec Outcome; owner decision 2026-12-01).

## Dependencies

T001–T003 before T004; T004 before T005–T009; T002 before T010–T011; T005–T011 before T012–T014; T014–T017 in order; T018 after merge; T019 after T018; T020 after T019's merge; T021 one week after T020.

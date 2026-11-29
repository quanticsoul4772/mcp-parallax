# Tasks: Jev turn-review skip on (071)

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [contracts/](contracts/), [quickstart.md](quickstart.md)

Every code task is test first: the test is written, run and seen to fail before the code. A task that changes an existing test says so.

## Phase 1: Foundational

- [x] T001 Storage, tests first: `jev_records.skip_decision` column and the `jev_reverts` table with guarded migrations in `src/storage/sqlite.rs` and `src/storage/jev.rs`; `Storage` trait methods in `src/traits/storage.rs` for the drift window (last 60 eligible positive `on` rows for a key), writing a revert, and looking one up; `contracts/jev-revert.schema.json` copied to the published contracts and bound to the table by a two-way `PRAGMA table_info` test (data-model.md, research R3, R4)
- [x] T002 Config, tests first, in `src/config.rs`: the 066 `on` refusal in `JevSettings::resolve` is removed. A new pure step runs in `Config::from_env` after `RoutingTable::from_env` (line 584) and `JevSettings::from_env` (line 632). It takes as arguments whether the turn-review mode was set, the Jev model, `routing.model_for(CallSite::CheckpointReview)`, and the threshold and order-check tables. An explicit `on` with no matching entries is a startup error naming what is missing. Unset with the key gives `on` when both entries exist and `shadow` otherwise (FR-001, FR-002). Its tests pass injected tables. This changes the existing config tests that assert the refusal and the `shadow` default

## Phase 2: User Story 1 - Confidently quiet turns skip the big-model review (P1)

- [x] T003 [US1] Tests written to fail first for acceptance scenarios 1–9 in `src/checkpoint/run/tests/review_skip.rs` (and new test files where a file would pass 500 lines): skip under `on`, audit, every failing condition, shadow unchanged, startup with and without entries, drift revert, order-check entry rule, `applied` only on a skip
- [x] T004 [US1] Threshold entries in `src/jev/policy/skip.rs` (two rows, data-model.md). This changes the `both_pinned_tables_are_empty_in_066` test
- [x] T005 [US1] The turn row's `mode` follows the effective site mode in `src/jev/shadow/turn.rs` (line 262 writes `Shadow` today), and `review_after_jev` in `src/checkpoint/run/turn_review.rs` stores `skip_decision` (`skip`, `audit`, `answers`, `blocked`) on the row (research R3, R6)
- [x] T006 [P] [US1] New `src/jev/policy/drift.rs`, tests first: caught and audited-miss counts from the window, estimate caught ÷ (caught + 10 × misses), one-sided 95% Wilson lower bound on the weighted counts, no evaluation below 60 positives, fail below 0.90 (research R1, R2)
- [x] T007 [US1] Drift hook in `src/checkpoint/run.rs`: after each labeled `on` turn row is stored with its final `captured` value (set after the capture store step in `run_turn`), read the window, run the check; on failure write the revert, log a warning, and set the process-wide flag that sends later turns down the shadow path (FR-005)
- [x] T008 [US1] `src/server.rs`: look up a stored revert for the configured key at startup; when one exists, turn review runs as `shadow` and the startup line says so; otherwise pass the thresholds (FR-005, clarify 5)
- [x] T009 [US1] Telemetry in `src/observability.rs`, tests first: `parallax.jev.mode` from the effective mode, new `parallax.jev.applied` and `parallax.jev.skip_decision` on the turn checkpoint span, and the `parallax.jev.revert` event (contracts/telemetry-turn-review.md)

## Phase 3: Order check

- [x] T010 Run `jev_backtest turn-order` with `DATABASE_PATH` set to the live database, then `reproduce`; read both questions' flip rates at 0.3. Add the two order-check entries to `TURN_REVIEW_ORDER_CHECKED` only if both are 5% or less; otherwise stop and ask (FR-004, research R5): run 2026-11-28, 100 items per question (7 rows skipped, fingerprint mismatch); flips at 0.3: contradiction 0/100, capture_worthy 1/100; both entries recorded
- [x] T010a Server wiring, test first: the turn-review Jev client is built when turn review is shadow or on (066 deferred list)

## Phase 4: Docs and corpus

- [x] T011 Contracts and docs: `specs/006` checkpoint contract and `specs/007` telemetry contract, README Jev table, CLAUDE.md (runtime paragraph and a 071 Active-feature paragraph), `--help` text and its test in `src/main.rs`, CHANGELOG `[Unreleased]` (FR-009)
- [x] T012 Design corpus: Jev plan §6.2 and a §7 exception item, `docs/design/MEMORY_LAYER.md` and a 017 spec note (the review hop no longer runs every turn end when skipped), a 066 spec note (FR-010's refusal replaced) (Constitution I)

## Phase 5: Finish

- [x] T013 Full gate: `cargo fmt --all -- --check && cargo clippy -j 2 --all-features --all-targets -- -D warnings && cargo test -j 2 --all-features --tests`
- [x] T014 Independent review (fresh subagent, brief shown first); each finding asked
- [ ] T015 Commit, count-only check, push, PR (text shown first)
- [x] T015a Owner setup: PARALLAX_JEV_MODE_TURN_REVIEW removed from the Parallax entry (backup first, only that key)
- [ ] T016 After merge, rebuild and restart: live check SC-001 (quickstart.md); partial 2026-11-28: on path live (2 turns, both blocked: a transcript candidate, a truncated state; both had Jev answers below 0.3 and clean reviews); `jev_backtest turn-candidates` over 300 stored turns: transcript candidate 26%, memory candidate 0%, truncated 1%, would skip or go to audit 37%; first live skip 2026-11-29 00:19 UTC (applied, review_skipped_by jev, no review request; 13 on-path turns: 1 skip, 1 answers, 11 blocked); an audit row is still to come
- [ ] T016a One week after the site goes on: the manual early check (quickstart step 4)

## Dependencies

T001, T002 before T003; T003 before T004–T009; T006 can run beside T004–T005; T004 before T010; T010 before any test asserting the production default `on` (the order-check entries come from T010); T004–T010 before T011–T012; T013–T015 in order; T016 after merge.

# Tasks: 074 Jev claim labels

**Input**: [plan.md](plan.md), [spec.md](spec.md), [data-model.md](data-model.md), [contracts/](contracts/), [research.md](research.md), [quickstart.md](quickstart.md)

**Tests**: test first for every task that changes behavior; each test is seen to fail before its code is written. The full gate runs before each commit.

## Phase 1: Foundational (blocks every story)

- [X] T001 [P] Test first, then add `label_pass_version` (default 0) to `jev_confirm_looks` with the unique index rebuilt over the six-part key, migration included; 073's rows read 0 and stay findable in src/storage/jev_confirm_look.rs
- [X] T002 [P] Test first, then add the `jev_tune_marks` table (insert, find, one mark per key, migration) with a two-way test against contracts/jev-tune-mark.schema.json in src/storage/jev_tune_mark.rs
- [X] T003 Test first, then add `label_pass_version` to `ClaimThresholdEntry` and its key, updating config resolution and the server's settle lookup in src/jev/policy/settle.rs, src/config.rs and src/server.rs
- [X] T004 Test first, then add the per-run measuring lookup (shadow, key set, not both versions' 074 looks recorded for the configured models; a failed lookup counts as measuring) as a flag on the run's Jev accumulator, set by the research handler, in src/storage/jev_confirm_look.rs, src/telemetry.rs and src/server.rs
- [X] T004a Test first, then add `PARALLAX_JEV_074_MEASURE` (`off` only; unset measures; any other value is a startup error naming the variable) to config, `--help`, the README, CLAUDE.md's runtime-configuration paragraph and the config-facts binding; with `off`, the research handler never sets the measuring flag, in src/config.rs, src/main.rs, src/server.rs, README.md and CLAUDE.md

## Phase 2: User Story 1 - Firmer labels (P1)

**Independent test**: with a scripted verifier, a measurement run records four votes per claim and the live result is identical to a run without label passes.

- [X] T005 [US1] Write failing tests in src/research/pipeline_tests/label_pass.rs: each depth gets `4 - verify_k` label passes (quick 3, standard 2, deep 1); the live verdict, support, confidence and refutation rate are unchanged; outside the measuring window no label pass runs
- [X] T006 [US1] Add src/research/label_pass.rs: run a clone of the research verify mode with `ensemble_k` = 4 minus the live passes that completed on the same claim and excerpts, on its own pool of at most 2 claims, taking a claude CLI process only when none is queued (a low-priority path in src/client/claude_cli.rs and a low-priority research-verify client from the pool), outside the run's deadline and token ceiling, metered separately
- [X] T007 [US1] Add the four-vote fields (`label_pass_version`, `label_votes_supported`, `label_votes_refuted`, `label_votes_completed`) to the claim label and fold the label-pass votes into it in src/jev/shadow/claim.rs and src/research/pipeline.rs; the counts are the live votes plus the votes of a label run that reached quorum (a label run below quorum adds none), so a claim whose label passes failed records `label_votes_completed` below 4
- [X] T008 [US1] Make the research call wait for outstanding label passes, for at most 120 seconds from when the live result is ready, before recording rows and returning; a timed-out or failed label pass leaves `label_votes_completed` below 4, in src/research/pipeline.rs
- [X] T009 [US1] Test that a research result's JSON is identical with and without label passes (SC-003), including a run whose label passes fail or time out, in src/research/pipeline_tests/label_pass.rs

## Phase 3: User Story 2 - A verifier-style Jev question (P1)

**Independent test**: while measuring, one Jev request per claim carries version 1 and version 2 questions; outside the window it carries version 1 only.

- [X] T010 [P] [US2] Write failing tests, then add the version 2 relation question (`relation2_<n>`, version 2, options `says_nothing`, `contradicts`, `supports`, the `supports` description "The excerpts explicitly establish every part of the claim") in src/jev/questions.rs
- [X] T011 [US2] Write failing tests, then ask version 2 in a separate request beside version 1's unchanged request while measuring and version 1 only outside the window, each answer recording its version, with redaction and state unchanged, in src/jev/shadow/claim.rs
- [X] T012 [US2] Test that 073's settle path and measurement read only version 1 answers when version 2 entries are present, in src/research/pipeline_tests/jev_settle.rs and src/jev/claims_measure/tests.rs

## Phase 4: User Story 3 - A fresh, single-look measurement (P1)

**Independent test**: on a fixture database, the 074 tune command fixes a tune set by time with 59 positives per version and writes one mark; the confirm command refuses without a mark or below 59 positives, records one look per version, and refuses a second look.

- [X] T013 [US3] Write failing tests, then derive the four-vote label (3-4 refuting positive, 3-4 supporting negative, 2-2 positive) and count rows left out (fewer than four votes, no `label_pass_version`, never sent to Jev) in src/jev/claims_measure_074.rs
- [X] T014 [US3] Write failing tests, then build per-version items (version 1 from `relation_<n>`, version 2 from `relation2_<n>`, shared `same_subject_<n>`, 065 injection answers) with each item's research depth, in src/jev/claims_measure_074.rs
- [X] T015 [US3] Write failing tests, then split by time: tune runs from the first run carrying `label_pass_version` 1 until both versions have at least 59 positives, then a tune mark listing the tune runs; every other run confirms; whole runs on one side, in src/jev/claims_measure_074.rs; until the tune mark exists, the threshold command prints, per version, the tune positives so far, the positives still needed and an estimate of runs needed at the observed positives per run (none when no run has been counted yet)
- [X] T016 [US3] Write failing tests, then run 073's tune rule and confirmation terms per version against the four-vote labels, record one look per version with `label_pass_version` 1, and report each term plus a per-depth breakdown, in src/jev/claims_measure_074.rs; below the gate, the confirm command prints the same per-version counts and runs-needed estimate; for a version whose tune rule pins nothing, record a closing look instead (passed false, tune numbers, no confirmation data)
- [X] T017 [US3] Add `research-claims-074-threshold` and `research-claims-074-confirm` in examples/jev_backtest/claims_074.rs and examples/jev_backtest/main.rs
- [X] T018 [US3] Test that the measuring window stays open after one version's look and closes once both versions' 074 looks are recorded (no label passes, version 1 only) in src/server.rs tests (done in src/jev/claims_window.rs against a real in-memory SqliteStorage, which exercises the storage lookup the mock skips; the server handler only passes the flag through, so no full server call)

## Phase 5: Polish and cross-cutting

- [X] T019 [P] Bind the row contract additions and the extended look key with tests against contracts/jev-record-research-claims-074.md and contracts/jev-confirm-look-074.md
- [ ] T020 [P] Record label-pass tokens and cost separately on the invocation record and telemetry, kept out of the research token totals, in src/telemetry.rs and src/observability.rs, with the telemetry contract updated
- [ ] T021 [P] Update README, CLAUDE.md (074 status) and CHANGELOG
- [ ] T022 Extend examples/acceptance_jev.rs: a live shadow research run has four label votes and version 2 answers on its rows and an unchanged result shape; run it live; the run's live research time stays unchanged within noise, compared with a run outside the measuring window
- [ ] T023 Full gate (fmt, clippy, all tests)
- [ ] T024 Independent review of the diff by a fresh general-purpose subagent told to trace every caller; each finding asked before any fix
- [ ] T025 After merge and rebuild: collect runs until the tune command writes the tune mark, then until the confirm gate passes; run `research-claims-074-confirm`; a pin PR only for a version that passes every term (version 2 if both pass)

## Dependencies

- Phase 1 blocks Phases 2-4. Phases 2 and 3 can proceed in parallel; Phase 4 needs the fields from T007 and T011.
- T022-T024 run after all code tasks; T025 runs after merge.

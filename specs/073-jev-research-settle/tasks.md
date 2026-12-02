# Tasks: Jev settles research claims (073)

**Input**: [spec.md](spec.md), [plan.md](plan.md), [research.md](research.md), [data-model.md](data-model.md), [contracts/](contracts/), [quickstart.md](quickstart.md)

Every test task is written first and seen failing before its implementation task. The owner is asked before each task.

## Phase 1: Setup

No setup tasks: no new crates (plan §2).

## Phase 2: Foundational (blocks every story)

- [X] T001 [P] Test: a split by `CLAIMS_TUNE_CUTOFF` puts a run in tune only when all its rows are at or before the cutoff, and every row of one run lands in the same set; `cluster_bootstrap` at quantile 0.05 returns the 5th percentile and existing 2.5/97.5 callers are unchanged, in src/jev/metrics/tests.rs
- [X] T002 Implement the cutoff split and the bootstrap quantile argument in src/jev/metrics.rs
- [X] T003 [P] Test: `settle_decision` returns `Settle` when every condition passes and `Ensemble(reason)` when each condition fails in turn (supports, contradicts 0.10, same_subject 0.90, injection 0.35, edges via `next_up`/`next_down`), `no_injection_answer` for a source with no injection answer, and `not_pinned` with an empty table, in src/jev/policy/settle/tests.rs
- [X] T004 Implement src/jev/policy/settle.rs: `RESEARCH_CLAIM_THRESHOLDS` (keyed by Jev model, ensemble model, Jev question version and verify prompt version, holding the supports threshold and `jev_settle_weight`) and `RESEARCH_CLAIM_ORDER_CHECKED` (same key), both empty; the fixed values; `settle_decision` and its reasons
- [X] T005 [P] Test: `jev_confirm_looks` columns match its JSON schema both ways, a look round-trips through insert and find, and a second insert for the same key is refused, in src/storage/jev_confirm_look.rs
- [X] T006 Implement src/storage/jev_confirm_look.rs (table, migration at startup) and specs/073-jev-research-settle/contracts/jev-confirm-look.schema.json
- [X] T007 [P] Test: the claims drift window returns only `answers` and `audit` rows whose `label_json` support is `refuted` or `contested` for the key, newest first, and 071's `drift_window` returns the same rows as before on a mixed fixture, in src/storage/jev_revert.rs
- [X] T008 Implement the claims drift-window query beside `drift_window` in src/storage/jev_revert.rs
- [X] T009 [P] Test: `jev_claim_reverts` columns match its JSON schema both ways, a revert round-trips, and find returns the newest revert for the exact four-part key and none for a key differing in any part, in src/storage/jev_claim_revert.rs
- [X] T010 Implement src/storage/jev_claim_revert.rs (table, migration at startup), specs/073-jev-research-settle/contracts/jev-claim-revert.schema.json, `RESEARCH_VERIFY_PROMPT_VERSION = 1` in src/research/prompts.rs, and `verify_prompt_version` on each research-claim label in src/research/pipeline.rs (test first: a labeled claim row carries it), stated in data-model.md §1 and contracts/jev-record-research-claims.md

## Phase 3: User Story 1, a claim every source supports skips the ensemble (P1)

**Independent test**: with the site on and a fixture threshold, a claim whose sources all pass makes no verify call and returns `Unverified` with `settled_by: jev`.

- [X] T011 [US1] Test: under `on` with a fixture threshold and a classifier answering `supports` 1.0 on every source, the claim makes no verify call, its finding is `Unverified` with `settled_by: jev`, and its row has `skip_decision = skip` and `applied = true`, in src/research/pipeline_tests.rs
- [X] T012 [US1] Test: the audit draw (FNV-1a of run id and claim key, lowest 10 of 100) is repeatable, falls near 10% over 1,000 fixture keys, and an audited claim runs verify with `skip_decision = audit`, in src/jev/policy/settle/tests.rs and src/research/pipeline_tests.rs
- [X] T013 [US1] Implement the Jev-first path under `on` (500 ms, capped by the run's time left) in src/research/pipeline.rs, the audit draw in src/jev/policy/settle.rs, and the row outcome in src/jev/shadow/claim.rs

## Phase 4: User Story 2, failures fall back to the ensemble (P1)

**Independent test**: every failure kind runs verify; `off` and `shadow` results are unchanged.

- [X] T014 [US2] Test: a never-returning classifier (500 ms bound), a provider error, a rejected answer, a mismatched model, a redaction failure for any source (no Jev request), an excluded claim and a missing injection answer each run verify and record `skip_decision = blocked`; an answer that does not meet the conditions records `answers`, in src/research/pipeline_tests.rs
- [X] T015 [US2] Test: `off` and `shadow` produce the same `ResearchResult` (minus `stats.elapsed_ms`) and the same model prompt log as before 073, in src/research/pipeline_tests.rs
- [X] T016 [US2] Implement the fallbacks in src/research/pipeline.rs and src/jev/shadow/claim.rs (done in T013; T014's tests passed on their first run, and a mutation check on the timeout fallback made the matching test fail)

## Phase 5: User Story 3, Jev-settled claims cannot raise trust signals (P1)

**Independent test**: a settled claim's confidence ignores Jev's probability and stays under a `Confirmed` claim with the same sources and credibility; `refutation_rate` ignores it.

- [X] T017 [US3] Test: `jev_settle_weight` is below 2/3; a settled claim's confidence does not change with Jev's probability and is below a `Confirmed` claim's with the same sources and credibility; `refutation_rate` excludes settled claims; a settled claim is never `Confirmed` or `Contested`, in src/research/verdict.rs
- [X] T018 [US3] Test: every finding carries `settled_by` and its values match the contract enum, in src/research/pipeline_tests.rs
- [X] T019 [US3] Implement the settled confidence (`jev_settle_weight` read from the threshold entry) and the `refutation_rate` exclusion in src/research/verdict.rs, `settled_by` on the finding type in src/research/mod.rs (done in T013), and the field in specs/004-research-layer/contracts/research.tool.json (done in T013 to keep the contract test passing)

## Phase 6: User Story 4, the threshold is pinned only by measurement (P1)

**Independent test**: on a fixture database, the threshold command chooses by the fixed rule and the confirm command refuses below 59 positives, looks once, records it, and refuses a second look.

- [X] T020 [US4] Test: the promotion terms on hand-computed fixtures (recall bound as the lower of Clopper-Pearson and the clustered bootstrap, wrong-settle upper bound at most 2%, skip-share lower bound at least 20%, beats always-skip and never-skip, cluster count), in src/jev/metrics/tests.rs
- [X] T021 [US4] Test: `research-claims-threshold` picks the lowest grid value meeting the bound on tune runs only and prints "unpinned" with the reason when none does; `research-claims-confirm` refuses below 59 positives writing nothing, then records one look with every term, and refuses a second, in src/jev/claims_measure/tests.rs
- [X] T022 [US4] Implement the promotion terms in src/jev/metrics.rs, the measurement in src/jev/claims_measure.rs, and the two commands (argument parsing, loading rows, printing) in examples/jev_backtest/claims.rs and examples/jev_backtest/main.rs

## Phase 7: User Story 5, the mode is configurable and an unpinned `on` is refused (P2)

**Independent test**: config resolves each mode as the spec states and refuses `on` without a pinned entry.

- [X] T023 [US5] Test: `on` is accepted with a matching entry and is a startup error naming the variable without one; an entry differing from the configuration in any one of the four key parts counts as unpinned (unset resolves to `shadow`, `on` is a startup error); unset resolves to `on` with the key and an entry, `shadow` with the key otherwise, `off` without the key; an unknown value is an error; `--help` and the README state the unset rule, in src/config.rs and src/main.rs (the README test change is stated in this task)
- [X] T024 [US5] Implement the research-claims mode resolution in src/config.rs, `--help` in src/main.rs, the README row, and the server wiring that builds `ClaimSettle` from the matching entry when the mode is `on` (src/server.rs)

## Phase 8: User Story 6, drift reverts the site to recording only (P2)

**Independent test**: 60 caught positives pass; one audited miss fails, stores a revert, and the site records only until the key changes.

- [X] T025 [US6] Test: the drift check at target 0.95 passes 60 caught with no miss and fails one audited miss; a failure stores a revert in `jev_claim_reverts`; a stored revert makes the site record only until the key changes; the revert span is exported, in src/jev/policy/settle/tests.rs and src/jev/startup.rs
- [X] T026 [US6] Implement the drift adapter in src/jev/policy/settle.rs, the revert lookup in src/jev/startup.rs, and the revert span in src/observability.rs

## Phase 9: Polish and cross-cutting

- [X] T027 Test: `parallax.jev.claims_settled`, `claims_audited` and `claims_blocked` equal the run's row counts, and are absent without on-mode claim rows, in src/observability.rs
- [X] T028 Implement the telemetry attributes in src/observability.rs and the delta in specs/007-observability-layer/contracts/telemetry.md
- [X] T029 Amendments with exact text shown first: docs/design/RESEARCH_PRIMITIVE.md, docs/design/NEW_SERVER_DESIGN.md, docs/design/CORRECTIVE_SELECTION.md, the research tool description in src/server.rs, CLAUDE.md, CHANGELOG.md
- [X] T030 Live example in shadow: the research rows keep `skip_decision` null and results are unchanged; the `on` path is covered by tests until a threshold is pinned
- [X] T031 Full gate: `cargo fmt --all -- --check && cargo clippy -j 2 --all-features --all-targets -- -D warnings && cargo test -j 2 --all-features --tests`
- [X] T032 Independent review of the diff by a fresh general-purpose subagent told to trace every caller; each finding asked before any fix

## After merge (spec FR-018)

- [X] T033 Rebuild; about 15 research runs fill the confirmation set; run `research-claims-threshold` and `research-claims-confirm` (quickstart.md); a pin PR only if every term passes; then the owner's setup with the exact keys shown first — done 2026-12-02: 15 confirmation runs (129 positives, never-sent claims left out after #210); research-claims-threshold reported the tune rule unpinned (best recall lower bound 0.7996 at supports 1.00 over 220 positives), so no confirm look was taken and nothing is pinned; the site stays shadow
- [X] T034 After the pin PR merges and the owner's setup is changed, a live research run with the site on checks SC-001 (every settled claim `Unverified` with `settled_by: jev`), SC-004 (the ensemble share of non-excluded claims falls by at least 20%; the audited share lies within the 95% binomial range of 10%) and SC-005 (one row per claim, each joining its invocation; `refutation_rate` equals the ensemble-only rate) — not applicable: no threshold was pinned (T033)

## Dependencies

- Phase 2 blocks every story. T001→T002, T003→T004, T005→T006, T007→T008, T009→T010.
- US1 (T011–T013) before US2 (T014–T016): both change the same pipeline path.
- US3 (T017–T019) after US1.
- US4 (T020–T022) needs T002 and T006.
- US5 (T023–T024) needs T004 and T010.
- US6 (T025–T026) needs T008, T010 and US1.
- Polish after every story; T031 and T032 last before the PR. T034 after T033.

## Parallel opportunities

- T001, T003, T005, T007 and T009 touch different files.
- US4's tests (T020, T021) can be written while US2 or US3 is in progress.

## Implementation strategy

Foundational first, then US1 as the smallest working settle path, then US2 and US3 so no settle path ships without its fallbacks and trust limits, then US4 to US6, then polish, the gate, the review, the live example and the PR.

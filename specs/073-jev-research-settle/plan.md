# Implementation Plan: Jev settles research claims (073)

**Branch**: `073-jev-research-settle` | **Spec**: [spec.md](spec.md)

## 1. Summary

With `PARALLAX_JEV_MODE_RESEARCH_CLAIMS=on`, each research claim not excluded in code asks Jev first, under a 500 ms deadline capped by the run's remaining time. A claim settles without the verify ensemble when every source answers `supports` at or above the pinned threshold, `contradicts` at most 0.10 and `same_subject` at least 0.90, and every source page's 065 injection probability is below 0.35. A settled claim is `Unverified`, takes its confidence from the constant `jev_settle_weight`, is left out of `refutation_rate`, and carries `settled_by: jev`; a 10% audit share of claims that would settle goes to the ensemble anyway. Any failure, missing answer or late answer sends the claim to the ensemble. The supports threshold is pinned only by the measurement (spec FR-008 to FR-011); a drift check on audited claims stores a revert to recording only. `off` and `shadow` are unchanged.

## 2. Technical context

- Rust, the pinned toolchain; the full gate as CLAUDE.md states it.
- Seams used: `Classifier`, `Redactor`, `Storage`, `ModelClient` (unchanged).
- Reused: 064's `prepare_claim`, `ask_claim` and `claim_label` (`src/jev/shadow/claim.rs`); `verify_beside_jev` and `record_claim_row` (`src/research/pipeline.rs`); `verdict::support`, `claim_confidence` and `refutation_rate` (`src/research/verdict.rs`); `metrics::clopper_pearson_lower`, `cluster_bootstrap`, `Confusion` and `ConfirmLog` (`src/jev/metrics.rs`); 071's threshold-table and order-check pattern (`src/jev/policy/skip.rs`), drift check (`src/jev/policy/drift.rs`) and revert lookup (`src/jev/startup.rs`); 065's `injection_threshold` (`src/jev/policy`).
- Today: `JevSettings::resolve` (`src/config.rs`) refuses `on` for `RESEARCH_CLAIMS`; the shadow claim deadline is `JEV_CLAIM_DEADLINE_MS` (2000 ms); `metrics::split` assigns by a hash of the item id; `cluster_bootstrap` returns the 2.5th and 97.5th percentiles; `drift_check` has a 0.90 target and a weight of 10 per audited miss.

## 3. Constitution check

- I (design-corpus fidelity): follows the Jev plan §6.1 (U4 cascade) and §7. Named deviation: the confirmation set is the research runs recorded after the 2026-12-01 count, not about 30% of all runs (spec FR-008, amended after the unplanned read under Confirmation looks). Amendments per spec FR-017.
- II (constrained output): no new model output; Jev answers are typed; the settled verdict and its confidence are server-assembled.
- III (compiler discipline): no `unwrap`/`expect` in production; the new code is pure functions plus wiring.
- IV (seams and tests): every behavior below is test-first against mocks.
- V (deterministic over probabilistic): the settle decision, the thresholds, the audit draw and the drift check are code; Jev only answers; `Confirmed` and `Contested` still come only from the ensemble.
- VI (capabilities gated, on by default): `on` is the unset default with the key once a threshold is pinned; `off` turns it off.
- VII (scope): no new Jev questions, no change to the research pipeline's phases.

## 4. Decisions

### D1. Order (spec FR-002a; clarify 1)

Under `on`, the claim's Jev request is asked before `verify` starts, bounded by the smaller of 500 ms and the run's time left. A settled claim makes no verify call. A claim that does not settle, whose answer is late or failed, or that is drawn for audit, runs `verify` exactly as today. `off` and `shadow` keep `verify_beside_jev` unchanged (beside verify, 2000 ms).

### D2. Settle condition (spec FR-001, FR-002; plan choices 2, 4, 6)

A pure function over the claim's per-source answers and the run's injection answers returns settle, or ensemble with a reason. Per source: `supports` at or above the pinned threshold; `contradicts` at most 0.10; `same_subject` at least 0.90; the page's `directs_ai` probability below 0.35 (065's pinned threshold for the configured Jev model). Sources are linked to injection answers by research run id plus source id, live (from the run's in-memory 065 results) and in the measurement (from stored rows). A missing, rejected, mismatched-model or excluded answer for any source sends the claim to the ensemble. research.md checks that claim rows and injection rows carry the same source id strings.

### D3. Labels and confidence (spec FR-003 to FR-005, FR-007, FR-016)

A settled claim is `Unverified` whatever its source count; `claim_confidence` takes `jev_settle_weight` in place of the agreement term. `jev_settle_weight` is a documented value in the threshold entry, set by the pin PR from the confirmation look: at most the confirmation set's one-sided 95% lower bound on P(ensemble supports | Jev settles), below 2/3 (every `Confirmed` agreement exceeds 2/3 under `verdict::support`'s contested band), independent of Jev's probability, and re-derived when the pinned key changes. `refutation_rate` counts ensemble-verified claims only. Findings gain `settled_by: jev | ensemble`; ensemble results are otherwise unchanged.

### D4. Audit share (spec FR-006, FR-015)

10% of claims that would settle, drawn by a hash of the run id and the claim key (as `skip::in_audit_share`), so the draw is repeatable and independent of content. An audited claim runs the ensemble and its row carries the ensemble's label. Each row records its outcome in 071's `skip_decision` (`skip` = settled, `audit`, `answers`, `blocked`; data-model.md §1); settled rows are `applied = true`.

### D5. Measurement and split (spec FR-008 to FR-011, FR-010a; plan choices 1, 3, 5)

- **Split**: the 55 runs read by the 2026-12-01 count are tune; every later run is confirmation. The cutoff is pinned in code as the `created_at` of the newest research-claim row the count read (research.md records it); a run is tune when all its rows are at or before it.
- **Rule, fixed now**: on the tune set, the lowest supports threshold in 0.50, 0.55, …, 1.00 whose one-sided 95% Clopper-Pearson lower bound on recall over positives (claims the ensemble refuted or contested) is at least 0.95, with contradicts 0.10, same_subject 0.90 and injection 0.35 fixed. No passing threshold: nothing is pinned.
- **Count gate**: confirmation positives are counted from ensemble labels alone; below 59 the look is refused, not logged, and the report states how many more are needed.
- **Confirmation look**, once per key, recorded in the new `jev_confirm_looks` table (its unique key refuses a second look): the recall bound is the lower of the Clopper-Pearson bound and the run-clustered bootstrap's 5th percentile (2,000 resamples, fixed seed; a sibling `cluster_bootstrap_at` returns that quantile of the same resamples), at least 0.95; the wrong-settle rate's upper bound at most 2%; the skip share's lower bound at least 20%; beats always-skip and never-skip; the cluster count reported.
- **Commands**: `jev_backtest research-claims-threshold` (tune choice) and `jev_backtest research-claims-confirm` (count gate, then the look).

### D6. Pinning and modes (spec FR-012, FR-013)

`RESEARCH_CLAIM_THRESHOLDS` keyed by Jev model, ensemble model, Jev question version and `RESEARCH_VERIFY_PROMPT_VERSION` (a new constant beside the research verify prompt in `src/research/prompts.rs`, raised by hand when the prompt changes), holding the supports threshold and `jev_settle_weight`, empty at merge, with an order-check table beside it as 071. Unset mode is `on` with the key and a matching entry, else `shadow` with the key, `off` without. `on` with no entry, or an unknown value, is a startup error naming the variable. `JevSettings::resolve` accepts `on` for this site; the entry check runs in `Config::from_env`, as `resolve_turn_review` does.

### D7. Drift (spec FR-014)

Over the last 60 positives, audited misses weighted by 10 (100 / the audit percent), the one-sided 95% Wilson lower bound on recall, target 0.95: below it, a revert is stored in a new `jev_claim_reverts` table keyed on the same four parts, as 072's `jev_signal_reverts` (071's `jev_reverts` is unchanged), and the site records only until the key changes. At this target, 60 caught with no miss gives 0.957 and passes; one audited miss fails. The window comes from a new claims query beside 071's `drift_window`, selecting positives by `label_json` support `refuted` or `contested`; 071's query is unchanged.

### D8. Configuration and docs (spec FR-007, FR-013, FR-017)

`--help`, the README row, CLAUDE.md, the research-result contract (`settled_by`), the jev-record and telemetry contracts, `RESEARCH_PRIMITIVE.md`, `NEW_SERVER_DESIGN.md`, `CORRECTIVE_SELECTION.md`, the research tool description, CHANGELOG.

### D9. Tests (test-first)

Each settle condition made false in turn sends the claim to the ensemble (threshold edges with `next_up`/`next_down`); missing, rejected, mismatched-model and late answers fall back; a source with no injection answer falls back; settled claims are `Unverified` and never `Confirmed` or `Contested`; `jev_settle_weight` does not move with Jev's probability and stays below 2/3; `refutation_rate` excludes settled claims; the audit draw is repeatable and near 10% over a fixture; the 500 ms bound with a never-returning classifier; `off` and `shadow` results unchanged; the split by cutoff; the D5 rule, count gate and look log (a second look refused); the drift check and stored revert; config values and startup errors; the two commands on fixtures; live example.

### D10. Owner setup (spec FR-018)

After merge and rebuild, about 15 research runs recorded after the count fill the confirmation set; the confirmation look runs once the count gate passes, and a threshold is pinned by a later PR only if every term passes. The owner's setup is then changed with the exact keys shown first. Until then the unset default stays `shadow`.

## 5. Project structure

- **Added**: `src/jev/policy/settle.rs` (settle decision, threshold and order-check tables, audit draw, drift adapter) and its tests; `examples/jev_backtest/claims.rs` (the two commands), `src/storage/jev_claim_revert.rs` (table, migration, contract and two-way test).
- **Changed**: `src/research/prompts.rs` (`RESEARCH_VERIFY_PROMPT_VERSION`), `src/research/pipeline.rs` (Jev first under `on`), `src/jev/shadow/claim.rs` (row settle outcome), `src/research/verdict.rs` (settle weight, refutation rate), `src/jev/metrics.rs` (split by cutoff, bootstrap quantile, promotion terms), `src/config.rs`, `src/jev/startup.rs`, `src/main.rs`, the research result type (`settled_by`), `src/storage/jev_revert.rs` (claims drift window), a new `src/storage/jev_confirm_look.rs` (table, migration, contract and two-way test), `examples/jev_backtest/main.rs`, README, CLAUDE.md, CHANGELOG, contracts, the three design documents.

## 6. Process

Test-first for every change; the full gate before each commit; an independent review of the diff; the live example; the PR. Collecting the confirmation runs, the confirmation look and the threshold pin are later steps.

## 7. Outcome (2026-12-02)

The tune rule did not pin a threshold. On the 55 tune runs (4,201 claims Jev answered, 220 positives), the best one-sided 95% recall lower bound was 0.7996, at supports 1.00, against the 0.95 target, so no confirmation look was taken and the site stays `shadow`. At 1.00 Jev would settle 3,516 claims (84%), 34 of them positives (23 refuted 0-2, 11 contested 1-1); on every miss Jev answered `supports` 1.00, `contradicts` 0.00 and `same_subject` at least 0.90, and 32 of the 34 had a single source. The refute-biased ensemble refutes what an excerpt does not establish, while Jev's `supports` is more lenient; a revised question or rule would need a new question version and fresh data, in a separate feature.

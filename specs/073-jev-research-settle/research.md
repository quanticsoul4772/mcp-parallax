# Research: Jev settles research claims (073)

Each decision below gives what was chosen, why, and what else was considered. Plan choices 1 to 6 were decide-scored and chosen 2026-12-01.

## R1. Jev first, 500 ms deadline

- **Decision**: under `on`, Jev is asked before `verify`, bounded by the smaller of 500 ms and the run's time left; a late answer sends the claim to the ensemble.
- **Rationale**: clarify answer 1. Jev calls measured 94 to 159 ms (Jev plan §2), so 500 ms leaves room; a settled claim then skips the ensemble's model calls entirely.
- **Alternatives**: keep Jev beside verify (no saving; the ensemble already ran); the shadow deadline of 2000 ms (adds up to 2 s to every claim that does not settle).

## R2. Plan choices

| # | Choice | Chosen | Alternatives considered |
|---|---|---|---|
| 1 | Supports threshold grid | 0.50 to 1.00 by 0.05 (11 values, fixed in advance) | 0.50 to 0.95 by 0.05 (cannot reach 1.0); 0.90 to 1.00 by 0.01 (cannot go below 0.90); every observed value (grid depends on the data) |
| 2 | Contradicts ceiling | 0.10, fixed, never tuned | 0.05 (inside run-to-run noise); 0.20; 0.30 (071's cutoff for a different question type) |
| 3 | Bootstrap resamples | 2,000, fixed seed | 1,000 (tail wobble); 10,000 (extra precision mostly not real with about 17 runs) |
| 4 | Link to injection answers | research run id plus source id, live and in the measurement; a missing answer sends the claim to the ensemble | a missing answer passes (against FR-002); leave injection out of the measurement (measures a different rule) |
| 5 | Treatment of the 55 runs already read | tune only; every later run is confirmation (FR-008 amended) | keep the 30% split over all runs (confirmation rows already seen); new runs split 30% (about 50 runs needed) |
| 6 | Same-subject cutoff | 0.90, fixed, never tuned | 0.50 (close to a coin flip); search it with supports (121 settings on the same tune data) |

## R3. Source ids match between claim rows and injection rows

- **Decision**: link by research run id plus source id, as stored.
- **Evidence**: read-only query on the owner's database, 2026-12-01: all 4,246 source ids on the 4,201 Jev-asked claim rows have an injection row with the same id in the same run; ids are per-run labels such as `s1`, so the run id is required in the key.
- **Alternatives**: link by page address (not stored on claim rows).

## R4. The split cutoff

- **Decision**: `CLAIMS_TUNE_CUTOFF = 2026-12-01T22:57:55.538890500+00:00`, the `created_at` of the newest research-claim row, pinned in code. A run is tune when all its rows are at or before the cutoff; every other run is confirmation.
- **Evidence**: read-only query, 2026-12-01: research-claim rows come from 55 runs, the same 55 the unrequested count read, so no run was recorded after the count.
- **Alternatives**: a list of the 55 run ids (longer, same effect); a date boundary (runs later on 2026-12-01 would be misassigned).

## R5. `jev_settle_weight`

- **Decision**: a constant set from the confirmation look: at most the one-sided 95% lower bound on P(ensemble supports | Jev settles), and below 2/3; it replaces only the agreement term of `claim_confidence` and does not read Jev's probability; re-derived when the pinned key changes.
- **Rationale**: FR-004. Under `verdict::support`, a claim is `Confirmed` only when the winning share exceeds 2/3, so a weight below 2/3 keeps a settled claim's confidence under any `Confirmed` claim with the same sources and credibility.
- **Alternatives**: Jev's probability as the agreement term (uncalibrated; FR-004 forbids it).

## R6. Bootstrap quantile

- **Decision**: the run-clustered bootstrap's 5th percentile is the one-sided 95% lower bound; a sibling `cluster_bootstrap_at` returns any quantile of the same resamples, and `cluster_bootstrap` keeps 2.5 and 97.5.
- **Rationale**: FR-010 names a one-sided 95% bound; the 2.5th percentile is a one-sided 97.5% bound.
- **Alternatives**: keep the 2.5th percentile (stricter than the spec states).

## R7. Audit draw

- **Decision**: a claim that would settle is audited when an FNV-1a hash of the run id and the claim key falls in the lowest 10 of 100 buckets, as `skip::in_audit_share`.
- **Rationale**: FR-006 needs a draw independent of content and repeatable for tests; the claim key alone repeats across runs that state the same claim.
- **Alternatives**: a random number generator (not repeatable); the claim key alone (correlated across runs).

## R8. Drift at a 0.95 target

- **Decision**: 071's form with target 0.95: the last 60 positives, audited misses weighted by 10, the one-sided 95% Wilson lower bound; a failure stores a revert in a new `jev_claim_reverts` table (key: Jev model, ensemble model, Jev question version, verify prompt version).
- **Evidence**: with 60 caught and no miss the bound is 0.957 (071 R1), which passes 0.95; one audited miss gives 0.772 and fails.
- **Alternatives**: a column added to 071's `jev_reverts` (changes turn review's table and contract); both versions in one number (unreadable); target 0.90 as 071 (below the promotion target).

## R9. Commands

- **Decision**: `jev_backtest research-claims-threshold` prints the tune choice by the rule; `jev_backtest research-claims-confirm` runs the count gate and, if it passes, the single logged confirmation look.
- **Alternatives**: one command doing both (a tune rerun would then look at the confirmation set).

## R10. Verify prompt version

- **Decision**: `RESEARCH_VERIFY_PROMPT_VERSION` in `src/research/prompts.rs` beside `RESEARCH_VERIFY_TEMPLATE`, starting at 1, part of the pin key.
- **Rationale**: FR-012. The ensemble's labels define the positives, so a verify prompt change voids the pin.
- **Alternatives**: a hash of the prompt text (changes on wording-only edits too); leaving it out of the key.

## R11. Rows without a verify prompt version

- **Decision**: the measurement treats a research-claim row whose label has no `verify_prompt_version` as version 1.
- **Rationale**: rows stored before T010 carry no field, and the verify prompt was unchanged (version 1) when they were labeled; the 55 tune runs are such rows.
- **Alternatives**: ignore the version (version 1 rows would count toward a later version); require the field (drops every tune run).

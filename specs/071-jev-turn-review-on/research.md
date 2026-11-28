# Research: Jev turn-review skip on (071)

## R1. Drift method

- **Decision**: rolling window of the last 60 eligible positives for the key; recall estimate caught ÷ (caught + 10 × audited misses); one-sided 95% Wilson lower bound (z = 1.645) computed on the weighted counts (successes = caught, trials = caught + 10 × misses); evaluated only once the window holds 60 positives; below 0.90 the check fails.
- **Rationale**: owner decision 2026-11-28 (decide score 82); closest to the Jev plan's promotion rule 8. With no misses, 60 caught gives a bound of 0.957; any audited miss in the window gives at most 59 ÷ 69 = 0.855 and fails. A bound checked on fewer positives would fail on thin evidence (1 caught gives 0.27; about 25 are needed to reach 0.90).
- **Alternatives considered**: cumulative point estimate (42), cumulative Wilson (38), last-60 point estimate (30). Known limitation, recorded: a Wilson bound on weighted counts treats caught + 10 × misses as the number of trials, which overstates the sample size. Known cost: the window query scans the turn-review history until 60 positives match (positives are rare); revisit if Stop-hook latency grows (review finding 6).

## R2. Which positives count

- **Decision**: only turns where every other 066 skip condition held (memory configured, no candidates, not truncated) feed the drift check. Caught: such a turn with a Jev answer at or above a threshold whose review flagged or captured. Miss: an audited turn (`review_skipped_by = audit`) whose review flagged or captured. Turns blocked by another condition are left out.
- **Rationale**: owner decision 2026-11-28 (decide score 90); the 10× weight assumes misses come from a random 10% sample of skip-eligible turns.
- **Alternatives considered**: blocked positives as weight-1 misses (22); as caught (6).

## R3. Recording the skip decision

- **Decision**: each `on` turn row stores its skip decision in a new `jev_records.skip_decision` column: `skip`, `audit`, `answers` (a Jev answer at or above a threshold, other conditions held) or `blocked` (another condition failed). Null for rows not decided under `on`, and for `on` rows on an otherwise skip-eligible turn whose Jev call failed, timed out or was rejected (no answers, so the review runs; owner decision 2026-11-28; a turn that is also blocked stores `blocked`, review finding 2).
- **Rationale**: R2 needs to tell skip-eligible turns from blocked ones; the checkpoint record's `review_skipped_by` is null for both.

## R4. Where the revert lives

- **Decision**: a new table `jev_reverts` (key columns, time, caught, audited misses, estimate, bound), one row per revert. At startup the server looks up a revert for the configured key; when one exists, turn review runs as `shadow` and the startup line says so. At runtime a failed check writes the row, logs a warning, and sets a process-wide flag that sends later turns down the shadow path.
- **Rationale**: owner decision (clarify 5): the revert persists for its key until the key changes. A table keeps the record auditable and joins nothing else. If the revert write fails or the turn's call is cancelled after the flag is set, the revert lives in memory only; after a restart the next labeled `on` turn re-runs the check on the current window, which stores it unless newer caught positives have pushed the audited miss out of the window (review finding 7; re-review).

## R5. The order check

- **Decision**: run the existing `jev_backtest turn-order` command on live version-2 rows (`DATABASE_PATH` set to the live database), read both questions' flip rates at 0.3 from the saved measurements, and add the order-check entries to `TURN_REVIEW_ORDER_CHECKED` only if both are 5% or less (066 FR-010). The key is the same as the threshold entries (both review models).
- **Rationale**: the command already asks each stored turn in both criteria orders and saves both P(yes) per question; reading at 0.3 needs no new harness code.

## R6. The row's mode

- **Decision**: the turn row's `mode` is the effective site mode (`on` or `shadow`). Today `src/jev/shadow/turn.rs:262` writes `Shadow` always.

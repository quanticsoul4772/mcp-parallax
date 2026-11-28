# Data Model: Jev turn-review skip on (071)

## ThresholdEntry (`TURN_REVIEW_THRESHOLDS`, code)

| jev_model | big_model | question_version | contradiction_no | capture_worthy_no |
|---|---|---|---|---|
| `jev-1.14.0` | `claude-sonnet-5-5` | 2 | 0.3 | 0.3 |
| `jev-1.14.0` | `claude-opus-4-8` | 2 | 0.3 | 0.3 |

## OrderCheckEntry (`TURN_REVIEW_ORDER_CHECKED`, code)

Same two keys, added only when the order check shows a flip rate of 5% or less at 0.3 for both questions (research R5).

## JevRecord (turn-review site, `jev_records`)

- `mode`: the effective site mode, `on` or `shadow` (was always `shadow`).
- `applied`: `true` only when the review was skipped (`skip_decision = skip`).
- `skip_decision` (new column, TEXT, nullable): `skip`, `audit`, `answers` or `blocked` for rows decided under `on`; null otherwise, including `on` rows on an otherwise skip-eligible turn whose Jev call failed, timed out or was rejected (a turn that is also blocked stores `blocked`; review finding 2). Migration: `ALTER TABLE jev_records ADD COLUMN skip_decision TEXT`, guarded by `PRAGMA table_info`.
- `label_json`, `label_source`: unchanged; a skipped turn has no label (no review ran).

## JevRevert (new table `jev_reverts`)

| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT PK | UUID |
| `created_at` | TEXT | RFC 3339 |
| `site` | TEXT | `turn_review` |
| `jev_model` | TEXT | key |
| `big_model` | TEXT | key |
| `question_version` | INTEGER | key |
| `caught` | INTEGER | caught positives in the window |
| `audited_misses` | INTEGER | audited misses in the window |
| `estimate` | REAL | caught ÷ (caught + 10 × audited_misses) |
| `bound` | REAL | one-sided 95% Wilson lower bound on the weighted counts |
| `target` | REAL | 0.90 |

A revert exists for a key when any row matches its `site`, `jev_model`, `big_model` and `question_version`. Published schema: `contracts/jev-revert.schema.json`, bound to the table by a two-way test.

## Drift window (derived, not stored)

The last 60 `jev_records` rows for the key (Jev model matched on `model_answered`, review model on the model part of `label_source`, e.g. `claude-sonnet-5-5/checkpoint_review`, question version on `questions_json`) with `mode = on`, `skip_decision` in (`answers`, `audit`) and a positive label (the review flagged or captured), newest first. Caught = `answers` rows; audited misses = `audit` rows.

## Checkpoint record

Unchanged. `review_skipped_by` stays `jev` or `audit` or null.

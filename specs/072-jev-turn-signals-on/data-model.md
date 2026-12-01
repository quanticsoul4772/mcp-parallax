# Data model: Jev turn signals on (072)

## Turn-signal row (`jev_records`, site `turn_signals`; 068, unchanged schema)

| Field | 072 use |
|---|---|
| `mode` | `on` when the site ran under `on` |
| `applied` | `true` only when the signal was delivered (at or above its pinned threshold, not cooldown-suppressed, answered by the pinned model) |
| `cooldown_suppressed` | 068's rule with the pinned threshold in place of 0.5 under `on` |
| `label_json` | owner label, `{"correct": true}` or `{"correct": false}`; null until labeled |
| `label_source` | `"owner"` for labels imported by `turn-signals-labels` |

No migration: every field exists.

## Threshold entry (code constant, `src/jev/policy/signals.rs`)

| Field | Meaning |
|---|---|
| `jev_model` | the Jev model the labels were collected on |
| `question_id` | `pushback_reversal` or `unverified_fact` |
| `question_version` | 068's question version |
| `threshold` | the cutoff printed by `turn-signals-threshold` |

Empty at merge. A question with no entry for the configured model is recorded only.

## Order-check entry (code constant)

`(jev_model, question_id, question_version)`, required beside a threshold entry, as 071.

## Revert (`jev_signal_reverts`, new table)

One row per failed drift check: `id`, `created_at`, `jev_model`, `question_id`, `question_version`, `correct`, `incorrect`, `bound`, `target`. A question with a stored revert for its current key (Jev model, question id, question version) records only, as 071 matches its own key. A migration, a JSON-schema contract and a two-way binding test, as `jev_reverts`.

## Sample file (`data/turn-signals-sample.jsonl`, gitignored)

One JSON object per line: `row_id`, `question`, `answer`, `band`, `final_message` (rebuilt, redacted), `statement_pairs` (rebuilt, redacted), `user_prompt` (that turn's user prompt, rebuilt, redacted; empty when none), `correct` (null until the owner marks it `true` or `false`).

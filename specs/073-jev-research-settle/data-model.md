# Data model: Jev settles research claims (073)

## 1. Research-claim row (`jev_records`, site `research_claims`)

Existing table; no new column (owner choice: reuse 071's `skip_decision`).

| Field | Use in 073 |
|---|---|
| `invocation_id` | the research run; the cluster for the split and the bootstrap |
| `claim_key`, `source_ids` | the claim and its sources (per-run ids such as `s1`) |
| `questions_json` | `relation_<source>` and `same_subject_<source>` answers (unchanged) |
| `mode` | `shadow` or `on` |
| `applied` | `true` only for settled claims |
| `skip_decision` | under `on`: `skip` = settled; `audit` = would settle, sent to the ensemble by the audit draw; `answers` = Jev answered and the claim did not meet the settle conditions; `blocked` = no settle decision possible (excluded, failed, late, rejected, mismatched model, or a source without an injection answer). `null` under `shadow` |
| `label_json` | 064's `claim_label` (support and votes) plus `verify_prompt_version`; present on `audit`, `answers` and `blocked` rows, absent on `skip` rows (no ensemble ran) |
| `label_source` | `<ensemble model>/research-verify` (unchanged) |

Validation: a `skip` row has `applied = true` and no `label_json`; every other `on` row has `applied = false`.

## 2. Research result finding

Each finding gains `settled_by`: `jev` or `ensemble`, required. A `jev` finding has support `Unverified` and confidence from `jev_settle_weight`; an `ensemble` finding is unchanged apart from the field.

## 3. Settle threshold entry (code constant)

`RESEARCH_CLAIM_THRESHOLDS`: `{ jev_model, ensemble_model, question_version, verify_prompt_version, supports_threshold, jev_settle_weight }`, empty at merge; `RESEARCH_CLAIM_ORDER_CHECKED`: `{ jev_model, ensemble_model, question_version, verify_prompt_version }`. Fixed alongside, not per entry: contradicts at most 0.10, same_subject at least 0.90, injection below 065's pinned threshold.

## 4. Split cutoff (code constant)

`CLAIMS_TUNE_CUTOFF = 2026-12-01T22:57:55.538890500+00:00` (research R4). A run is tune when all its rows are at or before it; any other run is confirmation.

## 5. Confirmation look (`jev_confirm_looks`, new table)

| Column | Meaning |
|---|---|
| `id`, `created_at` | identity |
| `site`, `jev_model`, `big_model`, `question_version`, `verify_prompt_version` | the pinned key (`big_model` is the ensemble model) |
| `threshold` | the supports threshold the tune rule chose |
| `tune_runs`, `confirm_runs` | run counts (clusters) |
| `confirm_positives`, `settled`, `misses` | confirmation counts |
| `recall_cp_lower`, `recall_boot_lower` | the two recall bounds |
| `wrong_settle_upper`, `skip_share_lower` | the cap and minimum terms |
| `beats_baselines`, `passed` | 0 or 1 |

A unique index on the key refuses a second look. A look refused by the count gate writes nothing. Migration at startup; a two-way contract test against its JSON schema, as `jev_reverts`.

## 6. Revert (`jev_claim_reverts`, new table)

Columns: `id`, `created_at`, `jev_model`, `big_model` (the ensemble model), `question_version`, `verify_prompt_version`, `caught`, `audited_misses`, `estimate`, `bound`, `target`. A stored revert keeps the site recording only until the key changes. Migration at startup; a two-way contract test, as 072's `jev_signal_reverts`.

## 7. Drift window (new query beside `drift_window`)

The last 60 `on` rows for the key whose `skip_decision` is `answers` or `audit` and whose `label_json` support is `refuted` or `contested`; `answers` counts as caught, `audit` as a miss (weight 10). 071's `drift_window` is unchanged.

## 8. Settle decision (in memory)

`Settle` or `Ensemble(reason)`, reasons: `excluded`, `no_answer`, `late`, `rejected`, `model_mismatch`, `redaction`, `supports`, `contradicts`, `same_subject`, `injection`, `no_injection_answer`, `not_pinned`, `reverted`. `Settle` drawn for audit becomes `audit`.

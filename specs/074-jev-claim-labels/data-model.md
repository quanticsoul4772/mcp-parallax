# Data model: 074 Jev claim labels

## 1. Research-claim row label (`jev_records.label_json`, site `research_claims`)

Existing fields (064/073): `support`, `votes_supported`, `votes_refuted`, `votes_completed`, `sources`, `verify_prompt_version`.

Added while measuring:

| Field | Type | Meaning |
|---|---|---|
| `label_pass_version` | integer | 1 for 074's four-vote construction; absent on 073-era rows |
| `label_votes_supported` | integer | supporting votes across live and label-only passes |
| `label_votes_refuted` | integer | refuting votes across live and label-only passes |
| `label_votes_completed` | integer | live votes plus the votes of a label run that reached quorum (a label run below quorum adds none); 4 when every pass finished |

The measurement label (D2) is derived from these, never stored.

## 2. Jev answers by version (`jev_records.questions_json`)

While measuring, the row records `relation_n` and `same_subject_n` (version 1, from version 1's request) and `relation2_n` (version 2, from a separate request) for every asked source; each entry records its own `version`; the row's input tokens and cost cover both requests. Outside the window, only version 1 entries appear, as in 073.

## 3. Confirmation look (`jev_confirm_looks`, extended)

New column `label_pass_version INTEGER NOT NULL DEFAULT 0`. The unique index covers (site, jev_model, big_model, question_version, verify_prompt_version, label_pass_version). 073's rows keep 0.

## 4. Tune mark (`jev_tune_marks`, new)

| Column | Type | Meaning |
|---|---|---|
| `id` | text | row id |
| `created_at` | text | when the mark was written |
| `site` | text | `research_claims` |
| `jev_model`, `big_model` | text | the models the measurement is keyed to |
| `verify_prompt_version` | integer | the verify prompt version the labels were made under |
| `label_pass_version` | integer | 1 |
| `tune_until` | text | the newest tune run's time (reported; the split uses `tune_runs_json`) |
| `tune_runs_json` | text | JSON array of the tune runs' ids; exactly these runs are tune runs, every other run a confirmation run |
| `tune_positives_v1`, `tune_positives_v2` | integer | tune positives per version when the mark was written |

A unique index on (site, jev_model, big_model, verify_prompt_version, label_pass_version) allows one mark per measurement.

## 5. Settle threshold entry (code table, extended)

`ClaimThresholdEntry` gains `label_pass_version`; the key used by config and the server includes it. The table stays empty until a pin.

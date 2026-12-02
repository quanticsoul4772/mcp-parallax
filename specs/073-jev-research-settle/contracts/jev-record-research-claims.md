# Contract delta: research-claim Jev rows (073)

Applies to `specs/064-jev-first-pass/contracts/jev-record.schema.json`. The column set and the `skip_decision` enum are unchanged; this states how research-claim rows use them.

- **`skip_decision`** on rows with `site = research_claims` and `mode = on`: `skip` (settled), `audit` (would settle, sent to the ensemble by the audit draw), `answers` (Jev answered, the claim did not meet the settle conditions) or `blocked` (no settle decision possible). `null` under `shadow`.
- **`applied`**: `true` only on `skip` rows.
- **`label_json`**: absent on `skip` rows; 064's claim label on every other row.
- **`label_json.verify_prompt_version`** (new, integer): the verify prompt version the ensemble ran under; the claims drift window matches it.

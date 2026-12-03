# Contract: confirmation looks and tune marks for 074

- `jev_confirm_looks` gains `label_pass_version` (integer, default 0). A 074 look writes 1. The unique key adds this column, so a 074 look never collides with 073's.
- `research-claims-074-confirm` writes at most one row per question version per key, only after a tune mark exists and the confirmation set has at least 59 positives for that version.
- `jev_tune_marks` (new, schema in `jev-tune-mark.schema.json`) holds one row per (site, jev_model, big_model, verify_prompt_version, label_pass_version), written by `research-claims-074-threshold` when both versions have at least 59 tune positives.

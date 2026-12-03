# Contract: confirmation looks and tune marks for 074

- `jev_confirm_looks` gains `label_pass_version` (integer, default 0). A 074 look writes 1. The unique key adds this column, so a 074 look never collides with 073's.
- `research-claims-074-confirm` writes at most one row per question version per key, only after a tune mark exists: a look when that version's confirmation set has at least 59 positives, or a closing look at once when its tune rule pinned nothing.
- `jev_tune_marks` (new, schema in `jev-tune-mark.schema.json`) holds one row per (site, jev_model, big_model, verify_prompt_version, label_pass_version), written by `research-claims-074-threshold` when both versions have at least 59 tune positives.
- A closing look records a version whose tune rule pinned nothing: `passed` 0, `beats_baselines` 0, `threshold` the best grid value, `confirm_runs` 0, `confirm_positives` and `misses` the tune positives and the misses at that value, `settled` 0, `recall_cp_lower` the tune rule's best bound, `recall_boot_lower` 0, `wrong_settle_upper` 1 and `skip_share_lower` 0. No confirmation data is read, and it can never lead to a pin; it lets the measuring window close.

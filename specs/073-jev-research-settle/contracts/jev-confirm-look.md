# Contract: confirmation look table (073)

A new table `jev_confirm_looks`; its JSON schema, `contracts/jev-confirm-look.schema.json` in this folder, is written during implementation with a two-way test against the table's columns, as `specs/071-jev-turn-review-on/contracts/jev-revert.schema.json`.

- **Columns**: `id`, `created_at`, `site`, `jev_model`, `big_model`, `question_version`, `verify_prompt_version`, `threshold`, `tune_runs`, `confirm_runs`, `confirm_positives`, `settled`, `misses`, `recall_cp_lower`, `recall_boot_lower`, `wrong_settle_upper`, `skip_share_lower`, `beats_baselines`, `passed` (data-model.md §5).
- **Key**: a unique index on (`site`, `jev_model`, `big_model`, `question_version`, `verify_prompt_version`) refuses a second look.
- Written only by `jev_backtest research-claims-confirm`; a look refused by the count gate writes nothing.

# Quickstart: Jev turn-review skip on (071)

## Before merge

1. Order check (research R5): run `jev_backtest turn-order` with `DATABASE_PATH` set to the live database, then `jev_backtest reproduce`; read both questions' flip rates at 0.3. Record the order-check entries only if both are 5% or less.
2. Full gate: `cargo fmt --all -- --check && cargo clippy -j 2 --all-features --all-targets -- -D warnings && cargo test -j 2 --all-features --tests`.

## After merge, rebuild and restart

1. Startup: the server log shows the turn-review site `on` (no `PARALLAX_JEV_MODE_TURN_REVIEW` key is set in the owner's setup, so the default applies).
2. SC-001: after several ordinary turns, a read-only query (`mode=ro`) of the live database:
   - `jev_records` rows with `site = 'turn_review'` and `mode = 'on'`, grouped by `skip_decision` and `applied`;
   - the joined `checkpoint_records.review_skipped_by` for the same `eval_id`s.
   Pass: at least one `skip` row with `applied = 1`, `review_skipped_by = 'jev'` and no label (no review request); every `audit` row has `review_skipped_by = 'audit'` and a label.
3. No `jev_reverts` row exists (0 positives so far; the check waits for 60).

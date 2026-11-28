# Contract delta: turn-review Jev telemetry (071)

Applies to `specs/007-observability-layer/contracts/telemetry.md`, the Jev attributes on the turn checkpoint span (`parallax.jev.mode`, `requests`, `failures`, `critical_path_ms`, `cost_usd`, `latency_ms` today).

- **`parallax.jev.mode`**: `shadow` or `on` (the effective mode; `shadow` when a stored revert applies).
- **`parallax.jev.applied`** (new on the checkpoint span, boolean): `true` when the review was skipped (`skip_decision = skip`), else `false`. Equals the row's `applied`.
- **`parallax.jev.skip_decision`** (new, enum): `skip`, `audit`, `answers` or `blocked`; absent when not decided under `on`.
- **Revert event** (new): when the drift check fails, a span event `parallax.jev.revert` on the checkpoint span carrying `parallax.jev.site`, `parallax.jev.drift.caught`, `parallax.jev.drift.audited_misses`, `parallax.jev.drift.bound` and `parallax.jev.drift.target`. Numbers and enums only.
- `parallax.checkpoint.review_skipped_by`: unchanged.
- All other attributes unchanged. Never the turn text, the answers' state or the label text.

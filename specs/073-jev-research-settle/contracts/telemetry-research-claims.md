# Contract delta: research-claim Jev telemetry (073)

Applies to `specs/007-observability-layer/contracts/telemetry.md`, the Jev attributes on the research invocation span.

- **`parallax.jev.claims_settled`** (new, integer): claims settled by Jev in the run.
- **`parallax.jev.claims_audited`** (new, integer): claims that would settle and went to the ensemble by the audit draw.
- **`parallax.jev.claims_blocked`** (new, integer): claims with no settle decision possible under `on`.
- **`parallax.jev.mode`**: the effective mode for research claims (`shadow` when a stored revert applies).
- **Revert span** (new): when the drift check fails and the revert is stored, a span `parallax.jev.research_claims_revert`, its own trace root, carrying `parallax.jev.site`, `parallax.jev.drift.jev_model`, `parallax.jev.drift.review_model` (the ensemble model), `parallax.jev.drift.question_version`, `parallax.jev.drift.caught`, `parallax.jev.drift.audited_misses`, `parallax.jev.drift.bound` and `parallax.jev.drift.target`.
- All other attributes unchanged. Never the claim text, the excerpts or the answers' state.

# Contract delta: `parallax.jev.tool_risk` span (070)

Applies to `specs/007-observability-layer/contracts/telemetry.md`, section `parallax.jev.tool_risk`.

- **Export timing**: unchanged — exported when the row is written. With the site `on`, the gate has already used Jev's answer before responding; the span is still its own trace root.
- **`parallax.jev.mode`**: `shadow` or `on`.
- **`parallax.jev.critical_path_ms`**: the time the gate waited for Jev before responding. `0` in `shadow` and for calls settled in code.
- **`parallax.jev.applied`** (new, boolean): `true` when the note was sent for this call (Jev answer `spend_or_destructive`, or a risk-pattern match on a Bash, Write or Edit call or a tool's own name), else `false`. Equals the row's `applied`.
- All other attributes unchanged. Never the projection, the answer text or the note text.

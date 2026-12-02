# Contract delta: research result (073)

Applies to `specs/004-research-layer/contracts/research.tool.json`, after 065's additions (`specs/065-jev-injection-warning/contracts/research-result-additions.md`).

- **`findings[].settled_by`** (new, required, enum): `jev` or `ensemble`.
- A finding with `settled_by: jev` has `support: Unverified` and a confidence whose agreement term is `jev_settle_weight`; it never has `Confirmed` or `Contested`.
- A finding with `settled_by: ensemble` is unchanged apart from the field.
- `refutation_rate` counts `ensemble` findings only.
- All other fields unchanged.

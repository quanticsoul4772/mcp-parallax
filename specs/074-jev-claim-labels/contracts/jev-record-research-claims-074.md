# Contract: research-claim rows while 074 measures

Additions to 073's `jev-record-research-claims.md`; everything else is unchanged.

- `label_json` gains `label_pass_version` (1), `label_votes_supported`, `label_votes_refuted` and `label_votes_completed` (data-model §1). The existing `votes_*` fields keep describing the live ensemble only.
- `questions_json` gains `relation2_<n>` entries with `version: 2` and option order `says_nothing`, `contradicts`, `supports`, from a separate version 2 request; `relation_<n>` and `same_subject_<n>` keep `version: 1` and come from version 1's request, exactly as in 073; the row's `input_tokens` and `cost_usd` cover both requests; when version 2 is cut off (verify finished first, or its own deadline passed), `input_tokens` counts version 1 only, `cost_usd` is null since its cost is unknown, and `error_class` reads `version 2 cut off; cost unknown`.
- Outside the measuring window the row is exactly 073's.
- `mode` stays `shadow`, `skip_decision` stays null and `applied` stays false while measuring.

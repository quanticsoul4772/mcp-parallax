# Feature Specification: Jev turn-review skip on

**Feature Branch**: `071-jev-turn-review-on`
**Created**: 2026-11-28
**Status**: Draft
**Input**: Owner decision 2026-11-28: the turn-review site acts without the Jev plan's promotion measurement, recorded as an exception as 070's was; a threshold entry pinned by decision, the order check run and recorded, the drift check built, the startup refusal lifted, `on` the default with the key; the 066 skip conditions and the 10% audit share unchanged.

## Clarifications

### Session 2026-11-28

- Q: What threshold values are pinned? → A: `contradiction_no` 0.3 and `capture_worthy_no` 0.3, by owner decision; on 276 live version-2 rows (none review-positive), up to 62% had both answers below. (FR-003)
- Q: Which review model is the entry keyed to? → A: Two entries with the same values, `claude-sonnet-5-5` (the model that labeled all 276 live version-2 rows) and `claude-opus-4-8` (the code's default review model). (FR-003)
- Q: With the key set and the mode unset, what if no entry matches the configured models? → A: The site defaults to `shadow`; an explicit `on` with no match is a startup error. (FR-002)
- Q: What recall target does the drift check use? → A: 0.90, with recall estimated as caught ÷ (caught + 10 × audited misses); the bound, window and weighting method are set in the plan. (FR-005)
- Q: How long does a drift-check revert last? → A: It is stored in the database for its key; at startup a stored revert for the configured key keeps the site in `shadow` until the key changes. (FR-005)

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Confidently quiet turns skip the big-model review (Priority: P1)

With `PARALLAX_JEV_MODE_TURN_REVIEW=on`, when every 066 skip condition holds, the end-of-turn big-model review does not run for that turn, except for turns in the 10% audit share.

**Why this priority**: Jev answers the turn-review questions on every reviewed turn today, and nothing acts on the answer.

**Independent Test**: a turn whose two Jev answers are below the pinned thresholds, with memory configured, no candidates and no truncation, outside the audit share, makes no review request and records `review_skipped_by = jev`; the same turn inside the audit share runs the review and records `audit`.

**Acceptance Scenarios**:

1. **Given** the site is `on` and every skip condition holds outside the audit share, **When** the turn ends, **Then** no review request is made and the checkpoint record has `review_skipped_by = jev`.
2. **Given** the site is `on` and every skip condition holds inside the audit share, **When** the turn ends, **Then** the review runs and the record has `review_skipped_by = audit`.
3. **Given** the site is `on`, **When** any skip condition fails (an answer missing, late or at or above its threshold; a memory, preference or transcript candidate; truncated state; memory not configured), **Then** the review runs as today.
4. **Given** the site is `shadow`, **When** a turn ends, **Then** the behavior is exactly as today.
5. **Given** `PARALLAX_JEV_MODE_TURN_REVIEW=on`, **When** the server starts, **Then** it starts when a threshold entry and a recorded order check exist for the configured Jev model, checkpoint-review model and question version 2, and otherwise fails naming what is missing.
6. **Given** the site is `on`, **When** the drift check fails, **Then** the site reverts to recording only, and the revert is recorded and logged.
7. **Given** the change is merged, **When** the checkpoint contract, telemetry contract, README, CLAUDE.md, `--help`, CHANGELOG and design corpus are read, **Then** each describes `on` for turn review and the exception.
8. **Given** the order check on question version 2 at the pinned thresholds, **When** its flip rate is 5% or less, **Then** an order-check entry is recorded; above 5%, none is recorded and `on` stays refused for that key.
9. **Given** the site is `on`, **When** the Jev row is stored, **Then** it is marked `applied` only when the review was skipped (`review_skipped_by = jev`), and not for audited or reviewed turns.

### Edge Cases

- Jev's answer is late, failed or rejected: the review runs.
- No threshold or order-check entry matches the configured Jev model, review model and question version: with the key set and the mode unset, the site defaults to `shadow`, as the injection site does without a pinned threshold; an explicit `on` is a startup error naming what is missing.
- The order check shows a flip rate above 5%: no order-check entry is recorded, and `on` stays refused for that key.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: `PARALLAX_JEV_MODE_TURN_REVIEW` accepts `on` (requires `TYPESAFE_API_KEY`) when a threshold entry and a recorded order check exist for the configured Jev model, checkpoint-review model and question version 2. The 066 startup refusal is replaced by this check.
- **FR-002**: With the key set and the mode unset, the site defaults to `on` when FR-001's entries exist for the configured models, and to `shadow` otherwise.
- **FR-003**: Two threshold entries are pinned by owner decision for `jev-1.14.0` and question version 2, one for checkpoint-review model `claude-sonnet-5-5` and one for `claude-opus-4-8`, each with `contradiction_no` = 0.3 and `capture_worthy_no` = 0.3.
- **FR-004**: The order check on question version 2 runs with the existing back-test harness at the pinned thresholds. An order-check entry is recorded only when the flip rate is 5% or less (066 FR-010), and the result is saved by the harness.
- **FR-005**: The drift check follows the Jev plan's promotion rule 8: recall is estimated as caught ÷ (caught + 10 × audited misses), counting only turns where every other skip condition held: a positive (the review flagged or captured) on such a turn with a Jev answer at or above a threshold is caught, and one in the audit share is a miss; turns blocked by another condition are left out; the bound, window and weighting method are set in the plan. When the bound falls below 0.90, the site reverts to recording only, and the revert is recorded and logged. The revert is stored in the database for its key (Jev model, review model, question version); at startup, a stored revert for the configured key keeps the site in `shadow` until the key changes.
- **FR-006**: The 066 skip conditions (FR-009) and the 10% audit share are unchanged. When `on`, Jev answers before the review under the turn deadline, as 066 FR-009 states.
- **FR-007**: `shadow` behavior is unchanged.
- **FR-008**: The Jev row is marked `applied` only when the review was skipped (`review_skipped_by = jev`).
- **FR-009**: The checkpoint contract, the telemetry contract, the README, CLAUDE.md, `--help`, the CHANGELOG, the Jev plan (§7 exception) and the design corpus are updated.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Live check: with the site `on`, at least one turn records `review_skipped_by = jev` with no review request, and audited turns record `audit` with the review run.
- **SC-002**: Every 066 skip-condition test, and every shadow-mode turn-review test, passes with its assertions unchanged; tests whose labeled `on` rows now feed the drift check gained an empty drift-window mock.

## Assumptions

- The 066 skip code (`src/jev/policy/skip.rs`, `src/checkpoint/run/turn_review.rs`) is used as built.
- Live data on 2026-11-28: 276 question-version-2 rows, none review-positive, so the drift check has no audited positives yet.
- The live version-2 rows were labeled by `claude-sonnet-5-5`, the owner's configured checkpoint-review model; FR-003 keys an entry to it and to the code default.

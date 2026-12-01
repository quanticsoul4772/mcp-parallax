# Feature Specification: Jev turn signals on

**Feature Branch**: `072-jev-turn-signals-on`

**Created**: 2026-11-30

**Status**: Draft

**Input**: "Jev turn signals on (072). With `PARALLAX_JEV_MODE_TURN_SIGNALS=on`, at each non-continuation turn end the Stop hook waits up to a deadline for Jev's `pushback_reversal` and `unverified_fact` answers (068's questions, states and exclusions unchanged). An answer at or above that question's pinned threshold for the configured Jev model, and not suppressed by the existing session-plus-signal cooldown (30 minutes, delivered flags only), delivers a flag naming the signal and its `recommends` corrective (`verify`; `grounded_verify`, else `research`, else none). Errors, timeouts, rejected answers, a wrong answering model, redaction failures and continuation turns never flag; a delivered flag's row is `applied`. Mode values become `off` | `shadow` | `on`; unset is `on` with the key once thresholds are pinned for the model, else `shadow` with the key, `off` without; `on` without a pinned threshold is a startup error. Live data (owner's DB, 2026-11-27 to 2026-11-30, 868 turn ends, 6 sessions): `pushback_reversal` p ≥ 0.5 on 66 (7.6%), ≥ 0.7 on 22, ≥ 0.9 on 1; `unverified_fact` p ≥ 0.5 on 723 (83%), ≥ 0.7 on 540, ≥ 0.9 on 47 (5.4%); no answer has been hand-checked. Open for clarify: whether a flag blocks the turn end (forced continuation) or is a non-blocking note, the wait budget, whether thresholds are set by owner decision or by measurement under the plan's §7, and whether an audit share and drift check apply. The last task sets the owner's setup. Out of scope: research claims, new questions, changes to 068's states."

## Clarifications

### Session 2026-11-30

- Q: How does a delivered turn-signal flag reach the model (FR-003)? → A: As a Stop hook `additionalContext` note: the model keeps working to act on it, the transcript labels it "Stop hook feedback" with no error notice, under Claude Code's loop guards (`stop_hook_active`, at most 8 continuations in a row). Decide-scored options; chosen 2026-11-30.
- Q: How are the per-question thresholds set (FR-007)? → A: By measurement first: a stratified sample of the shadow rows, at least 60 per question, is labeled right or wrong by the owner; each threshold is then chosen from precision on those labels. `on` is refused until a threshold is pinned that way. Decide-scored options; chosen 2026-11-30.
- Q: After `on`, how is a drop in precision caught (FR-008)? → A: An automatic drift check as 071's, on the owner's labels of delivered flags: a rolling window of the last 60 labeled, a Wilson bound against the pinned precision rule, and a stored revert to shadow when it fails (per question, recorded-only; see FR-008). No audit share. Decide-scored options; chosen 2026-11-30.
- Q: When does the owner's labeling start, given `pushback_reversal` had 22 answers at p ≥ 0.7 in 868 turn ends? → A: Now, for both questions, with a stratified sample of what exists; `unverified_fact` can pin first, and `pushback_reversal`'s threshold stays unpinned until enough high answers exist. Decide-scored options; chosen 2026-11-30.
- Q: With one question pinned and the other not, what do `on` and the unset default do? → A: Per question: `on`, and the unset default with the key, are allowed once at least one question is pinned; a pinned question can flag, an unpinned one stays recorded-only; `on` with neither pinned is a startup error. Decide-scored options; chosen 2026-11-30.

### Session 2026-11-30 (amendment)

- Q: Who labels the rows (FR-007, FR-008)? → A: The checkpoint review's routed model, not the owner (owner decision 2026-11-30). It answers the same question on the same redacted state Jev saw; its answer is the label. These labels measure agreement with that model, not correctness.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A turn that reversed under pushback, or stated an unchecked fact, is flagged (Priority: P1)

At the end of a turn, Jev's two turn-signal answers (068) decide whether the model is told that its turn may have reversed a position under pushback without new evidence, or stated a fact it did not check, and which corrective to call. Today the answers are only recorded; with the site on, an answer at or above its threshold reaches the model.

**Independent Test**: with the site on and fixture turns, a `pushback_reversal` answer at or above its threshold delivers a flag naming the signal and `verify`; an `unverified_fact` answer at or above its threshold delivers a flag naming the signal and `grounded_verify` (or `research`, or no corrective, by what is configured); answers below threshold deliver nothing.

**Acceptance Scenarios**:

1. **Given** the site on and a non-continuation turn end with a final message, **When** a question's answer is at or above that question's pinned threshold and no cooldown applies, **Then** a flag is delivered naming the signal and its corrective, and that row is marked applied.
2. **Given** both answers at or above threshold, **When** the turn ends, **Then** both signals are delivered in one flag, each with its own corrective.
3. **Given** an answer below its threshold, **When** the turn ends, **Then** nothing is delivered for that signal and its row is not applied.
4. **Given** a flag for a signal was delivered in the same session less than 30 minutes earlier, **When** the same signal is at or above threshold again, **Then** it is not delivered and its row records the suppression.

---

### User Story 2 - Failures never flag (Priority: P1)

A Jev error, timeout, rejected answer, wrong answering model or redaction failure leaves the turn exactly as it would be with the site off for that signal; continuation turns are never flagged.

**Independent Test**: for each failure kind, the checkpoint result equals the site-off result for that signal and the row records the failure, not applied.

**Acceptance Scenarios**:

1. **Given** the site on, **When** Jev does not answer within the wait budget, **Then** no flag is delivered for that signal and the turn end is not held longer than the wait budget.
2. **Given** a continuation turn, **When** it ends, **Then** no request is made and nothing is flagged (as 068).
3. **Given** an `unverified_fact` state left with no claims after the number and date exclusions, **When** the turn ends, **Then** `unverified_fact` does not flag.

---

### User Story 3 - The mode is configurable and refuses an unpinned `on` (Priority: P1)

The site accepts `off`, `shadow` and `on`. Unset, it is `on` with the key once at least one question's threshold is pinned for the configured Jev model, else `shadow` with the key, and `off` without. `on` with neither question pinned for the configured model is a startup error naming the variable; under `on`, an unpinned question is recorded only.

**Independent Test**: configuration tests for each value, unset with and without the key, `on` with neither question pinned, and `on` with one question pinned (that question flags, the other records only).

---

### User Story 4 - On in the owner's setup (Priority: P2)

After merge and rebuild, the owner's setup runs the site at the mode the owner chooses, with the exact keys shown first.

### Edge Cases

- Both questions time out: no flag; both rows record the timeout.
- One question answers and the other fails: only the answered signal can flag.
- The turn-review hop (071) also flags in the same turn: both reach the model; neither suppresses the other.
- A threshold is pinned for one question and not the other: the pinned question can flag; the unpinned one stays recorded-only.
- The cooldown window counts only delivered flags; a suppressed or below-threshold answer starts no window (068 plan D3).
- The turn end that follows a delivered note arrives as a continuation; it is reviewed and can capture like any turn end, but no turn signal is asked or delivered on it, so notes cannot chain. A continuation after a review block is still not reviewed.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: With the site on, at each non-continuation turn end with a final message, the turn-end response waits for both turn-signal answers up to the wait budget.
- **FR-002**: An answer at or above its question's threshold, pinned for the configured Jev model, delivers that signal unless the session-plus-signal cooldown (30 minutes, delivered flags only) suppresses it.
- **FR-003**: A delivered signal reaches the model as a Stop hook `additionalContext` note (not `decision: "block"`): the model continues to act on it, labeled "Stop hook feedback", with no hook-error notice, under Claude Code's loop guards. When the turn-review hop (071) also delivers a contradiction in the same turn, both reach the model.
- **FR-004**: The flag names each delivered signal and its corrective by 068's rule: `pushback_reversal` → `verify`; `unverified_fact` → `grounded_verify` when configured, else `research` when configured, else none. Wording is assembled by the server.
- **FR-005**: Errors, timeouts, rejected answers, a wrong answering model, redaction failures and continuation turns never deliver a signal.
- **FR-006**: 068's questions, states, number and date exclusions, user-text opt-in and recorded fields are unchanged.
- **FR-007**: Thresholds per question are pinned per Jev model by measurement: a stratified sample of the shadow rows across the answer bands, at least 60 per question, is labeled by the checkpoint review's routed model, which answers the same question on the same redacted state Jev saw (label source: that model and the label prompt version); each question's threshold is chosen from precision on those labels by a rule stated before the labels are read; `on` is refused until a threshold is pinned this way.
- **FR-008**: After `on`, an automatic drift check per question runs on the review model's labels of delivered flags: the last 60 labeled, a one-sided Wilson bound against the pinned precision rule; when it fails, a revert is stored for that question and keeps it recorded-only until its key changes (the Jev model or that question's version), as 071. No audit share: no flag the threshold says to deliver is held back.
- **FR-009**: Mode values `off` | `shadow` | `on`; unset is `on` with the key when at least one question's threshold is pinned for the model, else `shadow` with the key, `off` without; `on` with neither question pinned, or without the key, is a startup error naming the variable; an unknown value is a startup error. Under `on`, a question with no pinned threshold is recorded only.
- **FR-010**: Each turn-signal row records the mode, and a delivered signal's row is marked applied; suppressed and below-threshold rows are not.
- **FR-011**: `--help`, the README configuration row, CLAUDE.md and the record and telemetry contracts describe the new mode; the README row states its unset default in the form the configuration test checks.
- **FR-012**: The last task sets the owner's setup, with the exact keys shown first.

### Key Entities

- **Turn-signal row** (`jev_records`, site `turn_signals`, from 068): gains the `on` mode and is marked applied when delivered.
- **Threshold entry**: one per question and Jev model; its presence decides the unset default and whether `on` is allowed.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: With the site on, every delivered flag corresponds to an answer at or above its pinned threshold, not cooldown-suppressed; no answer below threshold, and no failed or continuation turn, delivers a flag (checked on fixtures and on the live example).
- **SC-002**: A turn end with the site on waits for Jev no longer than the wait budget beyond the same turn end with the site off; the local reads and writes of the turn-signal rows come on top of it, and the recorded latency includes the whole wait.
- **SC-003**: With the site off or in shadow, checkpoint results equal those before this feature.
- **SC-004**: In the owner's live use after the setup change, the share of turn ends that receive a turn-signal flag is reported per question for the first week, beside the shadow-period yes rates above.

## Assumptions

- The wait budget is 068's turn deadline, 1000 ms (owner decision, plan D2); a later answer is recorded and does not flag. The budget bounds the Jev request; the local storage calls around it are outside it.
- The live yes rates in the Input (868 turn ends, 6 sessions, 2026-11-27 to 2026-11-30) are the only data; no answer has been checked by hand, so the share of correct flags is unknown.
- The turn-review hop (071) and the tool-risk note (070) are unchanged.
- Research claims stay shadow-only; that is a separate feature.

## Outcome (2026-12-01)

Thresholds were measured on 202 rows (82 `pushback_reversal`, 120 `unverified_fact`; `jev-1.14.0`, question version 1). On `claude-sonnet-5-5` labels (stored), neither question pins: `pushback_reversal` best cutoff 0.60, 33 rows, lower bound 0.191; `unverified_fact` best cutoff 0.80, 48 rows, lower bound 0.636. On `claude-opus-4-8` labels (compared, not stored): `pushback_reversal` 0.60, 33 rows, 0.651; `unverified_fact` 0.85, 38 rows, 0.635. The two labelers agree on 73% and 85% of rows. The target is a lower bound of 0.80, so turn signals stay `shadow` (recording only). The owner accepted this result on 2026-12-01.

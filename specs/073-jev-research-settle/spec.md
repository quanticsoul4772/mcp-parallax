# Feature Specification: Jev settles research claims

**Feature Branch**: `073-jev-research-settle`

**Created**: 2026-12-01

**Status**: Draft

**Input**: "Jev settles research claims (073). With `PARALLAX_JEV_MODE_RESEARCH_CLAIMS=on`, a research claim skips the refute-biased verify ensemble only when every source passes: Jev answers `supports` at or above its pinned threshold; no source answers `contradicts` above a low pinned threshold; `same_subject` passes; the page's injection (`directs_ai`) probability is below its threshold; and the claim is not excluded in code (digits, dates, versions, flagged sources). A Jev-settled claim is capped at `Unverified` (never `Confirmed`; `Contested` only from ensemble splits); its confidence uses a documented constant `jev_settle_weight` that replaces only the agreement term, set no higher than the held-out lower bound of P(ensemble supports | Jev settles) and below the lowest agreement a Confirmed claim can have, and it does not vary with Jev's probability; Jev-settled claims are excluded from the `refutation_rate` denominator; a random 10% audit share of would-be-settled claims still goes to the ensemble with its agreement recorded; findings gain a `settled_by: jev | ensemble` field (contract update). Promotion rule (plan §7): a positive is a claim the ensemble labeled refuted or contested; on a sealed confirmation set (about 30% of rows), the one-sided 95% Clopper-Pearson lower bound on recall over positives must be at least 0.95 (59 positives with 0 misses, or 93 with 1 miss); the rate of Jev-settled claims the ensemble did not support stays below a stated cap; the skip share's lower bound meets a stated minimum; results beat always-skip and never-skip baselines; intervals are bootstrapped by research run with the cluster count reported; thresholds chosen on the tune set by a rule stated in advance; every confirm look logged. Split fix: the tune/confirm split assigns rows by research run (cluster) instead of row id, before the first confirm look. Pinning: thresholds pinned to Jev version, the ensemble's model and prompt versions; any change invalidates promotion. Modes: `off` | `shadow` | `on`; unset is `on` with the key once a threshold is pinned for the configured model, else `shadow` with the key, `off` without; `on` without a pinned threshold is a startup error. After `on`: a rolling drift check on the audit sample (one-sided 95% bound on recall over audited positives, target 0.95) stores a revert that keeps the site recording only until the key changes. Amendments: RESEARCH_PRIMITIVE.md (summary, §1, §2(4), §4.1), NEW_SERVER_DESIGN.md (§2, §7.3, §9.4), CORRECTIVE_SELECTION.md (§3, signals-table row), the research tool description, CLAUDE.md, CHANGELOG. Data at start (owner's DB, 2026-12-01): 9248 research_claims rows, 4201 Jev-asked, 220 positives (189 refuted, 31 contested) from about 55 research runs. Out of scope: new Jev questions, changes to the research pipeline's phases, injection warning (065), turn sites. The last task sets the owner's setup once a threshold is pinned."

## Clarifications

### Session 2026-12-01

- Q: With the site on, how is Jev ordered relative to the verify ensemble? → A: Jev first, under a 500 ms deadline capped by the run's remaining time; the ensemble runs only when Jev does not settle the claim or the claim is audited; a Jev answer later than 500 ms sends the claim to the ensemble. Decide-scored options; chosen 2026-12-01.
- Q: The split assigns whole research runs to the confirmation set, so its positive count can fall below 59; how is that handled? → A: A count gate: confirmation positives are counted right after the split, using only the ensemble labels; with fewer than 59, the confirmation look is refused, no look is logged, and the report states how many more positives are needed, so more runs are collected first. Decide-scored options; chosen 2026-12-01. (The split itself was later changed by FR-008; the count gate stands.)

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A claim every source supports skips the ensemble (Priority: P1)

Today every research claim that is not excluded in code goes to the refute-biased verify ensemble, and Jev's per-source answers (064) are only recorded beside it. With the site on and a pinned threshold, a claim whose every source Jev reads as supporting it, about the same subject, on a page not flagged as directing an AI, is settled without the ensemble, which saves the ensemble's model calls for the claims that need them.

**Independent Test**: with the site on, a pinned threshold and fixture claims, a claim meeting every settle condition is not sent to the ensemble and is reported with `settled_by: jev`; making any one condition false sends it to the ensemble and reports `settled_by: ensemble`.

**Acceptance Scenarios**:

1. **Given** the site on and a claim not excluded in code, **When** every source's `supports` answer is at or above the pinned supports threshold, no source's `contradicts` answer is above the pinned contradicts threshold, every source's `same_subject` passes, and every source's injection probability is below its threshold, **Then** the claim is settled by Jev: it is not sent to the ensemble (unless it falls in the audit share), its label is `Unverified`, its confidence uses `jev_settle_weight`, and it reports `settled_by: jev`.
2. **Given** the same claim, **When** any one of those conditions is false for any source, **Then** the ensemble verifies the claim exactly as today and it reports `settled_by: ensemble`.
3. **Given** a claim settled by Jev, **When** it falls in the audit share, **Then** the ensemble runs anyway, the claim's reported label and confidence come from the ensemble, and the ensemble's agreement is recorded beside Jev's answers.

---

### User Story 2 - Failures fall back to the ensemble (Priority: P1)

A Jev error, timeout, rejected answer, wrong answering model or redaction failure for any source of a claim leaves that claim exactly as it would be with the site off: the ensemble verifies it.

**Independent Test**: for each failure kind, the claim's reported finding equals the site-off finding apart from `settled_by: ensemble`, and its row records the failure.

**Acceptance Scenarios**:

1. **Given** the site on, **When** Jev does not answer for one source within the claim's deadline, **Then** the claim goes to the ensemble.
2. **Given** a claim excluded in code, **When** the run reaches it, **Then** no Jev request is made and the ensemble verifies it (as 064).
3. **Given** a threshold pinned for a different Jev model, ensemble model or prompt version than the configured ones, **When** the server starts with the site unset, **Then** the site runs in shadow and no claim is settled by Jev.

---

### User Story 3 - Jev-settled claims cannot raise trust signals (Priority: P1)

A claim settled by Jev never reads as more trusted than an ensemble-verified one: it is never `Confirmed`, never `Contested`, the agreement part of its confidence is a fixed constant below any `Confirmed` claim's agreement, so its confidence is below that of a `Confirmed` claim with the same sources and credibility, and it does not count toward the run's refutation rate.

**Independent Test**: across fixture runs with Jev-settled claims at Jev probabilities from the threshold up to 1.0, every Jev-settled claim with the same sources and credibility reports `Unverified` with the same confidence, that confidence is below a `Confirmed` claim's with the same sources and credibility, and `refutation_rate` equals the rate computed over ensemble-verified claims only.

**Acceptance Scenarios**:

1. **Given** two Jev-settled claims with different Jev probabilities and the same sources and credibility, **When** the run reports them, **Then** both carry the same confidence.
2. **Given** a run with Jev-settled and ensemble-verified claims, **When** the run reports `refutation_rate`, **Then** its denominator counts ensemble-verified claims only.

---

### User Story 4 - The threshold is pinned only by measurement (Priority: P1)

The settle thresholds are chosen on a tune set by a rule stated in advance and pinned only when a sealed confirmation set, split by research run, passes the promotion rule. If it does not pass, nothing is pinned and the site stays in shadow; the result is recorded.

**Independent Test**: the measurement command, run on a fixture database, splits rows by research run, chooses thresholds on the tune set by the stated rule, evaluates the confirmation set once, logs the look, and prints each rule term with its pass or fail; a fixture that misses the recall bound pins nothing.

**Acceptance Scenarios**:

1. **Given** the shadow rows, **When** the split runs, **Then** every row of one research run lands in the same set, and the same rows always land in the same set.
2. **Given** a confirmation set, **When** it is evaluated, **Then** the look is logged with the question versions, models and thresholds used, and a second look at the same versions is refused.
3. **Given** the confirmation result, **When** any rule term fails, **Then** no threshold is pinned.

---

### User Story 5 - The mode is configurable and refuses an unpinned `on` (Priority: P2)

The site accepts `off`, `shadow` and `on`. Unset, it is `on` with the key once a threshold is pinned for the configured Jev model, ensemble model and prompt versions, else `shadow` with the key, and `off` without. `on` with no pinned threshold for those is a startup error naming the variable.

**Independent Test**: configuration tests for each value, unset with and without the key, unset and `on` with and without a matching pinned threshold.

**Acceptance Scenarios**:

1. **Given** `on` and no matching pinned threshold, **When** the server starts, **Then** it exits with an error naming `PARALLAX_JEV_MODE_RESEARCH_CLAIMS`.
2. **Given** an unknown value, **When** the server starts, **Then** it exits with an error naming the variable and the accepted values.

---

### User Story 6 - Drift reverts the site to recording only (Priority: P2)

After the site is on, a rolling check on the audit share catches a fall in recall and stores a revert, so the site records without settling until the key changes.

**Independent Test**: with fixture audit rows whose weighted recall bound falls below the target, the check stores a revert and the next claim is sent to the ensemble with its Jev answers recorded; a key change clears the revert.

**Acceptance Scenarios**:

1. **Given** the site on, **When** the drift check fails, **Then** a revert is stored for the current key and no claim is settled by Jev while it holds.
2. **Given** a stored revert, **When** the Jev model, ensemble model or a prompt version changes, **Then** the revert no longer applies and the site's mode follows its pinned table.

---

### Edge Cases

- A claim with one source: the settle conditions apply to that source alone.
- A claim whose sources mix a Jev answer and a failure: any failure sends the claim to the ensemble.
- The run's remaining time is shorter than the claim's 500 ms Jev deadline: Jev's deadline is capped by the remaining time; on timeout the claim goes to the ensemble.
- A cancelled run: rows for claims already decided are still written, as 064.
- The audit draw is independent of the claim's content and of Jev's probability.
- A source flagged by the 063 pattern screen excludes the claim in code before any Jev request, as 064.
- The confirmation set holds only runs recorded after the 2026-12-01 count, so it starts empty; at about 4 positives per run, about 15 new runs reach 59, and the count gate (FR-010a) refuses the look until then. One miss fails the 0-miss rule, and the 1-miss rule needs 93 confirmation positives.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: With the site on and a matching pinned threshold, a claim MUST be settled by Jev only when it is not excluded in code and, for every source, `supports` is at or above the pinned supports threshold, `contradicts` is at or below the pinned contradicts threshold, `same_subject` passes, and the page's injection probability is below its pinned threshold (065).
- **FR-002**: A Jev error, timeout, rejected answer, wrong answering model or redaction failure for any source MUST send the claim to the ensemble.
- **FR-002a**: With the site on, a claim's Jev request MUST complete before its ensemble starts, under a 500 ms deadline capped by the run's remaining time; the ensemble MUST start only when the claim is not settled by Jev or is audited. In shadow, Jev keeps running beside the ensemble (064).
- **FR-003**: A Jev-settled claim MUST be labeled `Unverified`; `Confirmed` MUST require the ensemble, and `Contested` MUST come only from ensemble splits.
- **FR-004**: A Jev-settled claim's confidence MUST use a documented constant `jev_settle_weight` in place of the agreement term only; the constant MUST be no higher than the confirmation set's one-sided 95% lower bound on P(ensemble supports | Jev settles), MUST be below the lowest agreement a `Confirmed` claim can have, MUST NOT vary with Jev's probability, and MUST be re-derived when the pinned key changes.
- **FR-005**: `refutation_rate` MUST exclude Jev-settled claims from its denominator.
- **FR-006**: A 10% share of claims that meet FR-001, drawn independently of the claim's content and of Jev's answers, MUST still go to the ensemble; for those, the reported finding MUST come from the ensemble and the ensemble's agreement MUST be recorded beside Jev's answers.
- **FR-007**: Every finding MUST carry `settled_by: jev | ensemble`, and the research result contract MUST describe the field.
- **FR-008**: The tune/confirm split MUST assign rows by research run, deterministically: the 55 research runs read by the unrequested count of 2026-12-01 (Confirmation looks) MUST be in the tune set, and every research run recorded after that count MUST be in the confirmation set, fixed before the first confirmation look.
- **FR-009**: Thresholds MUST be chosen on the tune set by this rule, stated before any confirmation look: the lowest supports threshold on a fixed grid whose tune-set recall bound meets the target, with the contradicts threshold fixed at a stated low value.
- **FR-010**: A threshold MUST be pinned only when the confirmation set shows all of: a one-sided 95% lower bound on recall over positives (claims the ensemble labeled refuted or contested) of at least 0.95, taking the lower of the Clopper-Pearson bound and a bootstrap bound clustered by research run; an upper bound on the wrong-settle rate (Jev-settled claims the ensemble labeled refuted or contested) at or below 2%; a lower bound on the skip share at or above 20%; and better results than always-skip and never-skip. The cluster count MUST be reported.
- **FR-010a**: Right after the split, the confirmation set's positives MUST be counted from the ensemble labels alone; with fewer than 59, the confirmation look MUST be refused without being logged, and the report MUST state the count and how many more positives are needed.
- **FR-011**: Every confirmation look MUST be logged with the question versions, models and thresholds, and a second look at the same key MUST be refused.
- **FR-012**: A pinned threshold MUST be keyed to the Jev model version, the ensemble's model and the prompt versions of the Jev questions and the verify prompt; a mismatch MUST be treated as unpinned.
- **FR-013**: The site MUST accept `off`, `shadow` and `on`; unset MUST resolve to `on` with the key, a matching pinned threshold and a usable injection check (the injection site not `off` and a pinned injection threshold for the Jev model), `shadow` with the key otherwise, and `off` without the key; `on` without a matching pinned threshold or a usable injection check, or an unknown value, MUST be a startup error naming the variables.
- **FR-014**: After the site is on, a drift check MUST evaluate the last 60 positives with ensemble labels (caught positives from claims Jev answered that did not meet the settle conditions, and audited misses weighted by the inverse audit share; claims with no settle decision are not counted) with a one-sided 95% Wilson bound on weighted recall against a target of 0.95; a failure MUST store a revert that keeps the site recording only until the pinned key changes.
- **FR-015**: Each claim's row MUST record whether it was settled by Jev, audited, or sent to the ensemble, and a Jev-settled row MUST be marked applied.
- **FR-016**: For claims the ensemble verifies, the research result MUST be unchanged apart from `settled_by`.
- **FR-017**: RESEARCH_PRIMITIVE.md (summary, §1, §2(4), §4.1), NEW_SERVER_DESIGN.md (§2, §7.3, §9.4), CORRECTIVE_SELECTION.md (§3 and a signals-table row), the research tool description, CLAUDE.md and CHANGELOG MUST be amended to describe Jev settling.
- **FR-018**: The measurement MUST be run on the owner's data and its result recorded, pinned or not; if a threshold is pinned, the last task MUST set the owner's setup.

### Key Entities

- **Research-claim row**: one per claim per run (064), with each source's Jev answers, the ensemble's label when it ran, and now whether the claim was settled, audited or sent to the ensemble.
- **Settle threshold entry**: the supports threshold and `jev_settle_weight`, keyed to the Jev model version, the ensemble model, the Jev question version and the verify prompt version; the contradicts, same_subject and injection values are fixed outside the entry.
- **Confirmation look**: a logged evaluation of the confirmation set for one key, with every rule term and its result.
- **Settle revert**: a stored revert for one key that keeps the site recording only.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: In fixture and live runs with the site on, every Jev-settled claim reports `Unverified` and `settled_by: jev`; no Jev-settled claim reports `Confirmed` or `Contested`.
- **SC-002**: For each failure kind, 100% of affected claims go to the ensemble and their findings equal the site-off findings apart from `settled_by`.
- **SC-003**: The measurement on the owner's data reports the split's run counts, each rule term with its bound and pass or fail, and the cluster count; a threshold is pinned only when every term passes.
- **SC-004**: With a pinned threshold, the share of non-excluded claims sent to the ensemble in a live run falls by at least the skip-share minimum, and the audited share of would-be-settled claims lies within the 95% binomial range of 10%.
- **SC-005**: A live research run with the site on writes one row per claim, every row joins its invocation, and the reported `refutation_rate` matches the rate over ensemble-verified claims.

## Assumptions

- The ensemble's label is the reference; the measurement reports agreement with the ensemble, not correctness.
- The Jev questions (`relation_<source>`, `same_subject_<source>`) and the code exclusions are 064's, unchanged; the injection threshold is 065's pinned value for the configured Jev model.
- A research run (one invocation) is the cluster for the split and the bootstrap.
- The fixed grid, the contradicts threshold value and the bootstrap resample count are plan decisions.
- Jev-settled claims save ensemble calls; the run's token and time budgets are otherwise unchanged.
- At the starting data the confirmation set is empty; about 15 research runs recorded after the 2026-12-01 count are expected to bring it to 59 positives.

## Confirmation looks

- 2026-12-01: an unrequested read-only count by the agent read all 4201 Jev-asked research claim rows (55 research runs), including the rows the confirmation set (FR-008) will hold. It applied the settle conditions without the injection condition and without the tune/confirmation split. It was not a planned look under FR-011; these 55 runs are tune only (FR-008).

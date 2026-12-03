# Feature Specification: Jev claim settling with firmer labels and a verifier-style question

**Feature Branch**: `074-jev-claim-labels`

**Created**: 2026-12-02

**Status**: Draft

**Input**: User description: "Jev claim settling with firmer labels and a verifier-style question (074). Goal: measure whether Jev can settle research claims under 073's promotion terms once labels are firmer and Jev's question matches the verifier's standard. 073's tune rule pinned nothing: on 55 tune runs (4,201 Jev-answered claims, 220 positives) the best one-sided 95% recall lower bound was 0.7996 at supports 1.00; 34 positives would be settled (23 refuted 0-2, 11 contested 1-1), Jev fully confident on all, 32 single-source; part of the gap may be label noise (split 2-pass votes, verifier strictness). Firmer labels: for measurement, each claim gets 4 refute-biased verifier passes instead of 2, and a rule for split votes (for example 2-2) is fixed before any data is seen. Revised question: a new claim question version (RESEARCH_CLAIM_QUESTION_VERSION 2) with a verifier-style supports criterion (do the excerpts explicitly establish every part of the claim?); the version 1 question is asked beside it so both are scored on the same labels. Data: fresh runs recorded after a new cutoff; tune/confirm split; 073's terms unchanged (0.95 recall bound, 59 positives or 93 for one miss, 2% wrong-settle cap, 20% skip-share minimum); the pin key gains a label-pass version. Out of scope: changing 073's rule; live settling before a pin; other Jev sites."

## Context

073 built Jev claim settling but could not turn it on: its tune rule found no supports threshold whose recall lower bound reached 0.95 (best 0.7996 at 1.00). The positives Jev would have settled had Jev fully confident on every check, were nearly all single-source, and included 11 claims the two-pass verifier split 1-1. Two causes are plausible and not separable on 073's data: the labels are noisy (two passes, split votes, a verifier that refutes whatever an excerpt does not explicitly establish), and Jev's `supports` question is more lenient than the verifier's standard. 074 addresses both on fresh data, with every rule fixed before any of that data is seen.

## Clarifications

### Session 2026-12-02

- Q: How are fresh runs split into tune and confirmation sets? → A: By time: the first runs after the start cutoff are tune runs until the tune set holds at least 59 positives for each question version; a second cutoff is then recorded, and every later run is a confirmation run.
- Q: Which research runs carry the extra label passes and both question versions? → A: Every research run while the research-claims site is in shadow with the Jev key set, until the 074 confirmation look is recorded; the extra work then stops on its own, with no separate switch. (Analyze, 2026-12-02: "the look" means both question versions' looks.) (Owner decision, 2026-12-02, after the cost note: an explicit `PARALLAX_JEV_074_MEASURE=off` stops the extra work.)
- Q: Which research depths count toward the measurement? → A: Every depth: each claim gets four votes from its live passes plus label-only passes (quick 1+3, standard 2+2, deep 3+1), and the report breaks results down by depth.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Firmer labels for the measurement (Priority: P1)

The owner wants Jev measured against labels that a coin flip cannot decide. Each research claim used in the measurement is labeled by four refute-biased verifier passes instead of two, and a split-vote rule, fixed before any data is seen, decides how a tie counts.

**Why this priority**: Without firmer labels, neither question version can be judged fairly; a pass or fail would partly reflect verifier noise.

**Independent Test**: On a fixture of claims with stored label passes, the measurement computes each claim's label from four passes and applies the split-vote rule; a 2-2 claim is labeled exactly as the rule says.

**Acceptance Scenarios**:

1. **Given** a measurement run, **When** a claim is verified, **Then** four label passes are recorded for it, and its measurement label follows the fixed rule.
2. **Given** a claim whose passes split 2-2, **When** the measurement reads it, **Then** it is treated as the split-vote rule states, the same way in the tune and confirm sets.

---

### User Story 2 - A verifier-style Jev question (Priority: P1)

The owner wants Jev asked the question the verifier actually answers: do the excerpts explicitly establish every part of the claim? A new claim question version carries that criterion, and the current question is asked beside it so the two can be compared on the same claims and labels.

**Why this priority**: The 073 misses show Jev reading excerpts as supporting claims the verifier rejects; aligning the criterion is the direct fix for that gap.

**Independent Test**: With fixture answers to both question versions for the same claims, the measurement scores each version separately against the same labels and reports both.

**Acceptance Scenarios**:

1. **Given** a measurement run, **When** Jev is asked about a claim, **Then** both the version 1 and version 2 questions are answered for every source, and each answer is recorded with its version.
2. **Given** stored answers for both versions, **When** the tune rule runs, **Then** it reports a separate result for each version.

---

### User Story 3 - A fresh, single-look measurement (Priority: P1)

The owner wants a clean yes or no: fresh research runs recorded by the 074 build, a tune/confirm split, 073's promotion terms unchanged, and one recorded confirmation look per key, where the key now includes the label-pass version.

**Why this priority**: Re-tuning on 073's runs, or looking more than once, would make any pass meaningless.

**Independent Test**: On a fixture database with runs from before the 074 build and runs on both sides of the tune mark, the tune rule reads only tune runs, the confirm step reads only confirmation runs, the count gate refuses below 59 positives, and a second look at the same key is refused.

**Acceptance Scenarios**:

1. **Given** runs recorded before and after the tune mark, **When** the measurement splits them, **Then** whole runs go to one side only.
2. **Given** a recorded look for a key, **When** the confirm step runs again for the same key, **Then** it is refused and records nothing new.
3. **Given** a version that passes every term, **When** its look is recorded, **Then** a pin entry for that version, label-pass version and models can be added by a later change; a version that fails any term pins nothing.

---

### Edge Cases

- A claim with fewer than four completed label passes (a pass failed or ran out of time): it is left out of the measurement, and the count is reported.
- A claim excluded in code or never sent to Jev: left out, as in 073 after #210.
- Jev answers one question version but not the other for a claim: the claim is measured only when version 1 answered, since its label passes start only then (plan D1); version 2 is scored on those claims where it also answered, and the report counts the claims each version left unanswered.
- The live research result must not change because of the extra label passes: what the caller sees comes from the normal ensemble.
- Both versions pass: version 2 is pinned, since its criterion matches the verifier's; version 1 is pinned only if it alone passes.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001a**: Every research run MUST be a measurement run while the research-claims site is in shadow with the Jev key set and the 074 confirmation looks for both question versions are not both recorded; once both are recorded, the extra label passes and the version 2 question MUST stop, with no separate switch. An explicit `PARALLAX_JEV_074_MEASURE=off` turns measuring off (no label passes, version 1 only); unset measures; any other value is a startup error naming the variable.
- **FR-001**: Measurement runs MUST record four refute-biased verifier label passes per claim, with the label pass's version, alongside the claim's Jev answers: the live ensemble's passes plus label-only passes making four at every depth (quick 1+3, standard 2+2, deep 3+1), so the live result is still computed from the normal ensemble passes alone.
- **FR-002**: The measurement label of a claim MUST be computed from its four passes by a rule fixed before any fresh data is seen: three or four passes refuting make it a positive, three or four supporting make it a negative, and a 2-2 split counts as a positive (a claim Jev must not settle), in both the tune and confirmation sets.
- **FR-003**: Claims with fewer than four completed label passes MUST be left out of the measurement and counted in the report.
- **FR-004**: A new claim question version (2) MUST ask whether the excerpts explicitly establish every part of the claim; Jev MUST be asked both version 1 and version 2 for each source in measurement runs, and each answer MUST be recorded with its version.
- **FR-005**: The measurement MUST use only runs whose rows carry the label-pass version, which only the build carrying FR-001 and FR-004 writes. Whole runs MUST be split by time: the first runs are tune runs until the tune set holds at least 59 positives for each question version; a second cutoff is then recorded, before any confirmation data is read, and every later run is a confirmation run.
- **FR-006**: The tune rule, count gate and confirmation terms MUST be 073's, unchanged: the lowest supports threshold on the 0.50-1.00 grid whose recall lower bound reaches 0.95; at least 59 confirmation positives; a recall lower bound of at least 0.95 (lower of Clopper-Pearson and the run-clustered bootstrap); a wrong-settle cap of 2%; a skip-share minimum of 20%; results beating the always-skip and never-skip baselines.
- **FR-007**: The measurement MUST report each question version separately, with a breakdown by research depth, and MUST record at most one confirmation look per key, where the key is the Jev model, the verify model, the question version, the verify prompt version and the label-pass version.
- **FR-008**: The live research result MUST be unchanged by the label passes: findings, labels and confidences come from the normal ensemble only.
- **FR-009**: 073's rule, its pin tables and its recorded results MUST be left unchanged.
- **FR-010**: Claims MUST NOT be settled live until a later change pins an entry from a passing look.

### Key Entities

- **Label pass record**: the four verifier votes for one claim in a measurement run, with the label-pass version.
- **Claim answers by version**: Jev's per-source answers to question version 1 and version 2 for one claim.
- **Confirmation look (extended key)**: 073's single recorded look, with the label-pass version added to its key.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Every claim in a measurement run has four label passes and answers to both question versions recorded, or is counted as left out with the reason.
- **SC-002**: The measurement report shows, for each question version, the tune result and (after the count gate passes) one recorded confirmation look, with every term's pass or fail.
- **SC-003**: A live research result from a measurement run matches what the same run would return without the label passes (findings, labels, confidences, refutation rate).
- **SC-004**: Collecting enough data takes no more than about 25 research runs at the 073 rate of Jev-answered positives, or the report states how many more are needed.

## Assumptions

- The split-vote rule and the label-pass size are fixed in clarify and written into the spec before the build that records fresh data.
- The research claim question version 1 stays as 073 defined it; version 2 reuses its per-source structure with a stricter supports criterion.
- Measurement runs use the owner's existing research configuration (standard depth, the configured verify model) apart from the extra label passes.
- 073's measurement code is extended, not replaced; the label-pass version is a new constant, and the tune mark is recorded in the database.
- Extra Jev requests per claim (two question versions) stay within the per-process request cap.

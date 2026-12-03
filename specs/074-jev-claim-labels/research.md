# Research: 074 Jev claim labels

## R1 Label passes run through a cloned research verify mode

- **Decision**: clone the research verify mode with `ensemble_k` = 4 minus the live passes that completed and run it on the same claim and excerpts after the live verify.
- **Rationale**: the caller-facing `passes` argument only lowers the configured count (028), so it cannot add passes; a cloned mode reuses the same refute-biased template and schema. The research verify template has no lens slot, so the extra passes are the same prompt sampled again, matching the live passes.
- **Alternatives**: raising the live ensemble to four (changes the live result; rejected in clarify); a separate four-vote pass (twice the extra cost; rejected in clarify).

## R1a Label passes stay outside the run's limits

- **Decision**: label passes run on their own concurrency pool, outside the run's deadline and token ceiling, metered separately; the call waits for them, under their own time limit, only before recording rows and returning (owner decision, 2026-12-02).
- **Rationale**: FR-008 forbids the label passes from changing the live result; counting them against the deadline or ceiling could stop runs early with fewer claims, and holding claim permits would delay live verification.
- **Alternatives**: a background task after the result is returned (rows would wait on or be updated after it, and label data is lost on a restart); counting them against the limits (breaks FR-008).

## R2 Four-vote label and the 2-2 rule

- **Decision**: 3-4 refuting is a positive, 3-4 supporting a negative, 2-2 a positive (clarify answer).
- **Rationale**: conservative for recall, the same direction as 073's contested claims, fixed before data.
- **Alternatives**: leaving ties out; counting ties as negatives (both rejected in clarify).

## R3 Version 2 in the same Jev request

- **Decision**: a separate version 2 request per claim beside version 1's unchanged request, over the same redacted state (changed after the 074 review, finding 10).
- **Rationale**: one request keeps the per-process cap and the cost per claim near 073's; both versions see the identical redacted state, so the comparison is fair. Jev answers each question independently.
- **Alternatives**: two requests per claim (doubles requests against the cap of 4 in flight); version 2 only (loses the comparison on the same labels); one shared request (the first choice, dropped because version 2's questions might shift version 1's answers, which 073's future look reads).

## R4 Measuring window without a switch

- **Decision**: measuring while shadow, key set, and not both versions' 074 looks recorded; looked up once per run; an explicit `PARALLAX_JEV_074_MEASURE=off` turns it off (owner decision, 2026-12-02).
- **Rationale**: the project's no-opt-in rule (2026-11-27) and the clarify answer; the window closes itself when the looks are recorded.
- **Alternatives**: an opt-in switch (rejected); an explicit off with measuring on by default (adopted 2026-12-02 after the cost note); no end (cost with no use; rejected).

## R5 Split by time with a recorded tune mark

- **Decision**: the first run carrying `label_pass_version` 1 starts the data; a tune mark is written when both versions have at least 59 tune positives; runs not in the mark's tune-run list confirm.
- **Rationale**: the clarify answer; the mark fixes the tune set before any confirmation run is read, and whole runs stay on one side.
- **Alternatives**: a hash split; a fixed run count (both rejected in clarify).

## R6 Extended look key

- **Decision**: add `label_pass_version` to `jev_confirm_looks` (default 0 for 073's rows) and its unique index.
- **Rationale**: 074's labels differ from 073's, so a 074 look is a different measurement; the default keeps 073's recorded rows and lookups valid.
- **Alternatives**: a separate table (duplicates 073's look logic).

## R7 Rows without label-pass data

- **Decision**: 073-era rows and rows with fewer than four votes are left out of 074's measurement and counted.
- **Rationale**: FR-003 and FR-005; the start constant already excludes 073's runs, and the count makes failures visible.

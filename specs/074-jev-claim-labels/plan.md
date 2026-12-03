# Implementation Plan: 074 Jev claim labels

**Branch**: `074-jev-claim-labels` | **Date**: 2026-12-02 | **Spec**: [spec.md](spec.md)

## 1. Summary

While 074 is measuring, every research run in shadow with the Jev key set records two more things per claim: label-only refute-biased verify passes that bring each claim to four votes (quick 1+3, standard 2+2, deep 3+1), and Jev's answers to a version 2 claim question beside version 1, in a separate request sent after version 1 answers. New `jev_backtest` commands tune and confirm each question version against the four-vote labels, on fresh runs split into a recorded list of tune runs and the rest. The live research result is unchanged, and nothing settles live until a later change pins an entry.

## 2. Technical context

- **Language and stack**: Rust 1.100 (MSRV 1.94), the existing crates; no new dependency.
- **Touched areas**: the research pipeline's claim verification, the Jev claim shadow and questions, the claim label, the measurement module, the confirm-look storage, a new tune-mark table, the backtest commands.
- **Testing**: test first, `MockModelClient`, `MockClassifier`, in-memory SQLite, fixture rows; the full gate before each commit.
- **Constraints**: the live result must not change (FR-008); 073's rule, tables and records stay as they are (FR-009); at most 4 Jev requests in flight per process (while measuring, a claim's version 2 request goes out only after its version 1 request answers, so a claim holds one at a time).

## 3. Constitution check

`.specify/memory/constitution.md` is still the template placeholder, so there are no ratified principles to check. The project rules in CLAUDE.md apply: no opt-in features (measuring is on by default and ends when the looks are recorded; an explicit `off` turns it off), loud configuration errors, no silent fallbacks, files under 500 lines for new modules.

## 4. Decisions

- **D1 Label passes.** After a claim's live verify, while measuring (D4) and only when the claim's Jev row is an answered call, the pipeline runs 4 minus the live passes that completed more passes through the same research verify mode (a clone with `ensemble_k` set to that count), with the same claim and excerpts. The live verdict, support and confidence come from the live run only. The extra votes are added to the claim row's label as four-vote counts with `label_pass_version` 1; their tokens are metered like the live verify's. A label-pass failure leaves the claim with fewer than four votes, so it is left out of the measurement (FR-003) and the live result is unaffected. The label passes run on their own pool of at most 2 claims at a time, never holding the run's claim permits, and make at most 1 model call at a time while the run's live work is going on and at most 3 at a time during the wait after the live result is ready (owner decision after the 074 review, 2026-12-02); on claude_cli they take a CLI process only when one is free and no other call is queued for one, holding at most the cap minus one processes but at least one, so at a cap of 1 a live call can wait for one label call to finish, and their time and tokens are kept out of the run's deadline and token ceiling and metered separately, as Jev's are (owner decision, 2026-12-02); the live research work never waits on them, so it cannot stop earlier because of them. The call waits for outstanding label passes, for at most 120 seconds from when the live result is ready, only before recording its rows and returning; label passes still running then are abandoned, leaving their claims with fewer than four votes, so it can take longer to return. If the live run failed, outstanding label passes are aborted at once instead (review finding 4).
- **D2 Measurement label.** From four votes: 3 or 4 refuting is a positive, 3 or 4 supporting is a negative, 2-2 is a positive. Rows with fewer than four votes, or without `label_pass_version`, are left out of 074's measurement and counted.
- **D3 Question version 2.** `research_claim_questions` gains a version 2 relation question per source whose `supports` option reads "The excerpts explicitly establish every part of the claim", with the same option order (`says_nothing`, `contradicts`, `supports`). While measuring, each claim gets two Jev requests over the same redacted state: version 1's request exactly as in 073 (`relation_n`, `same_subject_n`) and a separate version 2 request (`relation2_n`), both recorded on the claim's one row, each answer with its version (review finding 10); `same_subject` comes from version 1. Outside the window, requests carry version 1 only, as in 073.
- **D4 Measuring window.** A run is a measurement run when research claims are in `shadow`, the Jev key is set, and the 074 looks (`jev_confirm_looks` rows with `label_pass_version` 1) for both question versions do not both exist for the configured Jev and verify models. The handler looks this up once per run, as 073 does for the revert; a failed lookup counts as measuring, since the extra work only adds rows. An explicit `PARALLAX_JEV_074_MEASURE=off` makes no run measure (owner decision, 2026-12-02, after the cost note); unset measures; any other value is a startup error naming the variable.
- **D5 Split.** 074's data starts at the first run whose rows carry `label_pass_version` 1, which only the 074 build writes, so no start constant is needed. `research-claims-074-threshold` treats those runs as tune runs until it can fix a tune set with at least 59 positives for each version; it then writes a tune mark to a new `jev_tune_marks` table, recording the tune runs' ids and the newest tune run's time. Exactly those runs are tune runs; every other run is a confirmation run (074 review, 2026-12-02). Before a mark exists, the confirm command refuses.
- **D6 Look key.** `jev_confirm_looks` gains `label_pass_version INTEGER NOT NULL DEFAULT 0`; 073's rows read 0, and the unique index is rebuilt over (site, jev_model, big_model, question_version, verify_prompt_version, label_pass_version). The confirm look runs once per question version (two keys).
- **D7 Commands.** `jev_backtest research-claims-074-threshold` prints each version's tune progress and writes the tune mark once both versions have 59 tune positives; `research-claims-074-confirm` runs the count gate and one look per version, each with every term's pass or fail and a breakdown by depth. 073's commands are unchanged. If a version's tune rule pins nothing, the confirm command records a closing look for it instead (passed false, the tune result's numbers, no confirmation data read), so the measuring window can close (owner decision, 2026-12-02).
- **D8 Pins.** The settle threshold table gains `label_pass_version` in its entry and key; it stays empty. If both versions pass, a later pin PR pins version 2; version 1 is pinned only if it alone passes. That pin PR also adds `label_pass_version` to the drift-revert key (`ClaimRevertKey`), so a 074 pin never shares 073's revert rows (074 review finding 10).

## 5. Project structure

- `src/research/pipeline.rs`: label passes after the live verify while measuring (D1), measuring flag from the handler.
- `src/research/label_pass.rs` (new): running the label-only passes and folding their votes into the label.
- `src/jev/questions.rs`: the version 2 relation question (D3).
- `src/jev/shadow/claim.rs`: asking both versions while measuring; `claim_label` gains four-vote fields.
- `src/jev/claims_measure.rs` and a new `src/jev/claims_measure_074.rs`: four-vote labels, per-version items, time split with the tune mark, per-depth report.
- `src/storage/jev_confirm_look.rs`: the `label_pass_version` column and index (D6).
- `src/storage/jev_tune_mark.rs` (new): the tune-mark table.
- `src/jev/policy/settle.rs`: `label_pass_version` in the threshold entry and key (D8).
- `src/server.rs`: the per-run measuring lookup (D4).
- `examples/jev_backtest/claims_074.rs` (new) and `main.rs`: the two commands (D7).
- Contracts, README, CLAUDE.md, CHANGELOG.

## 6. Process

Test first for every change; the full gate before each commit; an independent review of the diff; the live acceptance example; the PR. Collecting runs, fixing the tune set, the confirmation looks and any pin are later steps, each asked first.

## 7. Live acceptance (2026-12-03)

T022 ran one standard question on claude_cli inside and outside the measuring window. Every assertion passed: live time was 359.7 s measuring against 351.3 s plain (limit 1.25x plus 60 s), and all 126 answered measuring claims with a label carry the 074 fields and version 2 answers. Only 45 of the 126 reached four votes. A claim's label passes run as one verify run whose votes arrive together when it returns: 81 claims got no label votes (their run had not returned by the 120 s wait, or failed; the run's warnings were not kept), and none reached three, although a label run that completes with one of its two passes would give three. The label passes used 263,430 input and 31,381 output tokens ($0.34 estimated). At this rate about 36% of answered claims count per run, so collecting 59 positives per version takes roughly three times the runs that full completion would. The owner kept the pace (2026-12-03) to protect live time and reply time.

After the 074 review fixes, the acceptance ran again on 2026-12-03 and passed every assertion: live time 400.3 s measuring against 387.6 s plain (limit 1.25x plus 60 s), 146 answered measuring claims, every one with answered version 2 entries now that version 2 is sent after version 1 answers, and no row with an unknown cost. 41 of the 146 reached four votes (28%, against 36% with 126 claims before): with a fixed label pace and wait, a run with more claims completes a smaller share.

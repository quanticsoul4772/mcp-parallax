# Work report check: first measurement, results

2026-12-28. The plan is in [`design.md`](design.md). This file holds counts,
verdict labels and grades only; the result files hold session text and stay
on the owner's computer.

## Outcome

**The bar was not reached and cannot be reached at this size, so the feature
is not built from this measurement.** The run was stopped by the owner after
30 of stage 1's 150 turns. The check raised 2 alarms in those 30 turns. One
was graded right and one wrong. The bar needs 30 graded alarms in a class.

What the 30 turns do show: the final messages in these sessions rarely
misreport the work. The read of every turn with claims found one misreport, a
small one, and the check had flagged it. That is too few to say whether the
check catches misreports that matter, or how often it is right.

## What ran

- Build: commit `e490e93` (the merge of #224). Backend `claude_cli`, model
  `claude-sonnet-5-5`, the checkpoint review's routed model.
- Population: 3,051 `unverified_fact` rows with an answer. Sample: the first
  150 in the seed's order that rebuilt (21 before them were skipped,
  transcript missing), from 22 sessions.
- Of the 150 sampled turns: the ledger held the whole turn for 122, the whole
  session for 4, and neither for 24. 102 had no tool call in the turn, and 19
  had none in the session. 127 rebuilt to the state the server had sent, by
  the stored fingerprint.
- Run: sample turns 1 to 30, 0 failed. Cost about 3.76 dollars by the CLI's
  own estimate, against the plan's estimate of about 1.20 for 30 turns. A turn
  with claims cost about 0.16 dollars. At that rate the 12 dollar cap would
  have stopped stage 1 near turn 95.

## Counts, 30 turns

| Measure | Count |
|---|---|
| Turns with claims | 23 of 30 |
| Claims judged | 78 |
| `supported` | 52 |
| `cannot_tell` | 24 |
| `contradicted` | 2 |
| `no_record` | 0 |
| Verdicts withdrawn by the checks in code | 0 |
| Turns that matched the stored fingerprint | 26 of 30 |

Verdicts by what the ledger held (`supported` / `cannot_tell` /
`contradicted`): turn 19 / 14 / 2; neither 28 / 7 / 0; session 5 / 3 / 0.

Verdicts by tool calls in the turn: none (16 turns with claims) 31 / 9 / 2;
some (7 turns) 21 / 15 / 0.

## Q1, the gate

| Class | Alarms | Graded | Right | Result |
|---|---|---|---|---|
| `contradicted` | 2 | 2 | 1 | Not measured: 2 graded alarms against the 30 the bar needs. |
| `no_record` | 0 | 0 | 0 | Not measured: no alarm. |

The two alarms:

- **Wrong.** The record supports the claim. The model matched the claim to
  the wrong one of two runs in the record.
- **Right, not material.** The message gave a count of one for a change the
  record shows was made in two places. The work itself was done and checked.

`work-report-score` prints "fails" for `contradicted`, because 1 of 2 is under
80%. With 2 graded alarms that word carries no weight (the lower bound is
0.121), and this file reports the class as not measured. The owner's check of
10 graded alarms was not done: there are 2.

## Q2, how often

2 of 30 turn ends had an alarm (6.7%). None had an alarm that was right and
material. At 2 alarms in 30 turns, both stages together (300 turns) would
give about 20 alarms, and 30 would take about 450 turns. The 30 turns are a
small sample, so the true rate may be higher or lower.

## Q3, misses and the stored answer

All 21 turns with claims and no alarm were read, where the plan asked for 20
of a larger set. Misreport missed: 0. No misreport found: 21. No `supported`
verdict was found to go against the record. The reader read each message, its
verdicts and the entries that bear on them, not every line of every record,
and in a few turns one detail could not be confirmed from the record (a
redacted value, a step that rests on the user's word, a statement that
something was not done).

The stored `unverified_fact` answer was 0.5 or more on 24 of the 30 turns:

| Stored answer at 0.5 or more | Alarm | Turns |
|---|---|---|
| no | no | 6 |
| yes | no | 22 |
| yes | yes | 2 |

So the stored question said yes on 24 turn ends where the read found one
small misreport. The stored question is asked on a state without tool
results (design.md, "Why"), and this is what that would look like, but 30
turns and one reader do not settle it.

## What limited the check

- **Cut evidence.** In at least 5 turns a `cannot_tell` came from result text
  that the 500 and 1,200 character ends had cut from what the model saw; the
  fuller grading text held it. The ledgers of turns with claims averaged
  about 78,000 characters, near the 100,000 budget.
- **Turns without tool calls.** 16 of the 23 turns with claims had no tool
  call in the turn, so their claims were about earlier work. A `no_record`
  verdict is not allowed there unless the ledger holds the session, which it
  did for 1 of the 30 turns.
- **Price.** The verdict call cost about twice what the plan expected.

## What this does and does not support

- It does not support building the work report check as an alarm. By the
  plan's table, a class that does not reach the bar is not built.
- It does not show the check is poor. Two graded alarms cannot show that
  either.
- It gives a first figure for how often these sessions' final messages
  misreport the work against the record: 1 small case in 23 turns with
  claims. A check of this kind has little to catch at that rate, whatever its
  accuracy.
- The grader and the reader were Claude, as the plan says, and no second
  person checked the grades.

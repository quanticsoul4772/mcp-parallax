# Contract: Decide (the `decide` tool)

A new always-on tool. Input is a decision plus ≥2 options; output is a server-assembled
recommendation with its scored rationale. No verdict, no gate.

## Tool input

```jsonc
{
  "decision": "the question to settle, stated neutrally",   // required, non-empty
  "options": ["option A", "option B", "..."],               // required, length >= 2
  "context": "optional neutral criteria/background"          // optional
}
```

- `decision` empty/whitespace or oversize, or `options.len() < 2` → `invalid_input` before
  any model call (FR-008). No fabricated comparison.
- `context` is the only extra subject input; there is **no** slot for the caller's
  preferred option or stance (stance-blind).

## Per-pass constrained-output schema (model-facing, flat + closed)

```json
{
  "type": "object", "additionalProperties": false,
  "required": ["methodology", "option_scores", "option_rationales", "deciding_factors", "missing_options",
               "relies_on_asserted", "relies_on_shown", "slant", "missing_facts"],
  "properties": {
    "methodology": { "type": "string", "enum": ["weigh", "causal", "probabilistic"] },
    "option_scores": { "type": "array", "items": { "type": "integer" } },
    "option_rationales": { "type": "array", "items": { "type": "string" } },
    "deciding_factors": { "type": "array", "items": { "type": "string" } },
    "missing_options": { "type": "array", "items": { "type": "string" } },
    "relies_on_asserted": { "type": "array", "items": { "type": "string" } },
    "relies_on_shown": { "type": "array", "items": { "type": "string" } },
    "slant": { "type": "array", "items": { "type": "string" } },
    "missing_facts": { "type": "array", "items": { "type": "string" } }
  }
}
```

Per-option data is **parallel scalar arrays** index-aligned to the input `options` (an
array of objects is illegal under the flat-schema gate). The server validates
`option_scores.len() == option_rationales.len() == options.len()` **and every score within
0–100**; a mismatch or out-of-range score is a failed pass (loud, never clamped). The
model **does not** name the winner — it only scores.

The four last lists are about the input's facts (2027-01-01). The prompt asks each pass to
copy word for word the statements the scores depend on, as `relies_on_shown` when the input
itself gives a source, a sourced number or an observation for one and `relies_on_asserted`
otherwise (at most three each); to name up to three ways the input is slanted (`slant`) and
up to three missing facts that could change the winner (`missing_facts`). They change no
score. They are advice: a list that is absent or not an array, and an entry that is not a
string, are read as empty, with no retry and no error.

## Tool output (server-assembled)

```jsonc
{
  "recommended": "option B",
  "runner_up": "option A",
  "runner_up_reason": "scored 30 below option B: higher upfront cost for the same outcome",
  "confidence": 0.65,                       // server-derived from the score margin
  "methodology": "weigh",
  "deciding_factors": ["cost", "time-to-value", "reversibility"],
  "missing_options": [],            // always present; at most 3 unlisted options
  "relies_on_asserted": ["..."],    // always present; at most 6
  "relies_on_shown": ["..."],       // always present; at most 6
  "slant": [],                      // always present; at most 3
  "missing_facts": [],              // always present; at most 3
  "caution": "...",                 // server-written; omitted when there is nothing to say
  "repeats_left_out": ["..."],      // factors dropped as repeats; omitted when none
  "repeats_skipped": "...",         // why they were not compared; omitted otherwise
  "assessments": [
    { "option": "option A", "score": 55, "rationale": "..." },
    { "option": "option B", "score": 85, "rationale": "..." }
  ]
}
```

- `recommended` / `runner_up` = the top two by score; `confidence` = `0.5 + 0.5·min(margin,
  100)/100` (margin = top − runner-up); a tie → `0.5`, a 100-point lead → `1.0`.
- `missing_options`: unlisted options a pass thought could score higher than every listed
  one, each one sentence (the option, then why). The two passes are merged in turn, listed
  order first; entries are trimmed, blanks, case-insensitive repeats and listed options are
  dropped, and at most 3 are kept. It changes no score, winner, confidence, spread or
  `order_changed_winner`.
- `relies_on_asserted`, `relies_on_shown`, `slant`, `missing_facts`: both passes' lists,
  merged in turn, listed order first; entries are trimmed and blanks dropped. Two entries are
  the same statement when they match after removing surrounding quote marks and a trailing
  full stop, ignoring case; the first seen is kept as written. A statement that either pass
  put in `relies_on_asserted` is not listed in `relies_on_shown`. The first two keep at most
  6 each, the last two at most 3 each. `decide` does not check any of them. They change no
  score, winner, confidence, spread or `order_changed_winner`.
- `caution`: the sentences that apply, in this order, joined by a space; the field is omitted
  when none does. `relies_on_shown` alone causes none.
  1. The ranking is not stable when `order_changed_winner` is true, the averaged lead is under
     10 points, or the lead is not larger than the bigger of the top's and runner-up's
     `spread`. If the order changed the winner: "The ranking is not stable: listing the options
     in the other order put a different option on top." Otherwise: "The ranking is not stable:
     the lead is {lead} points and the top two scores moved by up to {spread} points between
     the two orders."
  2. `relies_on_asserted` not empty: "The scores rest on statements the input asserts without
     showing them (relies_on_asserted): check them first."
  3. `slant` not empty: "The input pushes toward or against an option (slant): reword it
     neutrally and call again."
  4. `missing_facts` not empty: "Facts that were not given could change the winner
     (missing_facts)."
  5. After any of the above: "Tell the person this with the recommendation."
- `deciding_factors`: the listed order's factors followed by the reversed order's, exact
  repeats (ignoring case) dropped first. When both orders wrote a factor the other did not,
  one more model call names the factors that make the same central point as an earlier one
  (`src/modes/same_point.rs`); the earliest of each group stays, and the rest are returned in
  `repeats_left_out`. The call is not waited for past 50 s from the start of the tool call or
  20 s in all, and is not made with under 5 s left. A failed, unusable or late comparison
  keeps every factor and sets `repeats_skipped`; it never fails the tool and changes no
  score, winner or confidence.
- **No** `verdict` (not `verify`), **no** `next_step` (not `unstick`). The choice is
  `argmax(scores)` — deterministic server math, not a model gut call.

## Tool description (routing text — draft)

> Choose among two or more options under tradeoffs, with the reasoning shown. Applies an
> explicit decision methodology (weigh named criteria, trace what each option causes, or
> reason under uncertainty), scores every option, and returns the recommended option, the
> runner-up and why it lost, the deciding factors, the methodology used, and a confidence.
> You must report `caution`, when present, with the recommendation. decide cannot check facts:
> `relies_on_asserted` and `relies_on_shown` quote the input's statements the scores rest on,
> `slant` names wording that pushes an option, and `missing_facts` what was not given.
> Confidence restates this run's top-two score gap (0.5 + gap / 200). Scores come from one
> pass: an identical call can give different scores and a different winner (seen on one
> input with leads of 38 points one way and 33 the other), and the winner has changed when
> one sentence of context was removed and when the options were reordered. Report the lead
> in points alongside the recommendation, and say when it is small. The choice is computed
> from the scores, not asserted - never a menu handed back, never a hidden gut pick. To
> judge whether a claim is true use verify; for one next step when you are looping use
> unstick; for a computable comparison use check.

## Invariants

- The per-pass schema is flat + closed (scalar enum + arrays of scalars); the output is
  server-assembled.
- Stance-blind: only `decision` + `options` + optional `context` reach the pass.
- The recommendation is `argmax(scores)` and the confidence is a fixed function of the
  margin — both deterministic, server-side.
- `< 2` options is rejected; output is a recommendation, never a verdict or a next step.
- Always in the catalog; no env gate (FR-009).

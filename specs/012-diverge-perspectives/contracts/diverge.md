# Contract: Diverge (the `diverge` tool)

A new always-in-catalog tool. Input is a problem statement; output is a server-assembled
set of distinct framings. No verdict, no gate.

## Tool input

```jsonc
{
  "problem": "the framing the caller is anchored on, stated neutrally",  // required, non-empty
  "context": "optional neutral background the passes may consult",       // optional
  "already_have": ["ideas to keep out of the answer"]                   // optional
}
```

- `problem` empty/whitespace or oversize → `invalid_input` before any model call (FR-008).
- `context` and the `already_have` ideas are the only extra inputs a pass sees; blank ideas
  are ignored, and all of it counts toward `INPUT_MAX_CHARS`. There is **no** slot for the caller's
  stance, preferred framing, identity, or history (stance-blindness is structural, FR-005).

## Per-pass constrained-output schema (model-facing, flat + closed)

```json
{
  "type": "object", "additionalProperties": false,
  "required": ["common_framing", "framing", "implication", "number_phrases"],
  "properties": {
    "common_framing": { "type": "string" },
    "framing": { "type": "string" },
    "implication": { "type": "string" },
    "number_phrases": { "type": "array", "items": { "type": "string" } },
    "nothing_new": { "type": ["string", "null"] }
  }
}
```

A pass writes `common_framing` first (the schema lists it before `framing`): the framing of
this problem most reviewers would offer whatever their angle, with no numbers in it. Its
`framing` must then rest on a different central insight and lead to a different kind of
action.

A pass given `already_have` ideas may return an empty `framing` with its reason in
`nothing_new`. Without ideas an empty `framing` is a failed pass.

## The comparison call

After the near-copies are dropped in code, **one** more call compares what is left: the
framings with each other and, when `already_have` is given, with the listed ideas. It is
made when two or more framings are left, or one or more with a list; otherwise there is no
call. It returns `{ "repeats": ["F2=I5", "F4=F1"] }` (framing 2 repeats idea 5, framing 4
repeats framing 1), both numbered from 1 in the order listed.

- Of two framings the earlier stays, whichever way round the pair is written. A framing
  that repeats a dropped framing is dropped too.
- A framing that repeats both an idea and a framing is reported with the idea.
- A reply with any entry that names something not listed, or a framing equal to itself, is
  rejected whole. Without ideas, `I1` is not listed.

The lens is **not** in the schema — the server assigns `LENSES[i % len]` to pass `i` and
labels the perspective with it (FR-003).

## Tool output (server-assembled)

```jsonc
{
  "perspectives": [
    { "lens": "invert", "framing": "...", "implication": "...",
      "numbers": [
        { "number": "10", "source_phrases": ["a refill has a cooldown of 10"], "unsourced": false },
        { "number": "40", "source_phrases": [], "unsourced": true }
      ] }
    // ... up to one per lens
  ],
  "nothing_new_reason": null,
  "common_framing": "...",
  "left_out": [
    { "lens": "actor", "reason": "repeats an idea in already_have",
      "framing": "...", "repeats": "the listed idea" },
    { "lens": "horizon", "reason": "repeats the framing of the invert lens",
      "framing": "...", "repeats": "the invert lens's framing" },
    { "lens": "class", "reason": "the pass's own reason", "framing": null, "repeats": null }
  ],
  "repeat_check_skipped": null,
  "passes": 5,
  "lenses_not_run": []
}
```

- `perspectives`: the **deduplicated** set, in pass order, ≤ `k` distinct (FR-004). Near-
  identical framings (token-Jaccard ≥ 0.8) are dropped in code, rewordings by the
  comparison call; the earliest is kept.
- `common_framing`: always present. The first completed pass's non-blank `common_framing`
  in lens order, trimmed. Null when `already_have` had a non-blank entry (it could be one of
  the listed ideas), or when no pass stated one. It is not a perspective and takes no part
  in the repeat comparison. It costs no extra model call.
- `numbers`: every number the framing or implication states. A phrase from the pass is
  listed only if it occurs in `problem` or `context` and holds that number there. When none
  is, and `problem` and `context` together state the number exactly once, with the same `%`
  or currency sign (or none) as every statement of it in the framing and implication,
  `source_phrases` holds the clause around it. Clauses end at `. ; : , ! ?` and line breaks,
  but not at a `.` or `,` inside a number. The clause must say more than the number and be
  no longer than 300 characters. Otherwise the number is `unsourced`. The words "percent"
  and "dollars" are not signs. The server does not judge whether a phrase was read
  correctly.
  A number that the framing and implication write only in words is held to one more rule, for
  the pass's phrases and the clause alike: the word right after it must also occur in the
  phrase, ignoring case and a final `s`, and `percent` also matches a `%` sign (for such a
  number the clause's `%` then counts as the same sign). A word parted from the number by
  punctuation other than hyphens, quote marks, `(`, `*` or `_` does not follow it. With no
  following word the rule does not apply; with several statements of the value, any one of
  their following words will do; a value also written in digits is treated as digits. When no
  phrase passes, the number is `unsourced`.
- `left_out`: every lens that ran and has no perspective: its framing repeated another
  lens's or a listed idea (`repeats` holds that text), or it found nothing beyond the list.
  `nothing_new_reason` is set exactly when `perspectives` is empty, which needs a list.
- `repeat_check_skipped`: why the comparison call failed; the framings it was to compare
  were then kept.
- `passes`: how many passes completed, including those that found nothing new.
- `lenses_not_run`: lenses never assigned to a pass because the pass count was below the
  number of lenses, in lens order. Empty when all were assigned; a lens whose pass failed
  or whose framing was deduplicated is not listed.
- `k` is `DIVERGE_ENSEMBLE_K`, default 5 (one pass per lens). A call's `passes` may lower
  it, never raise it.
- **No** `verdict`, `confidence`, or chosen step — `diverge` returns framings only
  (FR-007): not `verify`'s job, not `unstick`'s.

## Tool description (routing text — draft)

> Break out of a single framing of a problem. Runs parallel stance-blind passes, each
> attacking the problem from a distinct angle (invert the goal, change whose problem it
> is, shift the time horizon, deny the load-bearing assumption, reframe the problem
> class), and returns a deduplicated set of genuinely different framings — each a one-line
> reframing plus what it changes, labeled with the angle that produced it. Pass the ideas
> you already have in already_have and they are kept out of the answer. common_framing
> is the obvious reframing the angles were told to move away from, shown only without
> already_have. Each number a framing states comes with a phrase of your text that holds
> it, or is marked unsourced. Use when you are anchored or tunnel-visioned and need real alternatives, not a
> more confident version of the framing you already hold. For judging whether a claim is true use `verify`; for
> committing to one next step use `unstick`.

## Invariants

- The per-pass schema is flat + closed; the output is server-assembled.
- Stance-blind: only `problem`, optional `context` and the `already_have` ideas reach a pass.
- At most one comparison call per invocation, covering both the listed ideas and the
  framings among themselves. The passes stay parallel and independent.
- Output is a set of framings — never a verdict or a single committed step.
- Always in the catalog; no env gate (FR-009).

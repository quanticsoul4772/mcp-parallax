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
  "required": ["framing", "implication", "number_phrases"],
  "properties": {
    "framing": { "type": "string" },
    "implication": { "type": "string" },
    "number_phrases": { "type": "array", "items": { "type": "string" } },
    "nothing_new": { "type": ["string", "null"] }
  }
}
```

A pass given `already_have` ideas may return an empty `framing` with its reason in
`nothing_new`. Without ideas an empty `framing` is a failed pass.

With a non-empty `already_have`, one more call compares the framings with the ideas and
returns `{ "repeats": ["F2=I5"] }` (framing 2 repeats idea 5). A reply that names nothing
listed is rejected whole.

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
  "left_out": [
    { "lens": "actor", "reason": "repeats an idea in already_have",
      "framing": "...", "repeats": "the listed idea" },
    { "lens": "class", "reason": "the pass's own reason", "framing": null, "repeats": null }
  ],
  "repeat_check_skipped": null,
  "passes": 5,
  "lenses_not_run": []
}
```

- `perspectives`: the **deduplicated** set, in pass order, ≤ `k` distinct (FR-004). Near-
  identical framings (token-Jaccard ≥ 0.8) are collapsed, earliest kept.
- `numbers`: every number the framing or implication states. A phrase is listed only if it
  occurs in `problem` or `context` and holds that number there. The server does not judge
  whether the phrase was read correctly.
- `left_out`: lenses that added nothing because of `already_have`. `nothing_new_reason` is
  set exactly when `perspectives` is empty.
- `repeat_check_skipped`: why the comparison call failed; the framings were then kept.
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
> you already have in already_have and they are kept out of the answer. Each number a
> framing states comes with the phrase of your text it was taken from, or is marked
> unsourced. Use when you are anchored or tunnel-visioned and need real alternatives, not a
> more confident version of the framing you already hold. For judging whether a claim is true use `verify`; for
> committing to one next step use `unstick`.

## Invariants

- The per-pass schema is flat + closed; the output is server-assembled.
- Stance-blind: only `problem`, optional `context` and the `already_have` ideas reach a pass.
- Dedup between passes is deterministic and server-side (no model/embedder hop). Only the
  comparison with `already_have` uses a model call.
- Output is a set of framings — never a verdict or a single committed step.
- Always in the catalog; no env gate (FR-009).

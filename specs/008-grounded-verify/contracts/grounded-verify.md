# Contract: `grounded-verify` tool

MCP tool over stdio. Present in the catalog **only** when `GROUNDED_VERIFY_ROOT`
is configured. Sibling of `verify`; distinct from `check`.

## Tool input

```jsonc
{
  "claim": "string — the claim to verify, stated neutrally",
  "locators": [
    { "path": "relative/path/within/root.rs" },
    { "path": "src/server/record.rs", "start_line": 55, "end_line": 111 }
  ]
}
```

- `claim` (required): the only caller prose the passes ever see.
- `locators` (required, non-empty, ≤ `GROUNDED_VERIFY_MAX_LOCATORS`): exact
  paths or path + 1-based inclusive line range. Globs are deferred (v1 rejects
  glob metacharacters as a literal path that won't resolve → named error).

## Tool output (structured, server-assembled)

```jsonc
{
  "verdict": "supported | refuted",
  "confidence": 0.0,                 // cross-pass agreement, 0.0..=1.0
  "findings": ["..."],               // collected across passes
  "missing_evidence": ["..."],       // union across passes; [] when complete
  "not_checked": ["..."],            // what a supported verdict did not establish; at most 5
  "manifest": {
    "entries": [
      { "path": "src/server/record.rs", "start_line": 55, "end_line": 111, "bytes": 1840 }
    ]
  },
  "refused": ["..."],                // 055: glob matches refused as likely secrets; sorted, at most 50
  "refused_count": 0,                // 055: how many in all
  "evidence_reduced": false,         // 055: true when refused_count > 0
  "evidence_note": "",               // 055: the notice, or empty
  "repeats_left_out": ["..."],       // findings dropped as repeats; omitted when none
  "repeats_skipped": "..."           // why they were not compared; omitted otherwise
}
```

When two or more majority-side passes each wrote a finding the others did not word
identically, one more model call names the findings that make the same central point as an
earlier one (`src/modes/same_point.rs`). The earliest of each group stays, word for word and
in order; the server's tie note is not compared and stays last. No call is made for an
engine-settled result. The call is not waited for past 50 s from the start of the tool call
or 20 s in all, and is not made with under 5 s left. A failed, unusable or late comparison
keeps every finding and sets `repeats_skipped`; it never fails the tool.

## Model-pass schema (constrained output, per pass — flat + closed)

```json
{
  "type": "object",
  "additionalProperties": false,
  "required": ["verdict", "findings", "missing_evidence", "not_checked"],
  "properties": {
    "verdict": { "type": "string", "enum": ["supported", "refuted"] },
    "findings": { "type": "array", "items": { "type": "string" } },
    "missing_evidence": { "type": "array", "items": { "type": "string" } },
    "not_checked": { "type": "array", "items": { "type": "string" } }
  }
}
```

The model authors only `verdict`, `findings`, `missing_evidence`, `not_checked`. `confidence`
and `manifest` are server-assembled and never appear in the model's schema
(FR-012). Array length caps are enforced by the local validator (the API grammar
drops length constraints).

`not_checked` is always present. It is filled only when the passes reach
`supported`, and is empty for `refuted`, `inconclusive` and engine-settled
verdicts. Entries come only from passes whose own verdict is `supported`: each
such pass's first entry, then each one's second, and so on, trimmed, without
blanks or case-insensitive repeats, at most 5. It never changes the verdict. The
caller should report it with the verdict.

## Errors (all `invalid_params`, naming the offending locator — FR-009, all-or-nothing)

| Condition | Error |
|---|---|
| `locators` empty | `[invalid_input] grounded_verify requires at least one locator` |
| path resolves outside the root (traversal/symlink), or on Windows is a network path not under the root (refused from its text) | `[invalid_input] locator escapes the source root <root>: <path> - only files inside that root can be read` |
| file missing | `[invalid_input] source not found under the source root <root>: <path> - give a path relative to that root, or an absolute path inside it` |
| file empty (0 bytes) | `[invalid_input] source is empty: <path>` |
| line range out of bounds | `[invalid_input] line range out of range for <path> (<n> lines)` |
| non-text / invalid UTF-8 | `[invalid_input] source is not text: <path>` |
| assembled bytes > ceiling | `[invalid_input] evidence exceeds <max> bytes` |
| locator count > ceiling | `[invalid_input] too many locators (max <max>)` |
| (055) an exact path whose name, as written or resolved, marks it as a likely secret | `[invalid_input] invalid input: locator refused: <path as written> - it is, or resolves to, a file whose name marks it as a likely secret` |
| (055) on Windows, a colon in a path | `[invalid_input] invalid input: locator refused: <path as written> - a colon is not accepted in a path; give line numbers as start_line and end_line` |
| (055) a glob that plainly starts in a secret folder | `[invalid_input] invalid input: glob refused: <pattern> - it searches a folder whose name marks its files as likely secrets` |
| (055) a glob whose every match is refused | `[invalid_input] invalid input: glob matched only files refused as likely secrets (<n>): <pattern>` |

Any single failure aborts the whole call; **no verdict** is rendered over a
partial set, and **no model pass runs**. (055 exception: a glob's secret-named
matches are left out and reported.)

## Behavior invariants

- The evidence the passes see is exactly the verbatim concatenation of the
  resolved spans — never caller prose beyond `claim`, never model-authored text.
- Same claim + same locators + unchanged files ⇒ identical assembled evidence
  (the assembly step is deterministic; only the passes vary).
- One `InvocationRecord` per call (tool=`grounded_verify`), OTLP-exported when
  telemetry is configured.

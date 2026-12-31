# Data Model: Deterministic Layer (005)

Wire types in `deterministic/contract.rs` (MCP-side). The translation target
is the one model hop (flat+closed — Principle II). Engines are pure; nothing
persists except the standard invocation record.

## 1. Request (tool input — contract `check.tool.json`)

| field | type | rules |
|---|---|---|
| claim | string | required; non-empty after trim; ≤ INPUT_MAX_CHARS (FR-008) |
| context | string (nullable) | optional background the claim depends on; same bound |
| goal | string (nullable) | optional quantity to make smallest or largest while the claim's conditions hold; non-empty after trim; counts toward the same bound |

## 2. Response (tool output)

| field | type | notes |
|---|---|---|
| verdict | "supported" \| "refuted" \| "not_checkable" | engine-decided (or honest decline — FR-004) |
| engine | "arithmetic" \| "constraints" \| null | one-part claim: null iff not_checkable; bundle: set only when every part ran on the same engine |
| formal_form | string \| null | the executed expression / SMT-LIB 2 script (FR-007 auditability) |
| engine_result | string \| null | raw engine output: evaluated value, or sat/unsat |
| witness | string \| null | solver model: satisfying assignment (sat-supports) or counterexample (sat-refutes) |
| explanation | string | deterministic template over (form, verdict) — never model-phrased (D4) |
| reason | string \| null | why not checkable (verdict = not_checkable only) |
| translation_attempts | integer | 1 or 2 (the violation-fed retry — FR-005) |
| every_listed_part_held | boolean | true when every listed part's verdict is supported; can be true beside a not_checkable bundle verdict; says nothing about statements the translator did not list |
| parts | array (1–12) of part results | one per separately checked part, in claim order: claim, verdict, engine, formal_form, engine_result, witness, reason |
| optimum | object \| null | with a goal: status (proven_best, not_reached, unbounded, not_proven, infeasible), direction, objective, value, assignment; null without a goal or when declined |

Field consistency (server-guaranteed), for every entry of `parts` and for the
top level of a one-part claim: verdict ≠ not_checkable ⇒ engine, formal_form,
engine_result present; verdict = not_checkable ⇒ reason present,
engine/formal_form/engine_result/witness null. For a bundle of two or more
parts the top level is a summary: verdict is refuted if any part is refuted
and not_checkable otherwise — never supported, because nothing can confirm the
parts cover every statement of the claim; formal_form and engine_result hold
one `[n] …` line per part whenever any part was executed; witness lists only
the parts that have one; reason, only when the verdict is not_checkable, is a
sentence about that coverage followed by the parts that were not checked.

## 3. Model-hop schema (flat + closed — Principle II)

One call, classify + translate (research.md D3):

| field | type | notes |
|---|---|---|
| parts | string[] | each part restated to stand alone; 1 to 12 entries |
| checkable | boolean[] | per part; decline-biased |
| reasons | string[] | per part; empty string when checkable |
| engines | string[] | per part; "arithmetic" or "constraints", empty string when not checkable (values enforced by the cross-field validator) |
| forms | string[] | per part; the expression (≤ 2000 chars) or the SMT-LIB 2 declares + asserts (≤ 10000 chars), empty string when not checkable |
| stated | string[] | per part; "satisfiable" or "unsatisfiable" for a constraints part, empty string otherwise |

The six lists are index-aligned and must be the same length; flat+closed
forbids an array of objects.

Cross-field consistency is checked by a pure validator after parse; a
violation is a translation violation (fed to the single retry, like an
engine parse error — D5).

### With a goal

A call with a goal uses its own prompt and schema (`goal.rs`), so a call without
one is unchanged. The reply is seven scalars: `checkable`, `direction`, `form`
(the script), `objective` (the term to optimize), `reason`, `stated`
("satisfiable", "unsatisfiable" or "best") and `stated_best` (the claim's
condition on the best value, over the constant `best`). The whole situation is
one part.

- The verdict is still about what the claim states: whether the constraints can
  be met, or, for `best`, whether the proven best value meets the condition. A
  claim about a best value is refuted when there is none, and not_checkable when
  the best value was found but not proved.
- Z3's optimizer only proposes a value (`optimize.rs`). `proven_best` needs an
  ordinary solver run showing that no assignment gives a better value;
  `unbounded` and `not_reached` need a proof that no bound (short of the limit)
  holds. Otherwise the status is `not_proven`.
- For a goal that multiplies variables, `unbounded` can also be proved on a
  narrower problem: every variable but one is held at its value in an assignment
  already found, each of the goal's variables left free in turn. No limit there
  means no limit at all; any other result proves nothing. The attempts run
  before and after the step-by-step search and share one second of the budget.
- `optimum.assignment` is filled only when it gives `optimum.value`
  (`proven_best`, `not_proven`). For `not_reached` and `unbounded` it is null,
  and `witness` keeps the example that meets the constraints. A `not_proven`
  value is only where the search stopped: the goal may have no limit.
- A divisor the constraints allow to be zero is a translation violation: Z3 lets
  such a quotient take any value.

## 4. Pure functions (`check.rs`, engine wrappers)

- `arithmetic::evaluate(expr) -> Result<ArithmeticOutcome, Violation>` —
  evalexpr parses, `exact.rs` evaluates;
  non-boolean result and parse/eval errors are Violations (retryable);
  expression length bound enforced first.
- `solver::check(smtlib, asserted) -> Result<SolverOutcome, Violation>` —
  parse errors are Violations; `SolverOutcome` = Sat(witness) | Unsat |
  Unknown (→ `timeout` class; message: "solver returned unknown (timeout or
  incompleteness)" — Z3 returns unknown for theory incompleteness too).
- `verdict(engine_outcome, asserted) -> (Verdict, Option<witness>)` —
  sat × satisfiable → supported(witness); sat × unsatisfiable →
  refuted(counterexample); unsat × unsatisfiable → supported; unsat ×
  satisfiable → refuted; arithmetic true/false → supported/refuted.
- `explain_arithmetic(expression, verdict, exact_root_equality) -> String`
  and `explain_constraints(asserted, verdict, has_witness) -> String` —
  deterministic templates (D4). For a refuted bare square-root equality the
  arithmetic one adds that an exact equality was checked and points to
  `formal_form`.

## 5. Constants (`deterministic/mod.rs` — no new env vars, D6)

- `SOLVER_TIMEOUT_MS = 10_000` (in-engine; exceeded → existing `timeout`
  class, message names the solver).
- `OPTIMIZE_TIMEOUT_MS = 20_000` (clock time for one goal: feasibility,
  proposal and proofs together).
- `EXPRESSION_MAX_CHARS = 2_000`; `SMTLIB_MAX_CHARS = 10_000`.
- `TRANSLATION_ATTEMPTS_MAX = 2` (initial + one violation-fed retry).
- `PARTS_MAX = 12` (parts per claim; more is a translation violation).
- `PARTS_CONCURRENCY = 4` (parts of one claim executing at once).

## 6. Outcome classes used by `check` (no taxonomy changes — D6)

`invalid_input` (FR-008), `refusal`/`truncation`/`retries_exhausted` (the
translation call, existing), `timeout` (provider timeout AND solver
timeout/unknown — messages distinct), `validation_failure` (schema violation
on the hop, or translation failed after the retry — message names
translation), `cancelled`. `not_checkable` is a **success** (the tool did
its job), carried in the result, not an error class.

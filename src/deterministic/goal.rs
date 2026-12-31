//! `check` with a goal: the best value of something over the claim's
//! constraints, beside the claim's own verdict.
//!
//! A separate translation mode, so a call without a goal sends exactly the
//! prompt and schema it always has. The model writes the constraints and the
//! goal term; the value, what was proved about it, the verdict and the
//! explanation all come from the engine (`optimize.rs`).

use crate::deterministic::bundle::{self, Checked};
use crate::deterministic::check::{constraint_verdict, explain_constraints, Proven};
use crate::deterministic::contract::{CheckResult, Optimum, PartResult};
use crate::deterministic::optimize::{optimize, Optimized, Problem};
use crate::deterministic::translate::{fill, validate_script, DECLINE_BIAS};
use crate::deterministic::{
    Direction, Engine, OptimumStatus, Polarity, Verdict, Violation, EXPRESSION_MAX_CHARS,
    OPTIMIZE_TIMEOUT_MS, SOLVER_TIMEOUT_MS, TRANSLATION_ATTEMPTS_MAX,
};
use crate::error::AppError;
use crate::modes::{CorrectiveMode, ModeRegistry};
use crate::schema::validate;
use crate::traits::client::ModelClient;
use serde::Deserialize;
use std::time::Duration;

/// Registry id of the goal translation mode.
pub const GOAL_MODE_ID: &str = "deterministic_goal";

const GOAL_PROMPT_TEMPLATE: &str = "\
You translate one claim and one goal for a deterministic optimizer (Z3). The \
claim and context describe a situation; the goal names a quantity to make as \
small or as large as possible in it. You never solve the problem yourself: \
write it down, and the engine finds the best value. The problem is checkable \
only if the situation and the goal are fully given as numbers, with no \
judgment, world knowledge, or prediction required. <<decline_bias>>\n\
\n\
Answer with these fields:\n\
- 'checkable': whether the problem can be written down faithfully.\n\
- 'reason': why not; empty string when checkable. When not checkable, every \
other text field is an empty string.\n\
- 'direction': 'minimize' or 'maximize'.\n\
- 'form': an SMT-LIB 2 script: (declare-const ...) for each variable over \
Int, Real, or Bool, then (assert ...) forms. Do NOT emit (check-sat), \
(minimize ...) or (maximize ...), comments, functions, or quantifiers. Put \
the whole situation in the one script. Use Int for things that are counted \
(units, rounds, purchases). Assert the limits the claim or the context \
states, and the ones the quantities have by nature (a count is not \
negative). Never add any other limit, and never one you worked out: a goal \
with no limit must stay that way, because the engine reports it. Assert \
that anything you divide by is not zero. Prefer sums and products over \
division.\n\
- 'objective': the SMT-LIB term for the goal's quantity, over the declared \
variables, for example r or (/ damage cost).\n\
- 'stated': what the claim STATES, never what you compute to be true. \
'satisfiable' if the claim says the situation is possible, or only \
describes it; 'unsatisfiable' if the claim says it is impossible; 'best' if \
the claim states what the best value itself is ('the fewest rounds is 25').\n\
- 'stated_best': only when 'stated' is 'best': the claim's statement as one \
SMT-LIB condition over the constant best, for example (= best 25), or \
(<= best 30) for 'at most 30'. Write a vague value ('about 25') as an \
explicit range. Do not put the stated value in 'form'. Empty string \
otherwise.<<violation_clause>>\n\
\n\
Claim: <<claim>>\n\
Goal: <<goal>>\n\
Context: <<context>>";

/// The hop's constrained output (flat + closed — Principle II).
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct GoalOut {
    /// Whether the problem can be written down faithfully (decline-biased).
    pub checkable: bool,
    /// "minimize" or "maximize"; empty string when not checkable.
    pub direction: String,
    /// SMT-LIB 2 declares + asserts; empty string when not checkable.
    pub form: String,
    /// SMT-LIB 2 term to optimize; empty string when not checkable.
    pub objective: String,
    /// Why it is not checkable; empty string when it is.
    pub reason: String,
    /// "satisfiable", "unsatisfiable" or "best": what the claim states.
    pub stated: String,
    /// The claim's condition on the constant best; empty string unless
    /// stated is "best".
    pub stated_best: String,
}

/// A validated goal translation.
#[derive(Debug, Clone, PartialEq, Eq)]
enum GoalTranslation {
    Declined { reason: String },
    Problem { problem: Problem, stated: Stated },
}

/// What the claim states about the situation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stated {
    /// The constraints can, or cannot, be met.
    System(Polarity),
    /// Something about the best value (`Problem::stated_best`).
    Best,
}

/// Register the goal mode (boot-time; enforces flat+closed).
///
/// # Errors
///
/// Propagates the registry's schema-invariant failure.
pub fn register(registry: &mut ModeRegistry) -> Result<(), AppError> {
    let schema = serde_json::to_value(schemars::schema_for!(GoalOut))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        GOAL_MODE_ID,
        "internal: deterministic-check goal translation",
        GOAL_PROMPT_TEMPLATE,
        schema,
        1,
    )
}

/// Translate, solve, and assemble, with one violation-fed retry. `spent`
/// carries the billed tokens out of a failure.
pub(super) async fn run(
    mode: &CorrectiveMode,
    client: &dyn ModelClient,
    claim: &str,
    goal: &str,
    context: Option<&str>,
    spent: &mut (u64, u64),
) -> Result<CheckResult, AppError> {
    let mut violation: Option<Violation> = None;
    for attempt in 1..=TRANSLATION_ATTEMPTS_MAX {
        let prompt = build_prompt(mode, claim, goal, context, violation.as_ref());
        let completion = client.complete(&prompt, &mode.sanitized_schema).await?;
        spent.0 += completion.input_tokens;
        spent.1 += completion.output_tokens;
        validate(&mode.output_schema, &completion.value)?;
        let out: GoalOut = serde_json::from_value(completion.value)
            .map_err(|e| AppError::ValidationFailure(format!("goal translation shape: {e}")))?;

        let (problem, stated) = match validate_goal(&out) {
            Ok(GoalTranslation::Problem { problem, stated }) => (problem, stated),
            Ok(GoalTranslation::Declined { reason }) => {
                return Ok(declined(claim, reason, attempt));
            }
            Err(v) => {
                violation = Some(v);
                continue;
            }
        };
        // Z3 is blocking CPU work — keep it off the async workers.
        let to_solve = problem.clone();
        let solved = tokio::task::spawn_blocking(move || {
            optimize(
                &to_solve,
                Duration::from_millis(u64::from(OPTIMIZE_TIMEOUT_MS)),
            )
        })
        .await
        .map_err(|e| AppError::Client(format!("optimizer task failed: {e}")))?;
        match solved {
            Ok(Some(found)) => return Ok(assemble(claim, &problem, stated, found, attempt)),
            Ok(None) => {
                return Err(AppError::Timeout {
                    what: "solver (timeout or incompleteness)",
                    ms: u64::from(SOLVER_TIMEOUT_MS),
                })
            }
            Err(v) => violation = Some(v),
        }
    }
    Err(AppError::ValidationFailure(format!(
        "translation failed after the retry; last engine violation: {}",
        violation.map_or_else(|| "(none recorded)".to_string(), |v| v.0)
    )))
}

fn build_prompt(
    mode: &CorrectiveMode,
    claim: &str,
    goal: &str,
    context: Option<&str>,
    violation: Option<&Violation>,
) -> String {
    let violation_clause = violation.map_or(String::new(), |v| {
        format!(
            "\n\nYOUR PREVIOUS TRANSLATION WAS REJECTED by the engine with this exact \
             violation: {v}. Produce a corrected translation (or decline if the problem \
             cannot be written down faithfully)."
        )
    });
    fill(
        mode.prompt_template,
        &[
            ("<<decline_bias>>", DECLINE_BIAS),
            ("<<violation_clause>>", &violation_clause),
            ("<<claim>>", claim),
            ("<<goal>>", goal),
            ("<<context>>", context.unwrap_or("(none)")),
        ],
    )
}

/// The consistency the flat schema cannot express; failures are retryable.
fn validate_goal(out: &GoalOut) -> Result<GoalTranslation, Violation> {
    if !out.checkable {
        let reason = out.reason.trim();
        if reason.is_empty() {
            return Err(Violation(
                "checkable=false requires a non-empty reason".to_string(),
            ));
        }
        return Ok(GoalTranslation::Declined {
            reason: reason.to_string(),
        });
    }
    let direction = match out.direction.as_str() {
        "minimize" => Direction::Minimize,
        "maximize" => Direction::Maximize,
        other => {
            return Err(Violation(format!(
                "'direction' must be exactly \"minimize\" or \"maximize\"; got {other:?}"
            )))
        }
    };
    let script = out.form.trim();
    validate_script(script)?;
    for (name, text) in [
        ("objective", &out.objective),
        ("stated_best", &out.stated_best),
    ] {
        if text.contains(';') || text.chars().count() > EXPRESSION_MAX_CHARS {
            return Err(Violation(format!(
                "'{name}' must be one SMT-LIB term of at most {EXPRESSION_MAX_CHARS} \
                 characters, with no comments"
            )));
        }
    }
    let objective = out.objective.trim();
    if objective.is_empty() {
        return Err(Violation(
            "'objective' is empty; it is the term to optimize".to_string(),
        ));
    }
    let condition = out.stated_best.trim();
    let stated = match out.stated.as_str() {
        "satisfiable" => Stated::System(Polarity::Satisfiable),
        "unsatisfiable" => Stated::System(Polarity::Unsatisfiable),
        "best" => Stated::Best,
        other => {
            return Err(Violation(format!(
                "'stated' must be exactly \"satisfiable\", \"unsatisfiable\" or \"best\"; got \
                 {other:?}"
            )))
        }
    };
    if (stated == Stated::Best) == condition.is_empty() {
        return Err(Violation(
            "'stated_best' must hold a condition when 'stated' is \"best\" and be an empty \
             string otherwise"
                .to_string(),
        ));
    }
    Ok(GoalTranslation::Problem {
        problem: Problem {
            script: script.to_string(),
            objective: objective.to_string(),
            direction,
            stated_best: (!condition.is_empty()).then(|| condition.to_string()),
        },
        stated,
    })
}

fn declined(claim: &str, reason: String, attempt: u32) -> CheckResult {
    single(
        PartResult {
            claim: claim.trim().to_string(),
            verdict: Verdict::NotCheckable,
            engine: None,
            formal_form: None,
            engine_result: None,
            witness: None,
            reason: Some(reason),
        },
        "The claim and goal were not formalized, so no best value was searched for. See reason."
            .to_string(),
        None,
        attempt,
    )
}

fn single(
    part: PartResult,
    explanation: String,
    optimum: Option<Optimum>,
    attempt: u32,
) -> CheckResult {
    let mut result = bundle::assemble(vec![Checked { part, explanation }], attempt);
    result.optimum = optimum;
    result
}

/// The verdict on what the claim states, and the optimum beside it.
fn assemble(
    claim: &str,
    problem: &Problem,
    stated: Stated,
    found: Optimized,
    attempt: u32,
) -> CheckResult {
    let proven = if found.status == OptimumStatus::Infeasible {
        Proven::Unsat
    } else {
        Proven::Sat {
            witness: found.assignment.clone().unwrap_or_default(),
        }
    };
    let engine_result = proven.engine_result();
    let about_goal = explain_optimum(problem, &found);
    let (verdict, witness, explanation) = match stated {
        Stated::System(polarity) => {
            let (verdict, witness) = constraint_verdict(proven, polarity);
            let about_claim = explain_constraints(polarity, verdict, witness.is_some());
            (verdict, witness, format!("{about_claim} {about_goal}"))
        }
        Stated::Best => {
            let condition = problem.stated_best.as_deref().unwrap_or_default();
            let (verdict, outcome) = stated_best_verdict(&found);
            (
                verdict,
                found.assignment.clone(),
                format!(
                    "{about_goal} The claim states `{condition}` of the best value: {outcome}."
                ),
            )
        }
    };
    let settled = verdict != Verdict::NotCheckable;
    let command = problem.direction.command();
    let part = PartResult {
        claim: claim.trim().to_string(),
        verdict,
        engine: settled.then_some(Engine::Constraints),
        formal_form: settled
            .then(|| format!("{}\n({command} {})", problem.script, problem.objective)),
        engine_result: settled.then(|| engine_result.to_string()),
        witness: witness.filter(|w| settled && !w.is_empty()),
        reason: (!settled).then(|| {
            "the solver could not prove what the best value is, so a claim about the best value \
             is not settled; optimum holds the best value found"
                .to_string()
        }),
    };
    // Beside `value` an assignment reads as what gives it, so an example that
    // only meets the constraints stays in `witness`.
    let gives_value = matches!(
        found.status,
        OptimumStatus::ProvenBest | OptimumStatus::NotProven
    );
    let optimum = Optimum {
        status: found.status,
        direction: problem.direction,
        objective: problem.objective.clone(),
        value: found.value,
        assignment: found.assignment.filter(|a| gives_value && !a.is_empty()),
    };
    single(part, explanation, Some(optimum), attempt)
}

/// A claim about the best value is settled only by a proven best value, or by
/// proof that there is none.
const fn stated_best_verdict(found: &Optimized) -> (Verdict, &'static str) {
    match (found.status, found.stated_best_holds) {
        (OptimumStatus::ProvenBest, Some(true)) => {
            (Verdict::Supported, "that holds, so the claim is supported")
        }
        (OptimumStatus::ProvenBest, Some(false)) => (
            Verdict::Refuted,
            "that does not hold, so the claim is refuted",
        ),
        (OptimumStatus::ProvenBest, None) | (OptimumStatus::NotProven, _) => {
            (Verdict::NotCheckable, "that is not settled")
        }
        (OptimumStatus::NotReached | OptimumStatus::Unbounded | OptimumStatus::Infeasible, _) => (
            Verdict::Refuted,
            "there is no best value, so the claim is refuted",
        ),
    }
}

/// Deterministic template — never model-phrased.
fn explain_optimum(problem: &Problem, found: &Optimized) -> String {
    let objective = &problem.objective;
    let (extreme, beyond) = match problem.direction {
        Direction::Minimize => ("smallest", "smaller"),
        Direction::Maximize => ("largest", "larger"),
    };
    let value = found.value.as_deref().unwrap_or("(none)");
    let example = "Any assignment shown is an example that meets the constraints, not a best one.";
    match found.status {
        OptimumStatus::ProvenBest => format!(
            "The {extreme} value of `{objective}` is {value}: an assignment reaches it, and the \
             solver proved none gives a {beyond} one."
        ),
        OptimumStatus::NotReached => format!(
            "`{objective}` has no {extreme} value: it comes as close to {value} as wanted, and \
             the solver proved no assignment reaches it. {example}"
        ),
        OptimumStatus::Unbounded => format!(
            "The goal is unbounded: the solver proved that `{objective}` can be made {beyond} \
             without limit. {example}"
        ),
        OptimumStatus::NotProven => format!(
            "The best value of `{objective}` found is {value}, but the solver could not prove it \
             is the {extreme}: a {beyond} one may exist. That value is only where the search \
             stopped, and the goal may have no limit."
        ),
        OptimumStatus::Infeasible => format!(
            "`{objective}` has no {extreme} value, because no assignment meets the constraints."
        ),
    }
}

#[cfg(test)]
#[path = "goal_tests.rs"]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;

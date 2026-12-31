//! The optimizing side of the constraint engine: the best value of one goal
//! term over a constraint system, with what was and was not proved about it.
//!
//! Z3's optimizer only proposes. It is complete for linear problems, but a
//! goal such as damage per cost is not linear, and there its answer is not a
//! proof. So every claim made here is settled by an ordinary solver run: a
//! value is `ProvenBest` only when "the constraints hold and the goal is
//! better than this" is unsatisfiable, and a goal is `Unbounded` only when "no
//! bound holds for every assignment" is proved, for the whole problem or for
//! a narrower one inside it. Anything else is `NotProven`, carrying the best
//! value found.

use crate::deterministic::solver::count_asserts;
use crate::deterministic::terms::{
    as_real, better, holds, is_number, is_zero, mentions, multiplies_variables, read_hint, render,
    render_model, substituted, variables_in, Hint, Terms,
};
use crate::deterministic::{Direction, OptimumStatus, Violation, SOLVER_TIMEOUT_MS};
use std::time::{Duration, Instant};
use z3::ast::{forall_const, Ast, Bool, Dynamic, Int, Real};
use z3::{Model, Optimize, Params, SatResult, Solver};

/// The optimizer's first, short slice of the budget.
const FIRST_PROPOSAL: Duration = Duration::from_secs(1);

/// Clock time for all the attempts together to prove a goal unbounded with
/// variables held.
const HELD_ATTEMPTS: Duration = Duration::from_secs(1);

/// One optimization problem, as the translator wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// SMT-LIB 2 declares + asserts.
    pub script: String,
    /// The SMT-LIB 2 number term to optimize.
    pub objective: String,
    /// Which end of the goal is best.
    pub direction: Direction,
    /// What the claim says about the best value: a condition over `best`.
    pub stated_best: Option<String>,
}

/// What the engine established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Optimized {
    /// What was proved.
    pub status: OptimumStatus,
    /// The best value, the limit approached, or the best value found.
    pub value: Option<String>,
    /// The assignment that gives `value`; an example one when nothing gives it.
    pub assignment: Option<String>,
    /// Whether `stated_best` holds of a proven best value.
    pub stated_best_holds: Option<bool>,
}

/// The best assignment found so far and the goal's value in it.
struct Incumbent {
    model: Model,
    value: Dynamic,
}

/// Solve `problem` within `budget` of clock time.
///
/// `Ok(None)` means the solver could not even tell whether the constraints
/// can be met.
///
/// # Errors
///
/// A retryable [`Violation`] when the script, the goal term or the stated
/// condition is malformed, or when the script divides by something that can
/// be zero (Z3 lets such a quotient take any value, which would invent an
/// optimum).
pub fn optimize(problem: &Problem, budget: Duration) -> Result<Option<Optimized>, Violation> {
    let deadline = Instant::now() + budget;
    let (constraints, objective) = parse(problem)?;
    let stated_best = problem
        .stated_best
        .as_deref()
        .map(parse_stated_best)
        .transpose()?;
    let terms = Terms::collect(&constraints, &objective)?;

    let solver = solver_with(&constraints);
    let first = match check(&solver, deadline) {
        SatResult::Unsat => {
            return Ok(Some(Optimized {
                status: OptimumStatus::Infeasible,
                value: None,
                assignment: None,
                stated_best_holds: None,
            }))
        }
        SatResult::Unknown => return Ok(None),
        SatResult::Sat => solver.get_model(),
    };
    for divisor in &terms.divisors {
        if check_assuming(&solver, &is_zero(divisor), deadline) != SatResult::Unsat {
            return Err(Violation(format!(
                "the script divides by {divisor}, which the constraints do not keep away from \
                 zero; assert that it is not zero (for example that it is positive)"
            )));
        }
    }

    let goal = Goal {
        constraints: &constraints,
        constants: &terms.constants,
        objective: &objective,
        direction: problem.direction,
    };
    let mut best = first.and_then(|model| Incumbent::of(model, &objective));
    let mut proven = false;
    let mut held_budget = HELD_ATTEMPTS;
    // Two rounds. The optimizer settles a linear goal at once but can spend
    // any time it is given on products of variables, where proving the best
    // value step by step is often instant; so it gets a short slice first and
    // a long one only when both ways have failed.
    for (first_round, slice, round_ends) in [
        (
            true,
            FIRST_PROPOSAL,
            Instant::now() + remaining(deadline) / 2,
        ),
        (false, budget / 4, deadline),
    ] {
        let (hint, proposed) = goal.propose(slice.min(remaining(round_ends)));
        if let Some(proposed) = proposed {
            if best
                .as_ref()
                .is_none_or(|current| goal.improves(&proposed, current))
            {
                best = Some(proposed);
            }
        }
        if let Some((status, limit)) = hint.and_then(|hint| goal.prove(&hint, round_ends)) {
            return Ok(Some(Optimized {
                status,
                value: limit.as_ref().map(render),
                assignment: best.map(|b| render_model(&b.model)),
                stated_best_holds: None,
            }));
        }
        // Before the step-by-step search, which never ends on a goal with no
        // limit, and after it, with the better assignment it found.
        if first_round && goal.unbounded_when_held(best.as_ref(), &mut held_budget, deadline) {
            return Ok(Some(unbounded(best)));
        }
        proven = goal.tighten(&solver, &mut best, round_ends);
        if proven {
            break;
        }
        if goal.unbounded_when_held(best.as_ref(), &mut held_budget, deadline) {
            return Ok(Some(unbounded(best)));
        }
    }
    let stated_best_holds = match (&best, &stated_best) {
        (Some(current), Some(condition)) if proven => condition.holds_of(&current.value),
        _ => None,
    };
    Ok(Some(Optimized {
        status: if proven {
            OptimumStatus::ProvenBest
        } else {
            OptimumStatus::NotProven
        },
        value: best.as_ref().map(|b| render(&b.value)),
        assignment: best.as_ref().map(|b| render_model(&b.model)),
        stated_best_holds,
    }))
}

/// A goal proved to have no limit, with an example assignment.
fn unbounded(example: Option<Incumbent>) -> Optimized {
    Optimized {
        status: OptimumStatus::Unbounded,
        value: None,
        assignment: example.map(|e| render_model(&e.model)),
        stated_best_holds: None,
    }
}

/// Parse the script and the goal term. The term is read as both sides of one
/// more assertion, so it sees the script's declarations and nothing in it can
/// add an assertion unnoticed.
fn parse(problem: &Problem) -> Result<(Vec<Bool>, Dynamic), Violation> {
    let Problem {
        script, objective, ..
    } = problem;
    let mut constraints = load(script, "the constraint script")?;
    let expected = count_asserts(script);
    if expected == 0 || constraints.len() != expected {
        return Err(Violation(format!(
            "SMT-LIB parse error: {} of {expected} assertions were accepted",
            constraints.len()
        )));
    }
    let bad_goal = || {
        Violation(format!(
            "the goal term {objective:?} must be one SMT-LIB number term over the script's \
             variables"
        ))
    };
    let combined = format!("{script}\n(assert (<= {objective}\n{objective}\n))");
    let mut parsed = load(&combined, "the goal term")?;
    if parsed.len() != expected + 1 {
        return Err(bad_goal());
    }
    let sides = parsed.pop().map(|goal| goal.children()).unwrap_or_default();
    match sides.as_slice() {
        [left, right] if left == right => {
            constraints = parsed;
            Ok((constraints, left.clone()))
        }
        _ => Err(bad_goal()),
    }
}

/// Load a script and return its assertions.
fn load(script: &str, what: &str) -> Result<Vec<Bool>, Violation> {
    if script.contains('\0') {
        return Err(Violation(format!("{what} contains a NUL byte")));
    }
    let solver = Solver::new();
    solver.load_smtlib2(script).map_err(|e| {
        let message = e.to_string().replace(['\r', '\n'], " ");
        Violation(format!(
            "SMT-LIB parse error in {what}: {} — check declarations and syntax",
            message.trim()
        ))
    })?;
    Ok(solver.get_assertions())
}

/// The claim's condition on the best value, parsed.
struct StatedBest {
    condition: Bool,
    best: Real,
}

fn parse_stated_best(condition: &str) -> Result<StatedBest, Violation> {
    let mut parsed = load(
        &format!("(declare-const best Real)\n(assert {condition}\n)"),
        "'stated_best'",
    )?;
    let best = Real::new_const("best");
    match (parsed.pop(), parsed.is_empty()) {
        (Some(condition), true) if mentions(&condition, &best) => {
            Ok(StatedBest { condition, best })
        }
        _ => Err(Violation(format!(
            "'stated_best' must be one SMT-LIB condition over the constant best; got {condition:?}"
        ))),
    }
}

impl StatedBest {
    fn holds_of(&self, value: &Dynamic) -> Option<bool> {
        let solver = Solver::new();
        set_timeout(&solver, SOLVER_TIMEOUT_MS);
        solver.assert(&self.condition);
        solver.assert(self.best.eq(as_real(value)?));
        match solver.check() {
            SatResult::Sat => Some(true),
            SatResult::Unsat => Some(false),
            SatResult::Unknown => None,
        }
    }
}

/// The parsed problem.
struct Goal<'a> {
    constraints: &'a [Bool],
    constants: &'a [Dynamic],
    objective: &'a Dynamic,
    direction: Direction,
}

impl Goal<'_> {
    fn improves(&self, candidate: &Incumbent, current: &Incumbent) -> bool {
        holds(&better(
            self.direction,
            &candidate.value,
            &current.value,
            false,
        ))
    }

    /// Ask Z3's optimizer. Its answer is only a starting point: a hint still
    /// to be proved, and an assignment (kept only when it meets every
    /// constraint).
    fn propose(&self, slice: Duration) -> (Option<Hint>, Option<Incumbent>) {
        let optimizer = Optimize::new();
        let mut params = Params::new();
        params.set_u32("timeout", millis(slice));
        if optimizer.set_params(&params).is_err() {
            return (None, None);
        }
        for constraint in self.constraints {
            optimizer.assert(constraint);
        }
        match self.direction {
            Direction::Minimize => optimizer.minimize(self.objective),
            Direction::Maximize => optimizer.maximize(self.objective),
        }
        if optimizer.check(&[]) != SatResult::Sat {
            return (None, None);
        }
        let bound = match self.direction {
            Direction::Minimize => optimizer.get_lower(0),
            Direction::Maximize => optimizer.get_upper(0),
        };
        let incumbent = optimizer
            .get_model()
            .filter(|model| {
                self.constraints
                    .iter()
                    .all(|c| model.eval(c, true).and_then(|v| v.as_bool()) == Some(true))
            })
            .and_then(|model| Incumbent::of(model, self.objective));
        (bound.as_ref().and_then(read_hint), incumbent)
    }

    /// Prove the value found is the best, or find a better one and try again.
    /// Returns whether it was proved.
    fn tighten(&self, solver: &Solver, best: &mut Option<Incumbent>, until: Instant) -> bool {
        while let Some(current) = best {
            solver.assert(better(
                self.direction,
                self.objective,
                &current.value,
                false,
            ));
            match check(solver, until) {
                SatResult::Unsat => return true,
                SatResult::Unknown => return false,
                SatResult::Sat => match solver
                    .get_model()
                    .and_then(|model| Incumbent::of(model, self.objective))
                {
                    Some(next) => *best = Some(next),
                    None => return false,
                },
            }
        }
        false
    }

    /// Settle a hint: "no bound (short of the limit) holds for every
    /// assignment", and for a limit also "no assignment reaches it".
    fn prove(&self, hint: &Hint, deadline: Instant) -> Option<(OptimumStatus, Option<Dynamic>)> {
        let half = Instant::now() + remaining(deadline) / 2;
        let limit = match hint {
            Hint::Unbounded => None,
            Hint::Limit(limit) => {
                let reaches = solver_with(self.constraints);
                reaches.assert(better(self.direction, self.objective, limit, true));
                if check(&reaches, half) != SatResult::Unsat {
                    return None;
                }
                Some(limit)
            }
        };
        self.no_bound_holds(limit, half).then(|| match hint {
            Hint::Unbounded => (OptimumStatus::Unbounded, None),
            Hint::Limit(limit) => (OptimumStatus::NotReached, Some(limit.clone())),
        })
    }

    /// Whether it is proved that no bound, and with `limit` none short of it,
    /// holds for every assignment.
    fn no_bound_holds(&self, limit: Option<&Dynamic>, until: Instant) -> bool {
        let bound = self.objective.as_int().map_or_else(
            || Dynamic::from(Real::fresh_const("bound")),
            |_| Dynamic::from(Int::fresh_const("bound")),
        );
        let solver = Solver::new();
        if let Some(limit) = limit {
            solver.assert(better(self.direction, limit, &bound, false));
        }
        let within = better(self.direction, &bound, self.objective, true);
        let constants: Vec<&dyn Ast> = self.constants.iter().map(|c| c as &dyn Ast).collect();
        solver.assert(forall_const(
            &constants,
            &[],
            &Bool::and(self.constraints).implies(&within),
        ));
        check(&solver, until) == SatResult::Unsat
    }

    /// For a goal that multiplies variables: prove it unbounded on a narrower
    /// problem, every variable but one held at its value in `found`, each of
    /// the goal's variables left free in turn. A narrower problem with no
    /// limit proves the whole one has none; any other result proves nothing.
    /// The time taken comes out of `budget`.
    fn unbounded_when_held(
        &self,
        found: Option<&Incumbent>,
        budget: &mut Duration,
        deadline: Instant,
    ) -> bool {
        let Some(found) = found else { return false };
        if !multiplies_variables(self.objective) {
            return false;
        }
        let started = Instant::now();
        let until = deadline.min(started + *budget);
        let free = variables_in(self.objective, self.constants);
        let proved = free.iter().zip((1..=free.len()).rev()).any(|(free, left)| {
            // An equal share each, so a hard one leaves time for the rest.
            let share = remaining(until) / u32::try_from(left).unwrap_or(u32::MAX);
            let values: Vec<(Dynamic, Dynamic)> = self
                .constants
                .iter()
                .filter(|c| *c != free)
                .filter_map(|c| Some((c.clone(), found.model.eval(c, true)?)))
                .collect();
            let constraints: Vec<Bool> = self
                .constraints
                .iter()
                .map(|c| substituted(c, &values))
                .collect();
            let objective = substituted(self.objective, &values);
            Goal {
                constraints: &constraints,
                constants: std::slice::from_ref(free),
                objective: &objective,
                direction: self.direction,
            }
            .no_bound_holds(None, Instant::now() + share)
        });
        *budget = budget.saturating_sub(started.elapsed());
        proved
    }
}

impl Incumbent {
    fn of(model: Model, objective: &Dynamic) -> Option<Self> {
        let value = model.eval(objective, true)?.simplify();
        is_number(&value).then_some(Self { model, value })
    }
}

fn solver_with(constraints: &[Bool]) -> Solver {
    let solver = Solver::new();
    for constraint in constraints {
        solver.assert(constraint);
    }
    solver
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn millis(duration: Duration) -> u32 {
    // Never zero: some Z3 versions read a zero timeout as none at all.
    u32::try_from(duration.as_millis())
        .unwrap_or(u32::MAX)
        .max(1)
}

fn set_timeout(solver: &Solver, ms: u32) {
    let mut params = Params::new();
    params.set_u32("timeout", ms);
    if let Err(e) = solver.set_params(&params) {
        tracing::warn!(error = %e, "Z3 rejected the solver timeout");
    }
}

/// One solver run within the engine's per-run limit and the deadline.
fn check(solver: &Solver, deadline: Instant) -> SatResult {
    let left = millis(remaining(deadline));
    if left <= 1 {
        return SatResult::Unknown;
    }
    set_timeout(solver, left.min(SOLVER_TIMEOUT_MS));
    solver.check()
}

fn check_assuming(solver: &Solver, extra: &Bool, deadline: Instant) -> SatResult {
    solver.push();
    solver.assert(extra);
    let result = check(solver, deadline);
    if solver.pop(1).is_err() {
        return SatResult::Unknown;
    }
    result
}

#[cfg(test)]
#[path = "optimize_tests.rs"]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;

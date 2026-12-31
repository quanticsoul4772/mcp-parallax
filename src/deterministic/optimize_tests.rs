//! The optimizer against problems with known answers.

use super::*;

const BUDGET: Duration = Duration::from_secs(20);

fn problem(script: &str, direction: Direction, objective: &str) -> Problem {
    Problem {
        script: script.to_string(),
        objective: objective.to_string(),
        direction,
        stated_best: None,
    }
}

fn solve(script: &str, direction: Direction, objective: &str) -> Optimized {
    optimize(&problem(script, direction, objective), BUDGET)
        .unwrap()
        .expect("feasibility decided")
}

fn rejected(script: &str, objective: &str) -> String {
    optimize(&problem(script, Direction::Minimize, objective), BUDGET)
        .unwrap_err()
        .0
}

/// The question that prompted the feature: four soldiers split over two
/// towers, both down within 30 rounds. A bare check answers with any
/// round that fits; the smallest is 25, with two soldiers on each.
const TOWERS: &str = "(declare-const a Int)(declare-const b Int)(declare-const r Int)\
    (assert (>= a 0))(assert (>= b 0))(assert (= (+ a b) 4))\
    (assert (>= r 0))(assert (<= r 30))\
    (assert (>= (* 50 a r) 2500))(assert (>= (* 50 b r) 2500))";

#[test]
fn four_soldiers_need_25_rounds_with_two_on_each_tower() {
    let found = solve(TOWERS, Direction::Minimize, "r");
    assert_eq!(found.status, OptimumStatus::ProvenBest);
    assert_eq!(found.value.as_deref(), Some("25"));
    let assignment = found.assignment.unwrap();
    for line in ["a -> 2", "b -> 2", "r -> 25"] {
        assert!(assignment.contains(line), "{assignment}");
    }
}

/// Attacks land every fifth round, so rounds pass through a whole-number
/// division: six attacks by two soldiers, the sixth in round 25.
#[test]
fn a_cooldown_written_with_whole_number_division_is_solved() {
    let found = solve(
        "(declare-const a Int)(declare-const b Int)(declare-const r Int)\
         (assert (>= a 0))(assert (>= b 0))(assert (= (+ a b) 4))\
         (assert (>= r 0))(assert (<= r 30))\
         (assert (>= (* 100 a (+ 1 (div r 5))) 1200))\
         (assert (>= (* 100 b (+ 1 (div r 5))) 1200))",
        Direction::Minimize,
        "r",
    );
    assert_eq!(found.status, OptimumStatus::ProvenBest);
    assert_eq!(found.value.as_deref(), Some("25"));
}

#[test]
fn a_largest_goal_and_an_exact_fraction() {
    let found = solve(
        "(declare-const x Real)(declare-const y Real)(assert (<= (+ (* 2 x) y) 5))\
         (assert (>= y 0))(assert (>= x 0))",
        Direction::Maximize,
        "x",
    );
    assert_eq!(found.status, OptimumStatus::ProvenBest);
    assert_eq!(found.value.as_deref(), Some("5/2"));
}

/// A ratio is not linear, so the optimizer's word is not enough here.
#[test]
fn largest_damage_per_cost_is_proven() {
    let found = solve(
        "(declare-const pick Int)(declare-const damage Real)(declare-const cost Real)\
         (assert (or (and (= pick 1) (= damage 50.0) (= cost 250.0))\
         (and (= pick 2) (= damage 90.0) (= cost 300.0))\
         (and (= pick 3) (= damage 100.0) (= cost 400.0))))(assert (> cost 0.0))",
        Direction::Maximize,
        "(/ damage cost)",
    );
    assert_eq!(found.status, OptimumStatus::ProvenBest);
    assert_eq!(found.value.as_deref(), Some("3/10"));
    assert!(found.assignment.unwrap().contains("pick -> 2"));
}

#[test]
fn a_goal_with_no_limit_is_unbounded_in_either_direction() {
    for (script, direction) in [
        (
            "(declare-const x Int)(assert (>= x 3))",
            Direction::Maximize,
        ),
        (
            "(declare-const x Real)(declare-const y Real)(assert (<= x y))(assert (<= y 3))",
            Direction::Minimize,
        ),
    ] {
        let found = solve(script, direction, "x");
        assert_eq!(found.status, OptimumStatus::Unbounded, "{script}");
        assert_eq!(found.value, None);
        assert!(found.assignment.is_some());
    }
}

const TOWERS_AND_PATTERNS: &str = "(declare-const t Int)(declare-const p Int)\
    (assert (>= t 0))(assert (<= t 25))(assert (>= p 0))";

#[test]
fn an_unbounded_product_of_variables_is_proved_unbounded() {
    let found = solve(
        TOWERS_AND_PATTERNS,
        Direction::Maximize,
        "(+ (* 10 t) (* 3 p t))",
    );
    assert_eq!(found.status, OptimumStatus::Unbounded);
    assert_eq!(found.value, None);
    assert!(found.assignment.is_some());
}

/// Whether holding variables at the values of one assignment that meets
/// `script` and `held` proves `objective` unbounded.
fn unbounded_when_held(script: &str, held: &str, objective: &str) -> bool {
    let (constraints, objective) = parse(&problem(script, Direction::Maximize, objective)).unwrap();
    let terms = Terms::collect(&constraints, &objective).unwrap();
    let solver = solver_with(&load(&format!("{script}{held}"), "the test script").unwrap());
    assert_eq!(solver.check(), SatResult::Sat);
    let found = Incumbent::of(solver.get_model().unwrap(), &objective).unwrap();
    let goal = Goal {
        constraints: &constraints,
        constants: &terms.constants,
        objective: &objective,
        direction: Direction::Maximize,
    };
    goal.unbounded_when_held(Some(&found), &mut BUDGET.clone(), Instant::now() + BUDGET)
}

#[test]
fn holding_variables_proves_no_limit_only_where_the_narrower_problem_has_none() {
    let product = "(* p t)";
    assert!(unbounded_when_held(
        TOWERS_AND_PATTERNS,
        "(assert (= t 2))",
        product
    ));
    // At zero towers the product stays zero, which proves nothing either way.
    assert!(!unbounded_when_held(
        TOWERS_AND_PATTERNS,
        "(assert (and (= t 0) (= p 0)))",
        product
    ));
    let bounded = format!("{TOWERS_AND_PATTERNS}(assert (<= (+ t p) 30))");
    assert!(!unbounded_when_held(&bounded, "(assert (= t 2))", product));
}

#[test]
fn only_a_product_of_variables_is_one() {
    for (objective, expected) in [
        ("(* x y)", true),
        ("(+ 1 (* 3 x x))", true),
        ("(^ x 2)", true),
        ("(* (- 3) x)", false),
        ("(+ x (* 2 y))", false),
    ] {
        let script = "(declare-const x Int)(declare-const y Int)(assert (> (+ x y) 0))";
        let (_, term) = parse(&problem(script, Direction::Maximize, objective)).unwrap();
        assert_eq!(multiplies_variables(&term), expected, "{objective}");
    }
}

#[test]
fn a_limit_that_is_never_reached_is_not_called_the_best_value() {
    let found = solve(
        "(declare-const x Real)(assert (< x 5.0))",
        Direction::Maximize,
        "x",
    );
    assert_eq!(found.status, OptimumStatus::NotReached);
    assert_eq!(found.value.as_deref(), Some("5"));
}

#[test]
fn constraints_that_cannot_be_met_have_no_best_value() {
    let found = solve(
        "(declare-const x Int)(assert (> x 3))(assert (< x 2))",
        Direction::Minimize,
        "x",
    );
    assert_eq!(found.status, OptimumStatus::Infeasible);
    assert_eq!((found.value, found.assignment), (None, None));
}

/// Whether 114 is a sum of three cubes is an open problem, so the solver
/// can meet these constraints but cannot prove how small `d` gets.
#[test]
fn a_value_that_cannot_be_proved_best_says_so_and_carries_what_was_found() {
    let found = optimize(
        &problem(
            "(declare-const x Int)(declare-const y Int)(declare-const z Int)\
             (declare-const d Int)(assert (>= d 0))\
             (assert (= (+ (* x x x) (* y y y) (* z z z)) (+ 114 d)))",
            Direction::Minimize,
            "d",
        ),
        Duration::from_secs(4),
    )
    .unwrap()
    .expect("feasible: x = 5 gives d = 11");
    assert_eq!(found.status, OptimumStatus::NotProven);
    let value: i64 = found.value.unwrap().parse().unwrap();
    assert!(value > 0, "{value}");
    assert!(found.assignment.is_some());
}

#[test]
fn a_stated_best_value_is_compared_with_the_proven_one() {
    for (condition, expected) in [
        ("(= best 25)", true),
        ("(= best 24)", false),
        ("(>= best 20)", true),
        ("(and (> best 25) (< best 30))", false),
    ] {
        let mut stated = problem(TOWERS, Direction::Minimize, "r");
        stated.stated_best = Some(condition.to_string());
        let found = optimize(&stated, BUDGET).unwrap().unwrap();
        assert_eq!(found.stated_best_holds, Some(expected), "{condition}");
    }
}

#[test]
fn malformed_parts_are_violations_naming_the_part() {
    let script = "(declare-const x Int)(assert (> x 0))";
    assert!(rejected("(declare-const x Int)(assert (> x", "x").contains("constraint script"));
    assert!(rejected(script, "y").contains("goal term"));
    // Text that closes the wrapper and adds an assertion of its own.
    assert!(rejected(script, "x x)) (assert (< x 5)) (assert (<= x").contains("goal term"));
    assert!(rejected(script, "x) (").contains("goal term"));
    assert!(rejected("(declare-const x Int)(push)(assert (> x 0))(pop)", "x").contains("0 of 1"));
    for condition in [
        "(= other 1)",
        "true",
        "(= best 1)) (assert (= best 2)",
        "best",
    ] {
        let mut stated = problem(script, Direction::Minimize, "x");
        stated.stated_best = Some(condition.to_string());
        let violation = optimize(&stated, BUDGET).unwrap_err();
        assert!(violation.0.contains("stated_best"), "{violation}");
    }
}

/// Z3 lets `x / 0` be anything, which would make any ratio unbounded.
#[test]
fn dividing_by_something_that_can_be_zero_is_a_violation() {
    let unguarded = "(declare-const d Real)(declare-const c Real)\
                     (assert (= d 5.0))(assert (>= c 0.0))(assert (<= c 9.0))";
    assert!(rejected(unguarded, "(/ d c)").contains("divides by c"));
    let guarded = format!("{unguarded}(assert (>= c 2.0))");
    let found = solve(&guarded, Direction::Maximize, "(/ d c)");
    assert_eq!(found.value.as_deref(), Some("5/2"));
    assert_eq!(found.status, OptimumStatus::ProvenBest);
}

#[test]
fn quantifiers_and_functions_are_violations() {
    assert!(rejected(
        "(declare-const x Int)(assert (forall ((y Int)) (=> (> y 0) (> x y))))",
        "x"
    )
    .contains("quantifiers"));
    assert!(rejected(
        "(declare-fun f (Int) Int)(declare-const x Int)(assert (> (f x) 0))",
        "x"
    )
    .contains("functions"));
}

#[test]
fn an_irrational_best_value_is_marked_as_cut() {
    let found = solve(
        "(declare-const x Real)(assert (>= x 0.0))(assert (>= (* x x) 2.0))",
        Direction::Minimize,
        "x",
    );
    assert_eq!(found.status, OptimumStatus::ProvenBest);
    assert!(found.value.unwrap().starts_with("about 1.41421"));
}

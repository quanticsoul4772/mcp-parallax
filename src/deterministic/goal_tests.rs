//! `check` with a goal, end to end over a stand-in translator and the real
//! engine.

use super::*;
use crate::deterministic::check::{run_with, CheckDeps};
use crate::deterministic::contract::CheckParams;
use crate::deterministic::translate::{self, TRANSLATE_MODE_ID};
use crate::traits::client::{Completion, MockModelClient};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const TOWERS: &str = "(declare-const a Int)\n(declare-const b Int)\n(declare-const r Int)\n\
    (assert (>= a 0))\n(assert (>= b 0))\n(assert (= (+ a b) 4))\n\
    (assert (>= r 0))\n(assert (<= r 30))\n\
    (assert (>= (* 50 a r) 2500))\n(assert (>= (* 50 b r) 2500))";

fn reply(form: &str, direction: &str, objective: &str, stated: &str, best: &str) -> Value {
    json!({
        "checkable": true, "direction": direction, "form": form, "objective": objective,
        "reason": "", "stated": stated, "stated_best": best,
    })
}

/// Run `check` with a goal against scripted translator replies; returns the
/// outcome and the prompts sent.
async fn run_goal(replies: Vec<Value>) -> (Result<CheckResult, AppError>, Vec<String>) {
    let mut registry = ModeRegistry::new();
    translate::register(&mut registry).unwrap();
    register(&mut registry).unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&prompts);
    let count = replies.len();
    let replies = Mutex::new(replies.into_iter());
    let mut client = MockModelClient::new();
    client
        .expect_complete()
        .times(count)
        .returning(move |prompt, _| {
            seen.lock().unwrap().push(prompt.to_string());
            Ok(Completion {
                value: replies.lock().unwrap().next().unwrap(),
                input_tokens: 10,
                output_tokens: 5,
                reported_cost_micros: None,
            })
        });
    let deps = CheckDeps {
        model_client: Arc::new(client),
        translate_mode: registry.get(TRANSLATE_MODE_ID).unwrap().clone(),
        goal_mode: registry.get(GOAL_MODE_ID).unwrap().clone(),
        input_max_chars: 50_000,
    };
    let params = CheckParams {
        claim: "four soldiers can destroy both towers within 30 rounds".to_string(),
        goal: Some("smallest r".to_string()),
        context: Some("each tower has 2500 health".to_string()),
        effort: None,
    };
    let outcome = run_with(&deps, &params, deps.model_client.as_ref())
        .await
        .map(|(result, input, output)| {
            assert_eq!((input, output), (10 * count as u64, 5 * count as u64));
            result
        });
    let sent = prompts.lock().unwrap().clone();
    (outcome, sent)
}

async fn result_of(reply: Value) -> CheckResult {
    run_goal(vec![reply]).await.0.unwrap()
}

#[tokio::test]
async fn the_towers_claim_is_supported_and_the_smallest_round_is_25() {
    let (outcome, prompts) =
        run_goal(vec![reply(TOWERS, "minimize", "r", "satisfiable", "")]).await;
    let result = outcome.unwrap();
    assert!(prompts[0].contains("Goal: smallest r"));
    assert!(!prompts[0].contains("<<"), "{}", prompts[0]);
    assert_eq!(result.verdict, Verdict::Supported);
    assert_eq!(result.engine, Some(Engine::Constraints));
    assert_eq!(result.engine_result.as_deref(), Some("sat"));
    assert!(result
        .formal_form
        .as_deref()
        .unwrap()
        .ends_with("\n(minimize r)"));
    let optimum = result.optimum.unwrap();
    assert_eq!(optimum.status, OptimumStatus::ProvenBest);
    assert_eq!(optimum.value.as_deref(), Some("25"));
    let assignment = optimum.assignment.unwrap();
    assert!(assignment.contains("a -> 2") && assignment.contains("b -> 2"));
    // The witness is the best assignment, not just any that fits.
    assert_eq!(result.witness, Some(assignment));
    assert!(result.explanation.contains("smallest value of `r` is 25"));
    assert_eq!(result.parts.len(), 1);
}

#[tokio::test]
async fn an_unbounded_goal_is_reported_as_unbounded() {
    let result = result_of(reply(
        "(declare-const x Int)(assert (>= x 3))",
        "maximize",
        "x",
        "satisfiable",
        "",
    ))
    .await;
    assert_eq!(result.verdict, Verdict::Supported);
    let optimum = result.optimum.unwrap();
    assert_eq!(optimum.status, OptimumStatus::Unbounded);
    assert_eq!(optimum.value, None);
    assert_eq!(optimum.assignment, None);
    assert!(result.witness.is_some());
    assert!(result.explanation.contains("unbounded"));
    assert!(result.explanation.contains("an example"));
}

#[tokio::test]
async fn a_claimed_best_value_is_judged_against_the_proven_one() {
    for (condition, verdict) in [
        ("(= best 25)", Verdict::Supported),
        ("(= best 29)", Verdict::Refuted),
    ] {
        let result = result_of(reply(TOWERS, "minimize", "r", "best", condition)).await;
        assert_eq!(result.verdict, verdict, "{condition}");
        assert_eq!(result.optimum.unwrap().value.as_deref(), Some("25"));
        assert!(result.explanation.contains(condition));
    }
    // A best value claimed where none exists.
    let result = result_of(reply(
        "(declare-const x Int)(assert (>= x 3))",
        "maximize",
        "x",
        "best",
        "(= best 3)",
    ))
    .await;
    assert_eq!(result.verdict, Verdict::Refuted);
    assert!(result.explanation.contains("there is no best value"));
}

/// An unproven value settles nothing about a claimed best value, and the
/// value found is still returned, marked.
#[test]
fn an_unproven_value_does_not_settle_a_claimed_best_value() {
    let problem = Problem {
        script: "(assert true)".to_string(),
        objective: "d".to_string(),
        direction: Direction::Minimize,
        stated_best: Some("(= best 3)".to_string()),
    };
    let found = Optimized {
        status: OptimumStatus::NotProven,
        value: Some("3".to_string()),
        assignment: Some("d -> 3".to_string()),
        stated_best_holds: None,
    };
    let result = assemble("c", &problem, Stated::Best, found.clone(), 1);
    assert_eq!(result.verdict, Verdict::NotCheckable);
    assert!(result.engine.is_none() && result.formal_form.is_none());
    assert!(result.engine_result.is_none() && result.witness.is_none());
    assert!(result.reason.unwrap().contains("could not prove"));
    let optimum = result.optimum.unwrap();
    assert_eq!(optimum.value.as_deref(), Some("3"));
    assert_eq!(optimum.assignment.as_deref(), Some("d -> 3"));
    assert!(result.explanation.contains("could not prove"));
    for said in ["only where the search stopped", "may have no limit"] {
        assert!(result.explanation.contains(said), "{}", result.explanation);
    }
    // The constraints were met all the same, which settles that claim.
    let possible = assemble(
        "c",
        &problem,
        Stated::System(Polarity::Satisfiable),
        found,
        1,
    );
    assert_eq!(possible.verdict, Verdict::Supported);
    assert!(possible.explanation.contains("could not prove"));
}

/// Where no assignment gives the value, the one at hand is only the witness.
#[test]
fn an_example_assignment_is_not_shown_as_the_optimum() {
    let problem = Problem {
        script: "(assert true)".to_string(),
        objective: "x".to_string(),
        direction: Direction::Maximize,
        stated_best: None,
    };
    for (status, value) in [
        (OptimumStatus::Unbounded, None),
        (OptimumStatus::NotReached, Some("5".to_string())),
    ] {
        let found = Optimized {
            status,
            value: value.clone(),
            assignment: Some("x -> 4".to_string()),
            stated_best_holds: None,
        };
        let stated = Stated::System(Polarity::Satisfiable);
        let result = assemble("c", &problem, stated, found, 1);
        let optimum = result.optimum.unwrap();
        assert_eq!((optimum.value, optimum.assignment), (value, None));
        assert_eq!(result.witness.as_deref(), Some("x -> 4"));
        assert!(
            result.explanation.contains("an example"),
            "{}",
            result.explanation
        );
    }
}

#[tokio::test]
async fn impossible_constraints_refute_the_claim_and_leave_no_value() {
    let script = "(declare-const r Int)(assert (> r 30))(assert (< r 20))";
    let result = result_of(reply(script, "minimize", "r", "satisfiable", "")).await;
    assert_eq!(result.verdict, Verdict::Refuted);
    assert_eq!(result.engine_result.as_deref(), Some("unsat"));
    assert!(result.witness.is_none());
    let optimum = result.optimum.unwrap();
    assert_eq!(optimum.status, OptimumStatus::Infeasible);
    let result = result_of(reply(script, "minimize", "r", "unsatisfiable", "")).await;
    assert_eq!(result.verdict, Verdict::Supported);
}

#[tokio::test]
async fn a_declined_goal_is_not_checkable_with_no_optimum() {
    let result = result_of(json!({
        "checkable": false, "direction": "", "form": "", "objective": "",
        "reason": "tower health is not given", "stated": "", "stated_best": "",
    }))
    .await;
    assert_eq!(result.verdict, Verdict::NotCheckable);
    assert_eq!(result.reason.as_deref(), Some("tower health is not given"));
    assert!(result.optimum.is_none());
}

#[tokio::test]
async fn a_rejected_goal_is_retried_once_with_the_violation() {
    let bad = reply(TOWERS, "minimize", "rounds", "satisfiable", "");
    let good = reply(TOWERS, "minimize", "r", "satisfiable", "");
    let (outcome, prompts) = run_goal(vec![bad.clone(), good]).await;
    assert_eq!(outcome.unwrap().translation_attempts, 2);
    assert!(prompts[1].contains("REJECTED") && prompts[1].contains("goal term"));

    let error = run_goal(vec![bad.clone(), bad]).await.0.unwrap_err();
    assert!(matches!(error.root(), AppError::ValidationFailure(_)));
    assert_eq!(error.billed(), (20, 10));
}

#[test]
fn inconsistent_replies_are_violations_naming_the_field() {
    let violation = |value: Value| {
        validate_goal(&serde_json::from_value(value).unwrap())
            .unwrap_err()
            .0
    };
    let ok = "(declare-const x Int)(assert (> x 0))";
    for (value, field) in [
        (reply(ok, "smallest", "x", "satisfiable", ""), "'direction'"),
        (reply(ok, "minimize", " ", "satisfiable", ""), "'objective'"),
        (
            reply(ok, "minimize", "x ; c", "satisfiable", ""),
            "'objective'",
        ),
        (reply(ok, "minimize", "x", "maybe", ""), "'stated'"),
        (reply(ok, "minimize", "x", "best", ""), "'stated_best'"),
        (
            reply(ok, "minimize", "x", "satisfiable", "(= best 1)"),
            "'stated_best'",
        ),
        (
            reply(
                "(assert true)(minimize x)",
                "minimize",
                "x",
                "satisfiable",
                "",
            ),
            "(minimize",
        ),
        (reply("", "minimize", "x", "satisfiable", ""), "script"),
    ] {
        let message = violation(value);
        assert!(message.contains(field), "{field}: {message}");
    }
}

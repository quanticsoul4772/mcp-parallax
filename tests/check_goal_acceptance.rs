//! Acceptance tests for how `check` reports a goal that has no best value.
//!
//! The rule: `optimum.assignment` is filled only when it gives
//! `optimum.value`. An example that merely meets the constraints stays in
//! `witness`, so it cannot be read as the answer. And a goal that is a product
//! of variables is reported `unbounded` when that can be proved.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use async_trait::async_trait;
use mcp_parallax::deterministic::check::{run_with, CheckDeps};
use mcp_parallax::deterministic::contract::{CheckParams, CheckResult};
use mcp_parallax::deterministic::goal::{self, GOAL_MODE_ID};
use mcp_parallax::deterministic::translate::{self, TRANSLATE_MODE_ID};
use mcp_parallax::deterministic::{OptimumStatus, Verdict};
use mcp_parallax::error::AppError;
use mcp_parallax::modes::ModeRegistry;
use mcp_parallax::traits::client::{Completion, ModelClient};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A translator that always gives the same reply; the engine is the real one.
struct Scripted(Value);

#[async_trait]
impl ModelClient for Scripted {
    async fn complete(&self, _prompt: &str, _schema: &Value) -> Result<Completion, AppError> {
        Ok(Completion {
            value: self.0.clone(),
            input_tokens: 1,
            output_tokens: 1,
            reported_cost_micros: None,
        })
    }
}

async fn solve(form: &str, direction: &str, objective: &str) -> CheckResult {
    let mut registry = ModeRegistry::new();
    translate::register(&mut registry).unwrap();
    goal::register(&mut registry).unwrap();
    let client = Arc::new(Scripted(json!({
        "checkable": true, "direction": direction, "form": form, "objective": objective,
        "reason": "", "stated": "satisfiable", "stated_best": "",
    })));
    let deps = CheckDeps {
        model_client: client.clone(),
        translate_mode: registry.get(TRANSLATE_MODE_ID).unwrap().clone(),
        goal_mode: registry.get(GOAL_MODE_ID).unwrap().clone(),
        input_max_chars: 50_000,
    };
    let params = CheckParams {
        claim: "income from t towers and p patterns".to_string(),
        goal: Some("best income".to_string()),
        context: None,
        effort: None,
    };
    run_with(&deps, &params, client.as_ref()).await.unwrap().0
}

const TOWERS_AND_PATTERNS: &str = "(declare-const t Int)\n(declare-const p Int)\n\
    (assert (>= t 0))\n(assert (<= t 25))\n(assert (>= p 0))";

/// Unbounded: no value, no assignment beside it, and an example kept as the
/// witness that the constraints can be met.
fn assert_unbounded(result: &CheckResult) {
    let optimum = result.optimum.as_ref().unwrap();
    assert_eq!(optimum.status, OptimumStatus::Unbounded);
    assert_eq!(optimum.value, None);
    assert_eq!(optimum.assignment, None, "reads as an answer");
    assert_eq!(result.verdict, Verdict::Supported);
    assert!(result.witness.is_some());
    assert!(
        result.explanation.contains("unbounded") && result.explanation.contains("example"),
        "{}",
        result.explanation
    );
}

#[tokio::test]
async fn a_linear_unbounded_goal_shows_no_assignment_as_its_answer() {
    let form = "(declare-const p Int)\n(assert (>= p 0))";
    assert_unbounded(&solve(form, "maximize", "(+ 100 (* 30 p))").await);
}

/// Reported `not_proven` with a meaningless value before. Holding t at a value
/// already found makes the product linear, and a narrower problem with no limit
/// proves the whole one has none.
#[tokio::test]
async fn an_unbounded_product_is_proved_unbounded_well_inside_the_budget() {
    let started = Instant::now();
    let goal = "(+ (* 10 t) (* 3 p t))";
    assert_unbounded(&solve(TOWERS_AND_PATTERNS, "maximize", goal).await);
    let goal = "(- (* 7 t) (* 3 p t))";
    assert_unbounded(&solve(TOWERS_AND_PATTERNS, "minimize", goal).await);
    assert!(
        started.elapsed() < Duration::from_secs(24),
        "two goals took {:?}",
        started.elapsed()
    );
}

/// The new proof must not call a bounded product unbounded.
#[tokio::test]
async fn bounded_products_still_get_their_proven_best_value() {
    for (limit, best) in [
        ("(assert (<= p 40))", "3250"),
        ("(assert (<= (+ t p) 30))", "833"),
    ] {
        let form = format!("{TOWERS_AND_PATTERNS}\n{limit}");
        let result = solve(&form, "maximize", "(+ (* 10 t) (* 3 p t))").await;
        let optimum = result.optimum.unwrap();
        assert_eq!(optimum.status, OptimumStatus::ProvenBest, "{limit}");
        assert_eq!(optimum.value.as_deref(), Some(best), "{limit}");
        assert!(optimum.assignment.is_some(), "{limit}");
    }
}

/// A limit that is approached but never met has no assignment that gives it.
#[tokio::test]
async fn a_limit_never_reached_shows_no_assignment_beside_the_limit() {
    let form = "(declare-const x Real)\n(assert (< x 5.0))";
    let result = solve(form, "maximize", "x").await;
    let optimum = result.optimum.unwrap();
    assert_eq!(optimum.status, OptimumStatus::NotReached);
    assert_eq!(optimum.value.as_deref(), Some("5"));
    assert_eq!(optimum.assignment, None);
    assert!(result.witness.is_some());
    assert!(result.explanation.contains("example"));
}

//! Z3 term helpers for the optimizer: what a problem's terms contain, how two
//! values compare, and how a value is written for a reader.

use crate::deterministic::{Direction, Violation};
use std::collections::HashSet;
use z3::ast::{Ast, Bool, Dynamic, Real};
use z3::{DeclKind, Model};

/// What the proofs need to know about the problem's terms.
pub(super) struct Terms {
    /// Every declared constant in use.
    pub(super) constants: Vec<Dynamic>,
    /// Every divisor that is not a plain nonzero number.
    pub(super) divisors: Vec<Dynamic>,
}

impl Terms {
    #[allow(clippy::mutable_key_type)] // a Z3 term's identity never changes
    pub(super) fn collect(constraints: &[Bool], objective: &Dynamic) -> Result<Self, Violation> {
        let mut terms = Self {
            constants: Vec::new(),
            divisors: Vec::new(),
        };
        let mut seen = HashSet::new();
        let mut stack: Vec<Dynamic> = constraints.iter().map(Dynamic::from).collect();
        stack.push(objective.clone());
        while let Some(term) = stack.pop() {
            if !seen.insert(term.clone()) {
                continue;
            }
            if !term.is_app() {
                return Err(Violation(
                    "the script must not use quantifiers (forall, exists)".to_string(),
                ));
            }
            let children = term.children();
            match term.decl().kind() {
                DeclKind::Uninterpreted if children.is_empty() => terms.constants.push(term),
                DeclKind::Uninterpreted => {
                    return Err(Violation(
                        "the script must declare constants only, with no functions".to_string(),
                    ));
                }
                DeclKind::Div | DeclKind::Idiv | DeclKind::Mod | DeclKind::Rem => {
                    terms.divisors.extend(
                        children
                            .iter()
                            .skip(1)
                            .filter(|d| !is_nonzero_number(d))
                            .cloned(),
                    );
                }
                _ => {}
            }
            stack.extend(children);
        }
        Ok(terms)
    }
}

/// "`a` is better than `b`", or at least as good with `or_equal`.
pub(super) fn better(direction: Direction, a: &Dynamic, b: &Dynamic, or_equal: bool) -> Bool {
    let (low, high) = match direction {
        Direction::Minimize => (a, b),
        Direction::Maximize => (b, a),
    };
    match (low.as_int(), high.as_int()) {
        (Some(low), Some(high)) if or_equal => low.le(high),
        (Some(low), Some(high)) => low.lt(high),
        _ => match (as_real(low), as_real(high)) {
            (Some(low), Some(high)) if or_equal => low.le(high),
            (Some(low), Some(high)) => low.lt(high),
            // Unreachable for number terms; false keeps it from proving
            // anything through `holds`.
            _ => Bool::from_bool(false),
        },
    }
}

pub(super) fn as_real(term: &Dynamic) -> Option<Real> {
    term.as_real()
        .or_else(|| term.as_int().map(|i| i.to_real()))
}

pub(super) fn is_zero(term: &Dynamic) -> Bool {
    as_real(term).map_or_else(
        || Bool::from_bool(true),
        |real| real.eq(Real::from_rational(0, 1)),
    )
}

/// Whether a closed condition is true.
pub(super) fn holds(condition: &Bool) -> bool {
    condition.simplify().as_bool() == Some(true)
}

pub(super) fn is_number(term: &Dynamic) -> bool {
    term.is_app() && matches!(term.decl().kind(), DeclKind::Anum | DeclKind::Agnum)
}

pub(super) fn is_nonzero_number(term: &Dynamic) -> bool {
    let term = term.simplify();
    is_number(&term) && is_zero(&term).simplify().as_bool() == Some(false)
}

/// A number as a reader writes it: `25`, `5/2`, or for an irrational value
/// its decimal digits marked as cut.
pub(super) fn render(value: &Dynamic) -> String {
    if let Some(int) = value.as_int() {
        return int
            .as_i128()
            .map_or_else(|| int.to_string(), |i| i.to_string());
    }
    let Some(real) = value.as_real() else {
        return value.to_string();
    };
    match real.as_rational() {
        Some((numerator, 1)) => numerator.to_string(),
        Some((numerator, denominator)) => format!("{numerator}/{denominator}"),
        None if value.decl().kind() == DeclKind::Agnum => format!("about {}", real.approx(10)),
        None => real.to_string(),
    }
}

pub(super) fn render_model(model: &Model) -> String {
    model.to_string().trim().to_string()
}

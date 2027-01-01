//! What a reasoning tool's result says about text that hooks on the computer
//! added to its model calls (`claude_cli`).
//!
//! The figures come from the invocation's meter. The added text is never part
//! of a result.

use crate::telemetry::OutsideTextTotals;
use serde::Serialize;

/// What the figures mean, said by the server.
const NOTE: &str = "The computer's hooks added their own text to some of these model calls. \
    The model was told it is not part of the request; whether it changed the answer is not known.";

/// Text that hooks on the computer added to this call's model calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct OutsideText {
    /// The model calls that got such text.
    pub calls: u32,
    /// The hook events that added it, sorted.
    pub hooks: Vec<String>,
    /// Its characters over those calls.
    pub characters: u64,
    /// What this means for the result.
    pub note: String,
}

/// A tool's result, with [`OutsideText`] beside its own fields when there was
/// any.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct WithOutsideText<T> {
    /// The tool's own result.
    #[serde(flatten)]
    pub result: T,
    /// Present when hooks on the computer added text to some of the model
    /// calls behind this result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_text: Option<OutsideText>,
}

impl<T> WithOutsideText<T> {
    /// `result` with what the invocation's meter counted.
    #[must_use]
    pub fn new(result: T, added: Option<OutsideTextTotals>) -> Self {
        Self {
            result,
            outside_text: added.map(|added| OutsideText {
                calls: added.calls,
                hooks: added.hooks.into_iter().collect(),
                characters: added.characters,
                note: NOTE.to_string(),
            }),
        }
    }
}

impl<T> std::ops::Deref for WithOutsideText<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.result
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::Value;

    const CONTRACTS: [&str; 8] = [
        include_str!("../../specs/001-core-layer/contracts/verify.tool.json"),
        include_str!("../../specs/002-unstick-mode/contracts/unstick.tool.json"),
        include_str!("../../specs/004-research-layer/contracts/research.tool.json"),
        include_str!("../../specs/005-deterministic-layer/contracts/check.tool.json"),
        include_str!("../../specs/008-grounded-verify/contracts/grounded_verify.tool.json"),
        include_str!("../../specs/012-diverge-perspectives/contracts/diverge.tool.json"),
        include_str!("../../specs/013-decide-methodology/contracts/decide.tool.json"),
        include_str!("../../specs/014-preference-elicitation/contracts/elicit.tool.json"),
    ];

    /// Each reasoning tool's contract file documents the same `outside_text`
    /// fields the type publishes, all of them required.
    #[test]
    fn every_contract_documents_the_field_as_published() {
        let derived = serde_json::to_value(schemars::schema_for!(OutsideText)).unwrap();
        let names = |v: &Value| -> Vec<String> {
            let mut names: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            names.sort();
            names
        };
        let published = names(&derived["properties"]);
        for contract in CONTRACTS {
            let contract: Value = serde_json::from_str(contract).unwrap();
            let field = &contract["outputSchema"]["properties"]["outside_text"];
            assert_eq!(
                names(&field["properties"]),
                published,
                "{}",
                contract["name"]
            );
            let mut required: Vec<&str> = field["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_str().unwrap())
                .collect();
            required.sort_unstable();
            assert_eq!(required, published, "{}", contract["name"]);
        }
    }
}

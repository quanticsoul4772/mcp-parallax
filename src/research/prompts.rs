//! The research pipeline's model-hop bundles: prompt templates, constrained
//! output shapes (flat + closed — Principle II), and their boot-time
//! registration. Internal only — never in the tool catalog.

use crate::error::AppError;
use crate::modes::{CorrectiveMode, ModeRegistry};
use crate::research::{extract, same_meaning};
use serde::Deserialize;

/// Registry id of the scope mode.
pub const SCOPE_MODE_ID: &str = "research_scope";
/// Registry id of the claim-extraction mode.
pub const EXTRACT_MODE_ID: &str = "research_extract";
/// Registry id of the same-meaning claim merge mode.
pub const MERGE_MODE_ID: &str = "research_merge";
/// Registry id of the synthesis mode.
pub const SYNTH_MODE_ID: &str = "research_synthesize";

const SCOPE_PROMPT_TEMPLATE: &str = "\
You are scoping a web research run. Decompose the question into distinct \
search angles (each a search query a web search engine can answer, no more \
than <<angles_max>>) and the falsifiable sub-questions a good answer must \
settle (no more than 7). Angles must differ materially — different terms, \
different facets — not rephrasings. If a key term in the question has \
multiple well-known referents, every angle must target the referent the \
question intends — never a same-named unrelated subject.<<focus_clause>>\
\n\nQuestion: <<question>>";

/// The research verify prompt's version, part of the research-claims settle
/// key (073 FR-012).
///
/// Raise it by hand whenever [`RESEARCH_VERIFY_TEMPLATE`] or anything else
/// research verification sends changes: the ensemble's labels are the
/// reference a settle threshold is measured on.
pub const RESEARCH_VERIFY_PROMPT_VERSION: u32 = 1;

/// Refute-biased verification template (research.md 004 D3, amended
/// 2026-07-24): same schema and ensemble machinery as `verify`, adversarial
/// stance, judged against the source excerpts the pipeline places in the
/// context — never the judge's own priors, which systematically refute true
/// post-cutoff facts. The placeholders are the ones `verify::run`'s prompt
/// builder replaces.
const RESEARCH_VERIFY_TEMPLATE: &str = "\
You are an adversarial fact-checker. Attempt to REFUTE the claim below \
against the source excerpts provided in the context. The excerpts are the \
evidence under test: judge from them, not from memory — your knowledge may \
be stale, and a claim your memory cannot confirm is not thereby false. \
Default to refuted when the excerpts cannot establish the claim: \
uncertainty is a refutation, and your refutation must name exactly what \
the excerpts could not establish or what contradicts the claim. Return \
supported only when the claim withstands your attempt against the \
excerpts.\n\nClaim: <<claim>>\n\nContext: <<context>>";

const SYNTH_PROMPT_TEMPLATE: &str = "\
You are writing the executive synthesis of a completed research run. Use \
ONLY the verified findings below — cite them inline with their source \
tokens exactly as given (for example [s3]). Never cite a source not listed. \
Surface uncertainty honestly; never state unestablished or unverified content as \
fact. Keep the answer under 8000 characters. List what remains unanswered \
as gaps (short phrases, each under 500 characters). For EVERY gap, \
give the matching entry in gap_targets IN THE SAME ORDER: gap_targets[i] is \
the 1-based number of the sub-question that gaps[i] concerns, counting the \
sub-questions listed below from 1, or 0 when the gap concerns no single one \
of them. The two arrays MUST be the same length.\
<<retry_clause>>\n\nQuestion: <<question>>\n\nSub-questions a good answer \
settles:\n<<sub_questions>>\n\nVerified findings (cite by token):\n\
<<findings>>\n\nNot established by the sources (the checker could not confirm these \
from the excerpts; that does not show them false). Do NOT assert them; \
if you mention one, say the sources did not establish it, never that \
it was refuted or is false:\n<<refuted>>";

/// The scope call's constrained output (flat + closed).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct ScopeOut {
    /// Search angles.
    pub(crate) angles: Vec<String>,
    /// Falsifiable sub-questions.
    pub(crate) sub_questions: Vec<String>,
}

/// The synthesis call's constrained output (flat + closed).
///
/// It carries no length bounds: the sanitizer strips them from the grammar,
/// so the model never sees them, and a bound enforced only by the local
/// validator failed whole runs. The prompt states the bounds instead;
/// synthesis retries an over-long answer, and assembly caps the gaps.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct SynthOut {
    /// The answer prose with inline `[sN]` citations, under
    /// [`MAX_ANSWER_CHARS`](crate::research::MAX_ANSWER_CHARS).
    pub(crate) answer: String,
    /// Unanswered sub-questions / honest gaps. Assembly publishes the first
    /// [`MAX_GAPS`](crate::research::MAX_GAPS), each cut to
    /// [`MAX_GAP_CHARS`](crate::research::MAX_GAP_CHARS), after coverage has
    /// been derived from every target (a run returning 12 gaps used to fail).
    pub(crate) gaps: Vec<String>,
    /// Index-aligned with [`Self::gaps`]: entry *i* is the 1-based
    /// sub-question that `gaps[i]` concerns, or `0` for none (021 FR-003).
    ///
    /// Parallel arrays rather than a list of objects because Principle II
    /// requires mode schemas to stay flat and closed — the idiom `decide`
    /// used for its scores and rationales until 056, when it moved to one
    /// named field per option because the model returned lists of the wrong
    /// length. Arity and range are checked at assembly, since JSON Schema
    /// cannot state a relation between two arrays.
    pub(crate) gap_targets: Vec<u32>,
}

/// Register the research-internal modes (boot-time; enforces flat+closed).
/// These never appear in the tool catalog — they are prompt+schema bundles
/// for the pipeline's model hops.
///
/// # Errors
///
/// Propagates the registry's schema-invariant failure.
pub fn register(registry: &mut ModeRegistry) -> Result<(), AppError> {
    let scope_schema = serde_json::to_value(schemars::schema_for!(ScopeOut))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        SCOPE_MODE_ID,
        "internal: research scope decomposition",
        SCOPE_PROMPT_TEMPLATE,
        scope_schema,
        1,
    )?;
    let extract_schema = serde_json::to_value(schemars::schema_for!(extract::ExtractOut))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        EXTRACT_MODE_ID,
        "internal: research claim extraction",
        extract::EXTRACT_PROMPT_TEMPLATE,
        extract_schema,
        1,
    )?;
    let merge_schema = serde_json::to_value(schemars::schema_for!(same_meaning::MergeOut))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        MERGE_MODE_ID,
        "internal: research same-meaning claim merge",
        same_meaning::MERGE_PROMPT_TEMPLATE,
        merge_schema,
        1,
    )?;
    let synth_schema = serde_json::to_value(schemars::schema_for!(SynthOut))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        SYNTH_MODE_ID,
        "internal: research synthesis",
        SYNTH_PROMPT_TEMPLATE,
        synth_schema,
        1,
    )
}

/// Build the refute-biased verify mode from the registered verify mode:
/// same schema, adversarial template (research.md 004 D3).
#[must_use]
pub fn research_verify_mode(verify_mode: &CorrectiveMode) -> CorrectiveMode {
    let mut mode = verify_mode.clone();
    mode.prompt_template = RESEARCH_VERIFY_TEMPLATE;
    mode
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// The verification step refutes whatever the excerpts cannot establish
    /// (`RESEARCH_VERIFY_TEMPLATE`), so a "refuted" claim is unestablished,
    /// not shown false. On 2026-11-19 the SEP-2577 one-year rule was refuted
    /// although an excerpt reconstructed from the raw SEP text contained its
    /// supporting sentence, and answers then told readers the claim "was
    /// refuted". The synthesis must not pass that label on.
    #[test]
    fn the_synthesis_calls_unestablished_claims_not_established_not_refuted() {
        assert!(!SYNTH_PROMPT_TEMPLATE.contains("Refuted during verification"));
        assert!(!SYNTH_PROMPT_TEMPLATE.contains("never state refuted"));
        assert!(SYNTH_PROMPT_TEMPLATE.contains("never state unestablished or unverified content"));
        let header = "Not established by the sources (the checker could not confirm these \
                      from the excerpts; that does not show them false). Do NOT assert them; \
                      if you mention one, say the sources did not establish it, never that \
                      it was refuted or is false:";
        assert_eq!(SYNTH_PROMPT_TEMPLATE.matches(header).count(), 1);
        // The unestablished claims are listed directly under that header.
        assert!(SYNTH_PROMPT_TEMPLATE.contains(&format!("{header}\n<<refuted>>")));
    }

    /// 021 FR-010: every published figure is computed by the server from run
    /// data, never accepted as a number the model reported about its own work.
    ///
    /// That holds today because the synthesis schema gives the model no
    /// channel to send one — but it held only structurally, with nothing
    /// asserting it, so adding a `confidence` or `coverage` field to `SynthOut`
    /// would have silently handed the model the figure this whole feature
    /// exists to keep out of its hands. This fails the moment someone does.
    #[test]
    fn the_synthesis_schema_gives_the_model_no_way_to_report_a_figure() {
        let schema = serde_json::to_value(schemars::schema_for!(SynthOut)).unwrap();
        let properties = schema["properties"].as_object().unwrap();

        // Exactly the three inputs the server takes from the synthesis pass.
        let mut names: Vec<&str> = properties.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["answer", "gap_targets", "gaps"]);

        for (name, spec) in properties {
            // No published figure may be named here.
            for reserved in ["confidence", "coverage", "refutation", "rate", "score"] {
                assert!(
                    !name.to_lowercase().contains(reserved),
                    "`{name}` looks like a figure the server must compute itself"
                );
            }
            // `gap_targets` is an array of indices into the server's own scope
            // list, not a quantity — so no property may be a scalar number.
            let kind = spec["type"].as_str().unwrap_or_default();
            assert!(
                kind != "number" && kind != "integer",
                "`{name}` is a scalar {kind}: the model must not send figures"
            );
        }
    }
}

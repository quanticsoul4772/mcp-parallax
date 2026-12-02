//! Phase 5: server-assembled findings and the grounded synthesis call
//! (research.md 004 D7; FR-003).
//!
//! The model writes prose, gap phrasing, and the sub-question each gap
//! concerns (021 `gap_targets` — a bounded, range-checked index into the
//! server's own scope list, never a number it reports directly). Findings,
//! support labels, confidences, disagreements, and sources are functions of
//! pipeline state assembled here; the grounding gate validates the prose's
//! citation tokens with one violation-fed retry, then demotes — nothing
//! ungrounded ever leaves the server.
//!
//! v1 narrowing (named, research.md D7): disagreement positions reflect the
//! *verification-panel* split, not per-source stances — the per-source stance
//! breakdown is not tracked because claims merge across sources at dedup.

use crate::error::AppError;
use crate::modes::CorrectiveMode;
use crate::research::contract::{Disagreement, KeyFinding, Position, ResearchParams, StopReason};
use crate::research::grounding;
use crate::research::prompts::SynthOut;
use crate::research::{
    RunMeter, ScopePlan, SourceRecord, Support, VerifiedClaim, MAX_ANSWER_CHARS,
};
use crate::schema::validate;
use crate::traits::client::ModelClient;
use std::collections::{BTreeMap, BTreeSet};

/// Server-assembled findings and disagreements (D7 — never model-written).
pub struct Assembled {
    pub findings: Vec<KeyFinding>,
    pub disagreements: Vec<Disagreement>,
}

pub fn assemble(surviving: &[VerifiedClaim]) -> Assembled {
    let mut findings = Vec::new();
    let mut disagreements = Vec::new();
    for v in surviving {
        findings.push(KeyFinding {
            claim: v.claim.text.clone(),
            support: v.support,
            confidence: v.confidence,
            sources: v.claim.source_ids.clone(),
            settled_by: v.settled_by,
        });
        if v.support == Support::Contested {
            // v1 positions reflect the verification split (the per-source
            // stance breakdown is not tracked — claims merge across sources).
            disagreements.push(Disagreement {
                claim: v.claim.text.clone(),
                positions: vec![
                    Position {
                        stance: "supported by part of the verification panel".to_string(),
                        sources: v.claim.source_ids.clone(),
                    },
                    Position {
                        stance: if v.findings.is_empty() {
                            "challenged by part of the verification panel".to_string()
                        } else {
                            format!("challenged: {}", v.findings.join(" | "))
                        },
                        sources: v.claim.source_ids.clone(),
                    },
                ],
            });
        }
    }
    Assembled {
        findings,
        disagreements,
    }
}

/// Synthesis with the grounding gate: one attempt, one violation-fed retry,
/// then demotion (FR-003; never an ungrounded claim). A demotion records
/// `StopReason::Grounding` only when no earlier ceiling reason exists.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // the gate needs exactly this run state
pub async fn synthesize_grounded(
    model_client: &dyn ModelClient,
    model: &str,
    synth_mode: &CorrectiveMode,
    params: &ResearchParams,
    plan: &ScopePlan,
    surviving: &[VerifiedClaim],
    refuted: &[VerifiedClaim],
    source_meta: &BTreeMap<String, &SourceRecord>,
    fetched_ids: &BTreeSet<String>,
    meter: &RunMeter,
    stop_reason: &mut Option<StopReason>,
) -> Result<Synthesized, AppError> {
    let findings_block = surviving
        .iter()
        .map(|v| {
            let tokens = v
                .claim
                .source_ids
                .iter()
                .fold(String::new(), |mut acc, id| {
                    acc.push('[');
                    acc.push_str(id);
                    acc.push(']');
                    acc
                });
            let titles = v
                .claim
                .source_ids
                .iter()
                .filter_map(|id| source_meta.get(id))
                .map(|s| s.title.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            format!(
                "- ({}, confidence {:.2}) {} {tokens} — {titles}",
                match v.support {
                    Support::Confirmed => "confirmed",
                    Support::Contested => "contested",
                    Support::Unverified => "unverified, single-source",
                    Support::Refuted => "refuted",
                },
                v.confidence,
                v.claim.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let refuted_block = if refuted.is_empty() {
        "(none)".to_string()
    } else {
        refuted
            .iter()
            .map(|v| format!("- {}", v.claim.text))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let sub_questions_block = if plan.sub_questions.is_empty() {
        "(none scoped)".to_string()
    } else {
        // Numbered, not bulleted: the prompt asks the model to key each gap to
        // "the 1-based number of the sub-question", and a bulleted list makes
        // it count unlabelled lines to produce an index that determines a
        // published figure. `decide` numbers its options for the same reason
        // (`decide.rs`: `option_01_score` is for option 1 as listed, 056). A wrong-but-in-range key
        // is the one failure here that nothing downstream can catch — it
        // passes the arity check and the range discard, and silently reports
        // the wrong sub-question as unsettled.
        plan.sub_questions
            .iter()
            .enumerate()
            .map(|(i, q)| format!("{}. {q}", i + 1))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let finding_sources: Vec<Vec<String>> = surviving
        .iter()
        .map(|v| v.claim.source_ids.clone())
        .collect();

    let mut retry_clause = String::new();
    // Which check rejected the last attempt, so the demotion below reports the
    // failure that actually happened rather than inheriting the grounding
    // gate's (021).
    let mut last_rejection = Rejection::Grounding;
    for _attempt in 0..2 {
        let prompt = synth_mode
            .prompt_template
            .replace("<<retry_clause>>", &retry_clause)
            .replace("<<question>>", params.question.trim())
            .replace("<<sub_questions>>", &sub_questions_block)
            .replace("<<findings>>", &findings_block)
            .replace("<<refuted>>", &refuted_block);
        let completion = model_client
            .complete(&prompt, &synth_mode.sanitized_schema)
            .await?;
        meter.add(model, completion.input_tokens, completion.output_tokens);
        validate(&synth_mode.output_schema, &completion.value)?;
        let out: SynthOut = serde_json::from_value(completion.value)
            .map_err(|e| AppError::ValidationFailure(format!("synthesis shape: {e}")))?;

        // 021 D2: the two parallel arrays must agree in length. JSON Schema
        // cannot state a relation between two arrays, so this is the local
        // check — the same assembly-time check `decide` used for its option lists before 056. A mismatch
        // feeds the retry rather than being absorbed: reading absent targets
        // as "concerns nothing" would report full coverage for a malformed
        // response, which is the server overstating what it established.
        if out.gap_targets.len() != out.gaps.len() {
            tracing::warn!(
                gaps = out.gaps.len(),
                targets = out.gap_targets.len(),
                "synthesis returned mismatched gap/gap_target arity"
            );
            retry_clause = format!(
                " YOUR PREVIOUS ATTEMPT WAS REJECTED: you returned {} gaps but {} \
                 gap_targets. The two arrays must have exactly the same length — one \
                 target per gap, in the same order.",
                out.gaps.len(),
                out.gap_targets.len()
            );
            last_rejection = Rejection::Arity;
            continue;
        }

        // The answer bound is stated in the prompt but not in the grammar, so
        // it is checked here and fed back rather than failing the run. Cutting
        // the prose instead could drop citations mid-sentence.
        let answer_chars = out.answer.chars().count();
        if answer_chars > MAX_ANSWER_CHARS {
            tracing::warn!(answer_chars, "synthesis answer over the length bound");
            retry_clause = format!(
                " YOUR PREVIOUS ATTEMPT WAS REJECTED: the answer was {answer_chars} \
                 characters. It must be under {MAX_ANSWER_CHARS}; say less."
            );
            last_rejection = Rejection::Length;
            continue;
        }

        match grounding::ground(&out.answer, &finding_sources, fetched_ids) {
            Ok(grounded) => {
                return Ok(Synthesized {
                    answer: out.answer,
                    gaps: out.gaps,
                    gap_targets: out.gap_targets,
                    grounded_ids: grounded.kept_source_ids,
                });
            }
            Err(violations) => {
                tracing::warn!(?violations, "grounding gate rejected the synthesis");
                last_rejection = Rejection::Grounding;
                retry_clause = format!(
                    " YOUR PREVIOUS ATTEMPT WAS REJECTED for citation violations: {}. Cite \
                     only the listed source tokens.",
                    violations.join("; ")
                );
            }
        }
    }

    // Second failure → demotion: nothing ungrounded leaves the server. An
    // earlier budget/deadline reason is preserved over this one.
    let (reason, notice, answer) = match last_rejection {
        Rejection::Grounding => (
            StopReason::Grounding,
            "the synthesis could not be grounded in the fetched sources and was demoted",
            "The synthesis could not be grounded after a retry; see key_findings for \
             the verified claims and gaps for what remains.",
        ),
        Rejection::Arity => (
            StopReason::MalformedSynthesis,
            "the synthesis returned a malformed gap list twice and was demoted",
            "The synthesis returned a malformed response after a retry; see key_findings \
             for the verified claims and gaps for what remains.",
        ),
        Rejection::Length => (
            StopReason::MalformedSynthesis,
            "the synthesis returned an over-long answer twice and was demoted",
            "The synthesis returned an over-long answer after a retry; see key_findings \
             for the verified claims and gaps for what remains.",
        ),
    };
    stop_reason.get_or_insert(reason);
    let mut gaps = vec![notice.to_string()];
    gaps.extend(plan.sub_questions.clone());
    // 021 T020: the demotion notice concerns no single sub-question (0); each
    // appended sub-question is keyed to itself, so a demoted run reports every
    // sub-question unsettled — which is the truth, nothing was grounded.
    let mut gap_targets = vec![0_u32];
    gap_targets
        .extend((1..=plan.sub_questions.len()).map(|i| u32::try_from(i).unwrap_or(u32::MAX)));
    let grounded = grounding::ground("", &finding_sources, fetched_ids)
        .map_or_else(|_| Vec::new(), |g| g.kept_source_ids);
    Ok(Synthesized {
        answer: answer.to_string(),
        gaps,
        gap_targets,
        grounded_ids: grounded,
    })
}

/// Which check rejected an attempt, so a demotion names the cause that
/// actually occurred instead of inheriting the grounding gate's (021).
#[derive(Clone, Copy)]
enum Rejection {
    /// The grounding gate found citation violations.
    Grounding,
    /// `gaps` and `gap_targets` disagreed in length.
    Arity,
    /// The answer exceeded `MAX_ANSWER_CHARS`.
    Length,
}

/// What the synthesis phase produces: the prose, the gaps, the sub-question
/// each gap concerns, and the source ids the grounding gate kept.
///
/// A named struct rather than a fourth tuple element — the tuple was already
/// at three, and unlabelled positions of the same type invite transposition.
pub struct Synthesized {
    /// Answer prose with inline `[sN]` citations.
    pub answer: String,
    /// Honest gaps, published to the caller as plain text.
    pub gaps: Vec<String>,
    /// Index-aligned with [`Self::gaps`]: the 1-based sub-question each gap
    /// concerns, `0` for none. Internal — the caller receives the derived
    /// per-sub-question status instead.
    pub gap_targets: Vec<u32>,
    /// Source ids the grounding gate kept.
    pub grounded_ids: Vec<String>,
}

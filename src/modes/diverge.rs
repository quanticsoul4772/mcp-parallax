//! The Diverge corrective (012) — independent perspectives for anchoring.
//!
//! When the caller is locked onto one framing of a problem, asking the model to
//! "reconsider" in the same context deepens the commitment. `diverge` runs `k`
//! stance-blind passes, each under a distinct **generative** lens (invert the
//! goal, change the actor, shift the horizon, deny the load-bearing assumption,
//! reframe the problem class), so the passes are pushed off the anchored frame in
//! different directions. The server labels each perspective with its lens and
//! returns the set with repeats dropped — the divergence counterpart to
//! `verify`'s convergence. It reuses `verify`'s ensemble orchestration and lens
//! pattern but **not** its verdict aggregation (there is no verdict to converge
//! on): it collects and drops repeats, it does not vote.
//!
//! Each pass first writes the framing anyone would give, whatever their angle,
//! and then has to give a different one, so the lenses do not all land on the
//! obvious idea. The result shows that common framing once, unless the caller
//! passed ideas of its own.
//!
//! Repeats are near-copies found in code and rewordings found by one model call,
//! between the lenses and against the ideas the caller passes in `already_have`
//! ([`repeats`]). Every number a framing states comes back with the caller's
//! words that hold it, or marked as having none ([`numbers`]).

mod numbers;
mod repeats;

use crate::error::AppError;
use crate::modes::verify::dominant_failure_metered;
use crate::modes::{CorrectiveMode, ModeRegistry};
use crate::schema::validate;
use crate::traits::client::ModelClient;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub use numbers::NumberSource;
pub use repeats::REPEATS_MODE_ID;

/// Tool id as exposed over MCP.
pub const DIVERGE_ID: &str = "diverge";

/// The MCP tool description — the routing text (kept in sync with contracts/).
pub const DIVERGE_DESCRIPTION: &str = "Break out of a single framing of a problem. Runs \
    parallel stance-blind passes, each attacking the problem from a distinct angle (invert the \
    goal, change whose problem it is, shift the time horizon, deny the load-bearing assumption, \
    reframe the problem class), and returns a deduplicated set of genuinely different framings - \
    each a one-line reframing plus what it changes, labeled with the angle that produced it. \
    Pass the ideas you already have in already_have and they are kept out of the answer. \
    common_framing is the obvious reframing the angles were told to move away from, shown only \
    without already_have. Each number a framing states comes with a phrase of your text that \
    holds it, or is marked unsourced. Use when you are anchored or tunnel-visioned and need real alternatives, not a \
    more confident version of the framing you already hold. To judge whether a claim is true use \
    verify; to commit to one next step use unstick.";

/// The divergence prompt. Placeholders exist for the lens (a fixed generative
/// perspective, not caller-supplied), the problem, the context, and the ideas
/// already on the caller's list ONLY — no slot for the caller's stance,
/// preferred framing, or history (blindness is structural). The `<<lens>>` slot
/// carries one of [`LENSES`], assigned per pass; `<<nothing_new>>` is the rule
/// for a lens with nothing to add, which depends on whether there is a list.
const PROMPT_TEMPLATE: &str = "You are helping someone who is stuck on ONE framing of a problem \
    see it differently. You know nothing about who they are or which answer they prefer.\n\
    \n\
    Divergence lens for this pass — reframe the problem THROUGH it, do not just restate the \
    problem:\n<<lens>>\n\
    \n\
    Rules:\n\
    1. First write `common_framing`: one self-contained sentence, the reframing of this problem \
    that most reviewers would offer whatever their angle, with no numbers in it. Then produce ONE \
    genuinely different framing of the problem under this lens — a reframing the person locked on \
    the obvious reading would not have reached on their own. It must rest on a different central \
    insight than `common_framing` and lead to a different kind of action. Other passes see the \
    same problem through other angles, so give what only this angle finds.\n\
    2. `framing`: one self-contained sentence stating the alternative framing.\n\
    3. `implication`: one self-contained sentence on what this framing changes or what it would \
    mean to act on it.\n\
    4. Do not judge whether anything is true and do not recommend a single action — only open up \
    a way of seeing the problem. <<nothing_new>>\n\
    5. `number_phrases`: for every number that `framing` or `implication` states, copy the short \
    phrase it comes from, word for word, out of the problem or the context, with enough words to \
    show what the number measures. Read that phrase again before you use the number, and use it \
    only for what it measures: a delay is not an amount. Leave out a number that is in neither text, and return an empty \
    list when you state no number.\n\
    \n\
    Problem the person is anchored on:\n<<problem>>\n\
    \n\
    Context provided with the problem (may be empty):\n<<context>>\n<<already_have>>";

/// Rule 4's ending when the caller passed no ideas.
const NOTHING_NEW_WITHOUT_LIST: &str = "If this lens genuinely yields nothing new, give the \
    closest honest reframing rather than a hollow restatement, and set `nothing_new` to null.";

/// Rule 4's ending when the caller passed ideas: a pass may come back empty.
const NOTHING_NEW_WITH_LIST: &str = "Do not repeat an idea from the list at the end, and do not \
    reword one as if it were new. If this lens yields nothing beyond that list, return an empty \
    `framing` and `implication` and say why in `nothing_new`, in one sentence; otherwise set \
    `nothing_new` to null.";

/// A named generative perspective assigned to a `diverge` pass. The lens changes
/// the *direction* a pass reframes — never *what it knows about the asker* — so
/// stance-blindness is preserved (FR-005).
#[derive(Debug, Clone, Copy)]
struct Lens {
    /// Short identifier, surfaced as the perspective's label (FR-003).
    name: &'static str,
    /// The one-paragraph instruction injected at the `<<lens>>` slot.
    directive: &'static str,
}

/// The fixed divergence lens set (research D1). Pass `i` uses
/// `LENSES[i % LENSES.len()]` (research D2). These are *generative* angles (open
/// the space), the counterpart to `verify`'s *critical* lenses.
const LENSES: &[Lens] = &[
    Lens {
        name: "invert",
        directive: "Flip the goal. What if the opposite of the stated aim were the point — what \
            if the thing being treated as the problem is actually the solution, or the thing to \
            protect? Reframe from the inversion.",
    },
    Lens {
        name: "actor",
        directive: "Change whose problem this is. A different stakeholder, role, or user — the \
            person who maintains it, the newcomer, the one who pays, the adversary — sees this \
            situation as what, exactly? Reframe from their vantage.",
    },
    Lens {
        name: "horizon",
        directive: "Shift the time scale. What does this look like at ten times shorter or ten \
            times longer a horizon — in an hour versus a decade? Reframe around the scale where \
            the real stakes live.",
    },
    Lens {
        name: "assumption",
        directive: "Name the single load-bearing assumption the stated framing quietly rests on, \
            then deny it. If that assumption were false, what does the problem become? Reframe \
            from its negation.",
    },
    Lens {
        name: "class",
        directive: "Reframe the problem's category. What KIND of problem is this really — is it \
            actually a different class (a coordination problem dressed as a technical one, a \
            naming problem dressed as a design one)? Reframe to the truer class.",
    },
];

/// Tool input: the problem the caller is anchored on, plus optional neutral context.
#[derive(Debug, Clone, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct DivergeParams {
    /// The framing the caller is anchored on, stated neutrally.
    pub problem: String,
    /// Optional neutral context a pass may consult — the only extra information a
    /// pass receives. There is no slot for the caller's stance or preferred answer.
    pub context: Option<String>,
    /// Ideas or framings you already have, one per entry. The passes are told
    /// not to repeat them, and a framing that only rewords one is dropped and
    /// listed in `left_out`. State them neutrally, without saying which you
    /// prefer. The one comparison call, which also drops framings that repeat
    /// each other, compares them with this list too; with a list it is made
    /// even when only one framing is left.
    #[serde(default)]
    pub already_have: Option<Vec<String>>,
    /// Reasoning effort for this call alone. Omit to use the deployment's
    /// configured level. Not every model family accepts this; when one rejects
    /// it the error names the model, the level, and the remedies.
    ///
    /// Typed rather than a free string so the accepted levels appear in the
    /// published schema — the consumer of this server is a model reading that
    /// schema, and a prose-only list is not something it can be constrained by.
    #[serde(default)]
    pub effort: Option<crate::routing::Effort>,
    /// Independent passes to run for this call alone. **Minimum 1.** The
    /// effective maximum is the deployment's configured count, not a fixed
    /// number, so it cannot appear in the schema — a request above it is
    /// rejected with an error naming the ceiling.
    ///
    /// May be **lower** than the configured count, never higher: each pass is
    /// a whole model call, so raising it would buy work the operator did not
    /// authorise. Omit to use the configured count. Each pass applies a distinct
    /// generative lens in a fixed order (invert, actor, horizon, assumption,
    /// class), so a lower count leaves out the last ones; the result names them
    /// in `lenses_not_run`.
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub passes: Option<u8>,
}

/// What each pass is grammar-constrained to produce (data-model.md).
///
/// Flat, nothing for the sanitizer to strip. The lens is NOT a model field; the
/// server assigns and labels it by pass index (FR-003).
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct DivergePass {
    /// The framing of this problem that anyone would give, whatever their
    /// angle. The name sorts before `framing` in the schema, so the model
    /// writes it first.
    pub common_framing: String,
    /// The one-line reframing of the problem under this pass's lens.
    pub framing: String,
    /// What this framing changes / its key consequence.
    pub implication: String,
    /// For each number stated above, the phrase of the problem or context it
    /// comes from, word for word.
    pub number_phrases: Vec<String>,
    /// Why this lens yields nothing beyond the listed ideas, or null.
    pub nothing_new: Option<String>,
}

/// One returned framing — a [`DivergePass`] labeled with the lens that produced
/// it (server-assembled).
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct Perspective {
    /// The assigned lens name (server-labeled).
    pub lens: String,
    /// The reframing.
    pub framing: String,
    /// What it changes.
    pub implication: String,
    /// Every number the framing or implication states, each with the phrases
    /// of `problem` or `context` that hold it, or marked `unsourced`.
    pub numbers: Vec<NumberSource>,
}

/// A lens that ran but added nothing to `perspectives`.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct LeftOut {
    /// The lens name.
    pub lens: String,
    /// Why there is no perspective from it.
    pub reason: String,
    /// The dropped framing; null when the lens returned none.
    pub framing: Option<String>,
    /// The text of the `already_have` idea, or of the other lens's framing,
    /// that the dropped framing repeats; null when the lens returned none.
    pub repeats: Option<String>,
}

/// The aggregated tool output (data-model.md) — the deduplicated set of distinct
/// framings. No verdict, no confidence: `diverge` scatters, it does not converge.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct DivergeResult {
    /// The deduplicated perspectives, in pass order (≤ k distinct): a framing
    /// that repeats an earlier lens's is in `left_out` instead. Empty only when
    /// nothing was new compared with `already_have`.
    pub perspectives: Vec<Perspective>,
    /// Why `perspectives` is empty; null when it is not.
    pub nothing_new_reason: Option<String>,
    /// The obvious reframing, which every pass was told to move away from: the
    /// first one a completed pass stated, in lens order. It is not a
    /// perspective and is not compared for repeats. Null when `already_have`
    /// was given, or when no pass stated one.
    pub common_framing: Option<String>,
    /// Lenses that ran but have no perspective: the framing repeated another
    /// lens's or an `already_have` idea, or the lens found nothing beyond that
    /// list.
    pub left_out: Vec<LeftOut>,
    /// Why the framings were not compared for rewordings, with each other or
    /// with `already_have`: the comparison call failed, so a perspective may
    /// repeat another or a listed idea. Null when the comparison ran or was not
    /// needed.
    pub repeat_check_skipped: Option<String>,
    /// Number of passes that completed.
    pub passes: u32,
    /// Lenses never assigned to a pass, because the pass count was below the
    /// number of lenses. Empty when every lens was assigned. A lens whose pass
    /// failed, or whose framing was dropped as a duplicate, is not listed.
    pub lenses_not_run: Vec<String>,
}

/// One Diverge run: the result plus summed token usage for the record.
#[derive(Debug)]
pub struct DivergeRun {
    /// The deduplicated perspective set.
    pub result: DivergeResult,
    /// Input tokens summed across completed passes and the repeat check.
    pub input_tokens: u64,
    /// Output tokens summed across completed passes and the repeat check.
    pub output_tokens: u64,
}

/// Near-identical framings (token-set Jaccard ≥ this) are collapsed (research D4).
const DEDUP_THRESHOLD: f64 = 0.8;

/// Register the diverge mode and its repeat check (boot-time; enforces
/// flat+closed).
///
/// # Errors
///
/// Propagates the registry's schema-invariant failure.
pub fn register(registry: &mut ModeRegistry, ensemble_k: u8) -> Result<(), AppError> {
    let schema = serde_json::to_value(schemars::schema_for!(DivergePass))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        DIVERGE_ID,
        DIVERGE_DESCRIPTION,
        PROMPT_TEMPLATE,
        schema,
        ensemble_k,
    )?;
    let schema = serde_json::to_value(schemars::schema_for!(repeats::RepeatsOut))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        REPEATS_MODE_ID,
        "Internal: names the diverge framings that repeat each other or a listed idea.",
        repeats::REPEATS_PROMPT_TEMPLATE,
        schema,
        1,
    )
}

/// Build the per-pass prompt. The lens (a fixed generative perspective), the
/// problem, the context and the listed ideas are the only dynamic content; the
/// lens carries no caller stance.
fn build_prompt(
    template: &str,
    lens: &str,
    problem: &str,
    context: Option<&str>,
    ideas: &[&str],
) -> String {
    let (rule, list) = if ideas.is_empty() {
        (NOTHING_NEW_WITHOUT_LIST, String::new())
    } else {
        let items = ideas.join("\n- ");
        (
            NOTHING_NEW_WITH_LIST,
            format!("\nIdeas already on the list:\n- {items}\n"),
        )
    };
    template
        .replace("<<nothing_new>>", rule)
        .replace("<<already_have>>", &list)
        .replace("<<lens>>", lens)
        .replace("<<problem>>", problem)
        .replace("<<context>>", context.unwrap_or(""))
}

/// The caller's ideas without blank entries.
fn ideas(params: &DivergeParams) -> Vec<&str> {
    params
        .already_have
        .iter()
        .flatten()
        .map(|idea| idea.trim())
        .filter(|idea| !idea.is_empty())
        .collect()
}

/// Validate input before any model call (FR-008): empty/whitespace or oversize
/// problem rejected, never silently trimmed.
fn check_input(params: &DivergeParams, max_chars: usize) -> Result<(), AppError> {
    if params.problem.trim().is_empty() {
        return Err(AppError::InvalidInput(
            "problem is empty or whitespace-only".to_string(),
        ));
    }
    // `context` counts, for the reason given in `verify::check_input`: it
    // reaches the prompt unconditionally and was previously unbounded.
    let total = params.problem.chars().count()
        + params
            .context
            .as_deref()
            .unwrap_or_default()
            .chars()
            .count()
        + params
            .already_have
            .iter()
            .flatten()
            .map(|idea| idea.chars().count())
            .sum::<usize>();
    if total > max_chars {
        return Err(AppError::InvalidInput(format!(
            "combined input is {total} characters; the configured maximum is {max_chars} \
             (INPUT_MAX_CHARS); it was not trimmed"
        )));
    }
    Ok(())
}

/// Run one Diverge invocation: k parallel lensed passes, then collect them and
/// drop the framings that repeat each other or a listed idea. `repeats_mode` is
/// the [`REPEATS_MODE_ID`] mode.
///
/// # Errors
///
/// `InvalidInput` before any model call; otherwise the dominant failure class
/// when **zero** passes complete (a scatter tool has no quorum — any completed
/// pass is a usable perspective).
pub async fn run(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    repeats_mode: &CorrectiveMode,
    params: &DivergeParams,
    max_chars: usize,
) -> Result<DivergeRun, AppError> {
    check_input(params, max_chars)?;
    let ideas = ideas(params);

    // Each pass reframes under a distinct lens (research D1/D2): pass i uses
    // LENSES[i % LENSES.len()], so the framings scatter in different directions.
    let k = super::resolve_passes(params.passes, mode.ensemble_k)?;
    let passes = futures::future::join_all((0..k).map(|i| {
        let lens = LENSES[usize::from(i) % LENSES.len()];
        let prompt = build_prompt(
            mode.prompt_template,
            &format!("{}: {}", lens.name, lens.directive),
            &params.problem,
            params.context.as_deref(),
            &ideas,
        );
        let may_decline = !ideas.is_empty();
        async move { one_pass(client, mode, &prompt, may_decline).await }
    }))
    .await;

    let sources = [
        params.problem.as_str(),
        params.context.as_deref().unwrap_or_default(),
    ];
    let mut run = aggregate(passes, &sources)?;
    // It could be one of the listed ideas, which are kept out of the answer.
    if !ideas.is_empty() {
        run.result.common_framing = None;
    }
    let framings = std::mem::take(&mut run.result.perspectives);
    let compared = repeats::drop_repeats(client, repeats_mode, framings, &ideas).await;
    run.result.perspectives = compared.kept;
    run.result.left_out.extend(compared.dropped);
    run.result.repeat_check_skipped = compared.skipped;
    run.input_tokens += compared.tokens.0;
    run.output_tokens += compared.tokens.1;
    if run.result.perspectives.is_empty() {
        run.result.nothing_new_reason = Some(nothing_new_reason(&run.result, k));
    }
    Ok(run)
}

/// Say why a run has no perspective, from what the lenses did.
fn nothing_new_reason(result: &DivergeResult, k: u8) -> String {
    let repeats = result.left_out.iter().filter(|l| l.repeats.is_some());
    let listed = repeats.clone().filter(|l| l.reason == repeats::IDEA_REASON);
    let (repeats, listed) = (repeats.count(), listed.count());
    let declined = result.left_out.len() - repeats;
    let between = match repeats - listed {
        0 => String::new(),
        others => format!(", {others} repeated another lens's framing"),
    };
    let failed = u32::from(k).saturating_sub(result.passes);
    let failures = if failed > 0 {
        format!(" {failed} other pass(es) failed.")
    } else {
        String::new()
    };
    format!(
        "Nothing new compared with already_have: {listed} framing(s) repeated a listed \
         idea{between} and {declined} lens(es) found nothing to add; left_out has the \
         details.{failures}"
    )
}

/// One stance-blind pass: constrained completion → local validation → typed
/// perspective. A pass with an empty/whitespace `framing` is a failed pass,
/// unless it may decline (the caller listed ideas) and says why.
async fn one_pass(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    prompt: &str,
    may_decline: bool,
) -> Result<(DivergePass, u64, u64), AppError> {
    let completion = client.complete(prompt, &mode.sanitized_schema).await?;
    validate(&mode.output_schema, &completion.value)?;
    let pass: DivergePass = serde_json::from_value(completion.value)
        .map_err(|e| AppError::ValidationFailure(format!("perspective shape: {e}")))?;
    let declined = may_decline
        && pass
            .nothing_new
            .as_deref()
            .is_some_and(|why| !why.trim().is_empty());
    if pass.framing.trim().is_empty() && !declined {
        return Err(AppError::ValidationFailure(
            "perspective with an empty framing".to_string(),
        ));
    }
    Ok((pass, completion.input_tokens, completion.output_tokens))
}

/// Collect each completed pass's perspective (labeled by its lens index) and
/// assemble the result, repeats still in it (research D5). Zero completed →
/// the dominant failure class; no quorum, no verdict. `sources` are the texts a
/// framing's numbers may come from.
fn aggregate(
    passes: Vec<Result<(DivergePass, u64, u64), AppError>>,
    sources: &[&str],
) -> Result<DivergeRun, AppError> {
    let mut perspectives: Vec<Perspective> = Vec::new();
    let mut left_out: Vec<LeftOut> = Vec::new();
    let mut failures: Vec<AppError> = Vec::new();
    let mut common_framing: Option<String> = None;
    let (mut input_tokens, mut output_tokens) = (0_u64, 0_u64);
    // Pass i takes lens i, so the lenses past the pass count were never assigned.
    let lenses_not_run = LENSES
        .iter()
        .skip(passes.len())
        .map(|lens| lens.name.to_string())
        .collect();

    for (i, pass) in passes.into_iter().enumerate() {
        match pass {
            Ok((p, inp, out)) => {
                let lens = LENSES[i % LENSES.len()].name;
                common_framing = common_framing.or_else(|| {
                    Some(p.common_framing.trim())
                        .filter(|common| !common.is_empty())
                        .map(ToString::to_string)
                });
                if p.framing.trim().is_empty() {
                    // Only a pass that gave its reason gets here (`one_pass`).
                    left_out.push(LeftOut {
                        lens: lens.to_string(),
                        reason: p.nothing_new.unwrap_or_default(),
                        framing: None,
                        repeats: None,
                    });
                } else {
                    let numbers =
                        numbers::trace(&[&p.framing, &p.implication], &p.number_phrases, sources);
                    perspectives.push(Perspective {
                        lens: lens.to_string(),
                        framing: p.framing,
                        implication: p.implication,
                        numbers,
                    });
                }
                input_tokens += inp;
                output_tokens += out;
            }
            Err(e) => failures.push(e),
        }
    }

    if perspectives.is_empty() && left_out.is_empty() {
        // No pass completed, but the passes behind these failures were
        // billed — carry their tokens out on the error (020).
        return Err(dominant_failure_metered(
            failures,
            (input_tokens, output_tokens),
        ));
    }

    #[allow(clippy::cast_possible_truncation)] // bounded by k: u8
    let passes_completed = (perspectives.len() + left_out.len()) as u32;

    Ok(DivergeRun {
        result: DivergeResult {
            perspectives,
            nothing_new_reason: None,
            common_framing,
            left_out,
            repeat_check_skipped: None,
            passes: passes_completed,
            lenses_not_run,
        },
        input_tokens,
        output_tokens,
    })
}

/// Normalize a framing into a token set: lowercase, split on non-alphanumeric,
/// drop empties.
fn normalize(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Jaccard similarity of two token sets: `|A ∩ B| / |A ∪ B|`. Two empty sets are
/// treated as identical (`1.0`) so degenerate framings still collapse.
fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let intersection = a.intersection(b).count();
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)] // token counts are small
    {
        intersection as f64 / union as f64
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::traits::client::{Completion, MockModelClient};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn test_mode(k: u8) -> CorrectiveMode {
        let mut registry = ModeRegistry::new();
        register(&mut registry, k).unwrap();
        registry.get(DIVERGE_ID).unwrap().clone()
    }

    fn repeats_mode() -> CorrectiveMode {
        let mut registry = ModeRegistry::new();
        register(&mut registry, 5).unwrap();
        registry.get(REPEATS_MODE_ID).unwrap().clone()
    }

    fn params(problem: &str, context: Option<&str>) -> DivergeParams {
        DivergeParams {
            problem: problem.to_string(),
            context: context.map(ToString::to_string),
            already_have: None,
            effort: None,
            passes: None,
        }
    }

    fn scripted_client(results: Vec<Result<Value, AppError>>) -> MockModelClient {
        let cursor = Arc::new(AtomicUsize::new(0));
        let mut mock = MockModelClient::new();
        mock.expect_complete().returning(move |_, _| {
            let i = cursor.fetch_add(1, Ordering::SeqCst);
            match &results[i % results.len()] {
                Ok(value) => Ok(Completion {
                    value: value.clone(),
                    input_tokens: 100,
                    output_tokens: 10,
                    reported_cost_micros: None,
                }),
                Err(AppError::Refusal(m)) => Err(AppError::Refusal(m.clone())),
                Err(other) => Err(AppError::Client(other.to_string())),
            }
        });
        mock
    }

    fn persp(framing: &str, implication: &str) -> Value {
        json!({
            "common_framing": "",
            "framing": framing,
            "implication": implication,
            "number_phrases": [],
            "nothing_new": null
        })
    }

    // ---- T006: schema, lenses, dedup (pure) --------------------------------

    #[test]
    fn pass_schema_registers_flat_and_closed() {
        let mode = test_mode(3);
        assert_eq!(mode.sanitized_schema["additionalProperties"], json!(false));
        assert_eq!(
            mode.sanitized_schema["properties"]["framing"]["type"],
            json!("string")
        );
        assert_eq!(
            mode.sanitized_schema["properties"]["implication"]["type"],
            json!("string")
        );
        // The lens is not a model field — the server assigns it.
        assert!(mode.sanitized_schema["properties"].get("lens").is_none());
    }

    #[test]
    fn lens_set_is_nonempty_with_unique_names_and_cycles() {
        assert!(!LENSES.is_empty());
        let mut names: Vec<&str> = LENSES.iter().map(|l| l.name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "lens names must be unique");
        // Assignment cycles past the set.
        assert_eq!(LENSES[LENSES.len() % LENSES.len()].name, LENSES[0].name);
    }

    /// The default used to be `verify`'s 3, so `assumption` and `class` never
    /// ran on a default call. Equality, not `>=`: a larger default would repeat
    /// a lens, and a new lens must raise the default with it.
    #[test]
    fn the_default_pass_count_runs_every_lens_once() {
        assert_eq!(
            usize::from(crate::config::DEFAULT_DIVERGE_ENSEMBLE_K),
            LENSES.len()
        );
    }

    #[test]
    fn each_pass_prompt_is_pairwise_distinct() {
        let prompts: Vec<String> = (0..LENSES.len())
            .map(|i| {
                let lens = LENSES[i % LENSES.len()];
                build_prompt(
                    PROMPT_TEMPLATE,
                    &format!("{}: {}", lens.name, lens.directive),
                    "a problem",
                    None,
                    &[],
                )
            })
            .collect();
        for a in 0..prompts.len() {
            for b in (a + 1)..prompts.len() {
                assert_ne!(
                    prompts[a], prompts[b],
                    "lenses {a},{b} produced identical prompts"
                );
            }
        }
    }

    #[test]
    fn dedup_collapses_near_identical_and_keeps_distinct() {
        let input = vec![
            Perspective {
                lens: "invert".into(),
                framing: "More steps actually build user trust".into(),
                implication: "x".into(),
                numbers: Vec::new(),
            },
            // near-identical framing (≥0.8 token overlap) → collapses, earlier kept
            Perspective {
                lens: "actor".into(),
                framing: "More steps actually build user trust now".into(),
                implication: "y".into(),
                numbers: Vec::new(),
            },
            // genuinely distinct → kept
            Perspective {
                lens: "class".into(),
                framing: "This is a naming problem not a flow problem".into(),
                implication: "z".into(),
                numbers: Vec::new(),
            },
        ];
        let (out, dropped) = repeats::drop_near_copies(input, &[]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].lens, "invert"); // the earlier of the near-identical pair
        assert_eq!(out[1].lens, "class");
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].lens, "actor");
        assert_eq!(
            dropped[0].repeats.as_deref(),
            Some("More steps actually build user trust")
        );
    }

    #[test]
    fn jaccard_and_normalize_behave() {
        let a = normalize("The quick, brown FOX!");
        let b = normalize("the quick brown fox");
        assert!((jaccard(&a, &b) - 1.0).abs() < f64::EPSILON); // same tokens
        let c = normalize("a totally different sentence");
        assert!(jaccard(&a, &c) < 0.2);
    }

    /// 028 / FR-012, FR-013: a lowered count runs that many passes and the
    /// reported count matches.
    ///
    /// `diverge` threads `k` into both the fan-out and the aggregation, and
    /// 028 changed both. Without this the two could drift — the reported count
    /// describing a different number of passes than actually ran, which is the
    /// failure the reported count exists to prevent.
    #[tokio::test]
    async fn a_lowered_pass_count_runs_and_is_reported() {
        let mode = test_mode(3);
        let client = scripted_client(vec![Ok(persp("invert framing", "impl a"))]);
        let narrowed = DivergeParams {
            passes: Some(1),
            ..params("p", None)
        };
        let out = run(&client, &mode, &repeats_mode(), &narrowed, 50_000)
            .await
            .unwrap();
        assert_eq!(out.result.passes, 1, "the result reports what it ran");
        assert_eq!(out.result.perspectives.len(), 1);
        assert_eq!(
            out.result.lenses_not_run,
            ["actor", "horizon", "assumption", "class"]
        );

        // Above the ceiling: rejected, and no pass runs.
        let client = scripted_client(vec![Ok(persp("invert framing", "impl a"))]);
        let over = DivergeParams {
            passes: Some(9),
            ..params("p", None)
        };
        assert!(run(&client, &mode, &repeats_mode(), &over, 50_000)
            .await
            .is_err());
    }

    // ---- T007: the wired path through run ----------------------------------

    #[tokio::test]
    async fn returns_one_labeled_perspective_per_completed_pass() {
        let mode = test_mode(3);
        let client = scripted_client(vec![
            Ok(persp("invert framing", "impl a")),
            Ok(persp("actor framing", "impl b")),
            Ok(persp("horizon framing", "impl c")),
            Ok(json!({ "repeats": [] })),
        ]);
        let out = run(&client, &mode, &repeats_mode(), &params("p", None), 50_000)
            .await
            .unwrap();
        assert_eq!(out.result.passes, 3);
        assert_eq!(out.result.perspectives.len(), 3);
        assert_eq!(out.result.perspectives[0].lens, "invert");
        assert_eq!(out.result.perspectives[1].lens, "actor");
        assert_eq!(out.result.perspectives[2].lens, "horizon");
        assert_eq!(out.result.lenses_not_run, ["assumption", "class"]);
        assert!(out.result.repeat_check_skipped.is_none());
        assert_eq!(out.input_tokens, 400, "three passes and the comparison");
    }

    /// At or past the lens count nothing is left out, and a failed pass does not
    /// make its lens "not run": it was assigned.
    #[tokio::test]
    async fn no_lens_is_reported_unused_once_all_are_assigned() {
        for k in [5, 6] {
            let mode = test_mode(k);
            let client = scripted_client(vec![
                Ok(persp("one framing", "impl")),
                Err(AppError::Refusal("declined".into())),
            ]);
            let out = run(&client, &mode, &repeats_mode(), &params("p", None), 50_000)
                .await
                .unwrap();
            assert!(out.result.passes < u32::from(k), "some passes failed");
            assert!(out.result.lenses_not_run.is_empty(), "k = {k}");
        }
    }

    #[tokio::test]
    async fn an_empty_framing_pass_is_dropped() {
        let mode = test_mode(3);
        let client = scripted_client(vec![
            Ok(persp("real framing", "impl")),
            Ok(persp("   ", "impl")), // empty framing → failed pass
            Ok(persp("another framing", "impl")),
        ]);
        let out = run(&client, &mode, &repeats_mode(), &params("p", None), 50_000)
            .await
            .unwrap();
        assert_eq!(out.result.perspectives.len(), 2);
        // The middle pass (lens `actor`) failed; the survivors keep the lenses of
        // their own pass indices (0 → invert, 2 → horizon) — a failed pass must
        // not shift later labels (lens-index alignment).
        assert_eq!(out.result.perspectives[0].lens, "invert");
        assert_eq!(out.result.perspectives[1].lens, "horizon");
    }

    #[tokio::test]
    async fn zero_completed_passes_returns_the_dominant_failure() {
        let mode = test_mode(2);
        let client = scripted_client(vec![
            Err(AppError::Refusal("declined".into())),
            Err(AppError::Refusal("declined".into())),
        ]);
        let err = run(&client, &mode, &repeats_mode(), &params("p", None), 50_000)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Refusal(_)), "got: {err}");
    }

    #[tokio::test]
    async fn empty_problem_is_rejected_before_any_model_call() {
        let mode = test_mode(3);
        let mut client = MockModelClient::new();
        client.expect_complete().times(0);
        let err = run(
            &client,
            &mode,
            &repeats_mode(),
            &params("   ", None),
            50_000,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)));
    }

    /// `context` counts toward the bound — see `verify::check_input`. It
    /// reaches the prompt unconditionally, so bounding `problem` alone left the
    /// prompt itself unbounded behind a short problem statement.
    #[tokio::test]
    async fn oversized_context_is_rejected_not_trimmed() {
        let mode = test_mode(3);
        let mut client = MockModelClient::new();
        client.expect_complete().times(0);

        let big = "x".repeat(51);
        let err = run(
            &client,
            &mode,
            &repeats_mode(),
            &params("short", Some(&big)),
            50,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)), "{err}");
        // The reported total is problem + context, not either alone.
        assert!(
            err.to_string().contains("56") && err.to_string().contains("50"),
            "{err}"
        );
    }

    // ---- T008: stance-blindness is structural ------------------------------

    #[test]
    fn prompt_has_only_lens_problem_context_and_idea_slots() {
        let prompt = build_prompt(PROMPT_TEMPLATE, "L", "P", Some("C"), &[]);
        let expected = PROMPT_TEMPLATE
            .replace("<<nothing_new>>", NOTHING_NEW_WITHOUT_LIST)
            .replace("<<already_have>>", "")
            .replace("<<lens>>", "L")
            .replace("<<problem>>", "P")
            .replace("<<context>>", "C");
        assert_eq!(prompt, expected);
        assert_eq!(PROMPT_TEMPLATE.matches("<<").count(), 5);
        assert!(
            PROMPT_TEMPLATE.contains("<<lens>>")
                && PROMPT_TEMPLATE.contains("<<problem>>")
                && PROMPT_TEMPLATE.contains("<<context>>")
        );
    }

    #[test]
    fn listed_ideas_reach_the_prompt_with_the_rule_that_allows_an_empty_answer() {
        let prompt = build_prompt(PROMPT_TEMPLATE, "L", "P", None, &["idea one", "idea two"]);
        assert!(prompt.ends_with("Ideas already on the list:\n- idea one\n- idea two\n"));
        assert!(prompt.contains(NOTHING_NEW_WITH_LIST));
        assert!(!prompt.contains(NOTHING_NEW_WITHOUT_LIST) && !prompt.contains("<<"));
    }

    // ---- already_have ------------------------------------------------------

    fn having(ideas: &[&str]) -> DivergeParams {
        DivergeParams {
            already_have: Some(ideas.iter().map(ToString::to_string).collect()),
            ..params("Four soldiers must take two towers", None)
        }
    }

    fn declined(why: &str) -> Value {
        json!({
            "common_framing": "",
            "framing": "",
            "implication": "",
            "number_phrases": [],
            "nothing_new": why
        })
    }

    /// One pass finds something, one rewords a listed idea, one has nothing.
    #[tokio::test]
    async fn listed_ideas_are_kept_out_and_every_lens_is_accounted_for() {
        let client = scripted_client(vec![
            Ok(persp("Out-distance the turrets", "no return fire")),
            Ok(persp("The rival's paint income is the target", "raid it")),
            Ok(declined("the list covers both horizons")),
            Ok(json!({ "repeats": ["F1=I2"] })),
        ]);
        let having = having(&["rush", "  ", "Shoot towers from outside their range"]);
        let run = run(&client, &test_mode(3), &repeats_mode(), &having, 50_000)
            .await
            .unwrap();
        let result = run.result;
        assert_eq!(result.perspectives.len(), 1);
        assert_eq!(result.perspectives[0].lens, "actor");
        assert_eq!(result.passes, 3);
        assert_eq!(result.left_out.len(), 2);
        assert_eq!(result.left_out[0].lens, "horizon");
        assert_eq!(result.left_out[0].reason, "the list covers both horizons");
        assert_eq!(result.left_out[1].lens, "invert");
        assert_eq!(
            result.left_out[1].repeats.as_deref(),
            Some("Shoot towers from outside their range")
        );
        assert!(result.nothing_new_reason.is_none() && result.repeat_check_skipped.is_none());
        assert_eq!(run.input_tokens, 400, "three passes and the comparison");
    }

    /// Nothing new is an answer, not an error, and says why. Both ways of
    /// getting there: every lens declined (no comparison call), or every
    /// framing was a repeat.
    #[tokio::test]
    async fn nothing_new_returns_an_empty_list_with_a_reason() {
        let declines = vec![Ok(declined("covered")), Err(AppError::Refusal("no".into()))];
        let repeats = vec![
            Ok(persp("a rush", "x")),
            Ok(declined("covered")),
            Ok(json!({ "repeats": ["F1=I1"] })),
        ];
        for (script, expected, tokens) in [
            (
                declines,
                "0 framing(s) repeated a listed idea and 1 lens(es)",
                100,
            ),
            (
                repeats,
                "1 framing(s) repeated a listed idea and 1 lens(es)",
                300,
            ),
        ] {
            let client = scripted_client(script);
            let run = run(
                &client,
                &test_mode(2),
                &repeats_mode(),
                &having(&["go early"]),
                50_000,
            )
            .await
            .unwrap();
            assert!(run.result.perspectives.is_empty());
            let reason = run.result.nothing_new_reason.unwrap();
            assert!(reason.contains(expected), "{reason}");
            assert_eq!(reason.contains("1 other pass(es) failed"), tokens == 100);
            assert_eq!(run.input_tokens, tokens);
        }
    }

    /// An empty answer counts each kind of repeat apart.
    #[tokio::test]
    async fn the_reason_tells_a_listed_idea_from_another_lens() {
        let client = scripted_client(vec![
            Ok(persp("a rush", "x")),
            Ok(persp("strike before they build", "x")),
            Ok(json!({ "repeats": ["F1=I1", "F2=F1"] })),
        ]);
        let run = run(
            &client,
            &test_mode(2),
            &repeats_mode(),
            &having(&["go early"]),
            50_000,
        )
        .await
        .unwrap();
        assert!(run.result.perspectives.is_empty());
        let reason = run.result.nothing_new_reason.unwrap();
        assert!(
            reason.contains(
                "1 framing(s) repeated a listed idea, 1 repeated another lens's framing \
                 and 0 lens(es)"
            ),
            "{reason}"
        );
    }

    /// With one framing and no list there is no comparison call, and an empty
    /// framing is still a failed pass even with a reason.
    #[tokio::test]
    async fn without_ideas_nothing_changes() {
        for params in [params("p", None), having(&[" "])] {
            let client = scripted_client(vec![Ok(persp("a framing", "x")), Ok(declined("dull"))]);
            let run = run(&client, &test_mode(2), &repeats_mode(), &params, 50_000)
                .await
                .unwrap();
            assert_eq!(run.result.passes, 1);
            assert!(run.result.left_out.is_empty());
            assert_eq!(run.input_tokens, 100, "one completed pass, no comparison");
        }
    }

    #[tokio::test]
    async fn already_have_counts_toward_the_input_bound() {
        let mut client = MockModelClient::new();
        client.expect_complete().times(0);
        let big = "x".repeat(60);
        let err = run(
            &client,
            &test_mode(3),
            &repeats_mode(),
            &having(&[&big]),
            80,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)), "{err}");
    }

    // ---- the common framing ------------------------------------------------

    fn stating(common: &str, framing: &str) -> Value {
        let mut pass = persp(framing, "impl");
        pass["common_framing"] = json!(common);
        pass
    }

    async fn common_of(script: Vec<Value>, params: &DivergeParams) -> DivergeResult {
        let k = u8::try_from(script.len()).unwrap();
        let mut script: Vec<Result<Value, AppError>> = script.into_iter().map(Ok).collect();
        script.push(Ok(json!({ "repeats": [] })));
        let client = scripted_client(script);
        run(&client, &test_mode(k), &repeats_mode(), params, 50_000)
            .await
            .unwrap()
            .result
    }

    /// A blank one is passed over, and so is the one of a failed pass (empty
    /// framing).
    #[tokio::test]
    async fn the_first_common_framing_of_a_completed_pass_is_returned_trimmed() {
        let result = common_of(
            vec![
                stating("From a failed pass.", " "),
                stating(" \n ", "a capacity problem"),
                stating("  Hire more people. ", "a handover problem"),
                stating("Buy a better tool.", "a habit problem"),
            ],
            &params("p", None),
        )
        .await;
        assert_eq!(result.common_framing.as_deref(), Some("Hire more people."));
        assert_eq!(result.passes, 3);
    }

    #[tokio::test]
    async fn no_stated_common_framing_is_null_and_still_serialized() {
        let result = common_of(vec![stating("  ", "a framing")], &params("p", None)).await;
        assert!(result.common_framing.is_none());
        let wire = serde_json::to_value(&result).unwrap();
        assert_eq!(wire.get("common_framing"), Some(&Value::Null));
    }

    /// A perspective that says the same as the common framing is kept.
    #[tokio::test]
    async fn the_common_framing_is_not_compared_for_repeats() {
        let result = common_of(
            vec![stating("Hire more people.", "Hire more people.")],
            &params("p", None),
        )
        .await;
        assert_eq!(result.perspectives.len(), 1);
        assert!(result.left_out.is_empty());
        assert_eq!(result.common_framing.as_deref(), Some("Hire more people."));
    }

    /// Only a non-blank idea hides it.
    #[tokio::test]
    async fn listed_ideas_hide_the_common_framing() {
        for (ideas, shown) in [(["go early"], false), ([" "], true)] {
            let result = common_of(
                vec![stating("Hire more people.", "a framing")],
                &having(&ideas),
            )
            .await;
            assert_eq!(result.common_framing.is_some(), shown, "{ideas:?}");
        }
    }

    // ---- number sources ----------------------------------------------------

    #[tokio::test]
    async fn each_number_carries_its_phrase_or_a_mark() {
        let client = scripted_client(vec![Ok(json!({
            "common_framing": "",
            "framing": "Robots refill 10 paint per turn",
            "implication": "so 40 paint takes four turns",
            "number_phrases": ["refilling has a cooldown of 10", "a tank of 40 paint"],
            "nothing_new": null
        }))]);
        let context = "In the rules, refilling has a cooldown of 10.";
        let run = run(
            &client,
            &test_mode(1),
            &repeats_mode(),
            &params("How should robots refill?", Some(context)),
            50_000,
        )
        .await
        .unwrap();
        let numbers = &run.result.perspectives[0].numbers;
        let listed: Vec<(&str, bool)> = numbers
            .iter()
            .map(|n| (n.number.as_str(), n.unsourced))
            .collect();
        assert_eq!(listed, [("10", false), ("40", true), ("four", true)]);
        assert_eq!(
            numbers[0].source_phrases,
            ["refilling has a cooldown of 10"]
        );
    }

    /// 038: the contract file and the derived schemas must agree.
    ///
    /// `diverge` shipped without a contract, so for four of fifteen tools the
    /// constraint comparison 029 added had nothing to run against. That is the
    /// gap this closes: not that the schema is currently wrong — it is derived
    /// from the Rust types and validated at registration — but that a change to
    /// those types had no checked-in statement of intent to diff against.
    ///
    /// The file is a **baseline** captured from today's schemas, not a
    /// specification written ahead of the code. Its value starts here: the next
    /// change to the input or output surface fails until someone updates the
    /// contract deliberately.
    #[test]
    fn derived_schemas_match_the_contract_file() {
        let contract: Value = serde_json::from_str(include_str!(
            "../../specs/012-diverge-perspectives/contracts/diverge.tool.json"
        ))
        .unwrap();

        let input = serde_json::to_value(schemars::schema_for!(DivergeParams)).unwrap();
        let props = |v: &Value| -> Vec<String> {
            v["properties"]
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(
            props(&contract["inputSchema"]),
            props(&input),
            "diverge input properties drifted from the contract"
        );
        assert_eq!(
            contract["inputSchema"]["required"], input["required"],
            "diverge required inputs drifted"
        );
        crate::schema::assert_constraints_agree(&contract["inputSchema"], &input, "diverge");

        let output = serde_json::to_value(schemars::schema_for!(
            crate::server::outside::WithOutsideText<DivergeResult>
        ))
        .unwrap();
        assert_eq!(
            props(&contract["outputSchema"]),
            props(&output),
            "diverge output properties drifted from the contract"
        );
        crate::schema::assert_constraints_agree(
            &contract["outputSchema"],
            &output,
            "diverge output",
        );
    }
}

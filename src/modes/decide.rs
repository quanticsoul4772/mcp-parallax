//! The Decide corrective (013) — methodology-driven choice.
//!
//! For indecision and gut-feel choices: given a decision and 2 to 10 options, a
//! stance-blind pass selects a decision **methodology** (weigh / causal /
//! probabilistic) and emits a numeric **score per option** (plus per-option
//! rationales and the deciding factors), one named field per option position
//! (056; parallel arrays before it, which the grammar could not keep the same
//! length). The server pairs those with the option labels, ranks by score, and
//! **deterministically**
//! assembles the recommendation: the top option, the runner-up and why it lost,
//! the surfaced methodology, the deciding factors, and a confidence derived from
//! the score *margin*. The model scores; the server ranks and reports — so
//! the choice traces to the factors, never an unexamined preference.
//!
//! Every call runs that pass twice in parallel, once with the options as listed
//! and once reversed, because a score can move with an option's place in the
//! list. An option's score is the average of the two, and the difference is
//! reported as its spread. The count is fixed at two: averaging out position
//! needs both orders, so there is no pass count for a caller to lower. The
//! spread mixes the effect of order with the ordinary difference between two
//! runs; one pair of passes cannot tell them apart.

mod facts;

use crate::error::AppError;
use crate::modes::verify::dominant_failure_metered;
use crate::modes::{same_point, CorrectiveMode, ModeRegistry};
use crate::schema::validate;
use crate::traits::client::ModelClient;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::time::Instant;

/// Tool id as exposed over MCP.
pub const DECIDE_ID: &str = "decide";

/// Fewest options decide accepts.
pub const DECIDE_OPTIONS_MIN: usize = 2;

/// Most options decide accepts (056). One output format is registered per
/// count, so the cap bounds the format at 20 per-option fields.
pub const DECIDE_OPTIONS_MAX: usize = 10;

/// The MCP tool description — the routing text (kept in sync with contracts/).
pub const DECIDE_DESCRIPTION: &str = "Choose among two to ten options under tradeoffs, with the \
    reasoning shown. Applies an explicit decision methodology (weigh named criteria, trace what \
    each option causes, or reason under uncertainty), scores every option, and returns the \
    recommended option, the runner-up and why it lost, the deciding factors, the methodology \
    used, and a confidence. You must report `caution`, when present, with the recommendation. \
    decide cannot check facts: `relies_on_asserted` and `relies_on_shown` quote the input's \
    statements the scores rest on, `slant` names wording that pushes an option, and \
    `missing_facts` what was not given. Every option is scored twice, once with the options as listed and once \
    reversed; its score is the average, and its spread is the difference in points. \
    `order_changed_winner` is true when the recommended option was not on top in both orders. \
    Confidence restates the top-two gap between the averages (0.5 + gap / 200) and does not \
    include the spread. A small spread is not proof: an identical call can still give different \
    scores and a different winner (seen between single passes on one input, with leads of 38 \
    points one way and 33 the other), and the winner has changed when one sentence of context was \
    removed. Report the lead and the spread in points alongside the recommendation, and say when \
    the lead is small or the order changed the winner. `missing_options` names unlisted options \
    that might beat every listed one; report it with the recommendation and, if one matters, call \
    again with it listed. deciding_factors that make one point in other words are listed once; \
    repeats_left_out holds the dropped ones, and repeats_skipped says why they were not \
    compared. The choice is \
    computed from the scores, not asserted - never a menu handed back, never a hidden gut pick. \
    To judge whether a claim is true use verify; for one next step when you are looping use \
    unstick; for a computable comparison use check.";

/// The decision prompt. Placeholders exist for the decision, the options, and the
/// context ONLY — no slot for the caller's preferred option or stance (blindness
/// is structural). The model scores option *i* in the order the prompt lists
/// them, which is reversed on one of the two passes; option numbers therefore
/// mean nothing to the caller, and rule 4 keeps them out of the answer.
const PROMPT_TEMPLATE: &str = "You are an external decision aid. Someone must choose among the \
    options below and is either stalling or about to pick on a gut feel. Assess the options \
    explicitly and score them; you do not pick the winner — the server does, from your scores.\n\
    \n\
    Rules:\n\
    1. Choose the decision methodology that fits this decision's shape and report it in \
    `methodology`: \"weigh\" (the decision turns on several named criteria), \"causal\" (it turns \
    on what each option causes or prevents downstream), or \"probabilistic\" (it turns on \
    uncertainty about which outcome obtains).\n\
    2. In `deciding_factors`, name the factors/criteria/effects/likelihoods your methodology uses \
    — the terms the decision actually turns on. Non-empty.\n\
    3. Score every option from 0 to 100 on its overall standing under your methodology: \
    `option_01_score` and `option_01_rationale` are for option 1 as listed, `option_02_score` \
    and `option_02_rationale` for option 2, and so on for every option. A score is an integer \
    in 0–100.\n\
    4. Each `option_<NN>_rationale` is one self-contained sentence on why that option scored as \
    it did, in the methodology's terms; NN is the option's number as two digits. In rationales and factors, refer to an option by \
    its text, never by its number.\n\
    5. Do not state a verdict, and do not name a single winner — only assess and score. The \
    higher score is the better option.\n\
    6. In `missing_options`, name at most three options that are not listed and that you believe \
    could plausibly score higher than every listed option. Each is one self-contained sentence: \
    the option, then why. Leave it empty when the listed options cover the sensible choices. It \
    changes no score.\n\
    7. In `relies_on_asserted` and `relies_on_shown`, copy word for word the statements in the \
    decision, options or context that your scores depend on: a statement that, if wrong or left \
    out, could put a different option on top. Put it in `relies_on_shown` only when the input \
    itself gives a source, a number with where it came from, or an observation for it; otherwise \
    put it in `relies_on_asserted`. At most three in each.\n\
    8. In `slant`, name at most three ways the input pushes toward or against an option without \
    showing why, such as an opinion stated as fact, a sweeping \"cannot\" or \"never\", reasons \
    given for one option only, or loaded words. One sentence each, quoting the words.\n\
    9. In `missing_facts`, name at most three facts the input does not give that could put a \
    different option on top. One sentence each.\n\
    Rules 7 to 9 change no score. Leave a list empty when there is nothing to name; do not fill \
    it for the sake of it.\n\
    \n\
    Decision:\n<<decision>>\n\
    \n\
    Options (score in this order):\n<<options>>\n\
    \n\
    Context provided with the decision (may be empty):\n<<context>>\n<<violation_clause>>";

/// The decision methodology applied — a scalar enum (flat-legal, grammar-enforced;
/// the 011 H1 caveat is only about `Option<enum>`, not this required field).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub enum Methodology {
    /// The decision turns on several named criteria.
    Weigh,
    /// The decision turns on what each option causes or prevents.
    Causal,
    /// The decision turns on uncertainty about which outcome obtains.
    Probabilistic,
}

/// Tool input: the decision, the candidate options (≥2), and optional context.
#[derive(Debug, Clone, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct DecideParams {
    /// The question to settle, stated neutrally.
    // Also read under the name `question`, which callers guess when the
    // schema is not in front of them. Deliberately not in the description:
    // the published schema requires `decision`, and advertising a second
    // name there would contradict it.
    #[serde(alias = "question")]
    pub decision: String,
    /// The candidate options — two to ten. Order is the index basis for the
    /// per-option fields (`option_01_score` is for the first). May be omitted when
    /// `options_text` is supplied.
    #[serde(default)]
    #[schemars(length(max = 10))]
    pub options: Vec<String>,
    /// Options as a single newline-delimited string (one per line) — an alternative to the `options`
    /// array for clients that cannot reliably serialize a multi-element array argument. Used when
    /// `options` is empty.
    #[serde(default)]
    pub options_text: Option<String>,
    /// Optional neutral context/criteria — the only extra subject input.
    pub context: Option<String>,
    /// Reasoning effort for this call alone. Omit to use the deployment's
    /// configured level. Not every model family accepts this; when one rejects
    /// it the error names the model, the level, and the remedies.
    ///
    /// Typed rather than a free string so the accepted levels appear in the
    /// published schema — the consumer of this server is a model reading that
    /// schema, and a prose-only list is not something it can be constrained by.
    #[serde(default)]
    pub effort: Option<crate::routing::Effort>,
}

impl DecideParams {
    /// Populate `options` from `options_text` (split on newlines, trimmed, blanks dropped) when `options`
    /// is empty. A no-op when `options` is already supplied.
    fn normalize(&mut self) {
        if self.options.is_empty() {
            if let Some(text) = self.options_text.take() {
                self.options = text
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
        }
    }
}

/// One pass's assessment, in the caller's option order whichever order the
/// pass listed the options in.
///
/// The model-facing format (`pass_schema`) names one score and one rationale
/// field per option, so these vectors always have one entry per option: the
/// format, not a later check, guarantees the length (056).
#[derive(Debug, Clone)]
pub struct DecidePass {
    /// The methodology the model applied.
    pub methodology: Methodology,
    /// Score per option (0–100), in the caller's order.
    pub option_scores: Vec<i64>,
    /// Rationale per option, in the caller's order.
    pub option_rationales: Vec<String>,
    /// The factors/criteria/effects/likelihoods the methodology used.
    pub deciding_factors: Vec<String>,
    /// Unlisted options the pass thinks could beat every listed one.
    pub missing_options: Vec<String>,
    /// Statements the scores depend on that the input does not show.
    pub relies_on_asserted: Vec<String>,
    /// Statements the scores depend on that the input does show.
    pub relies_on_shown: Vec<String>,
    /// Ways the input pushes toward or against an option without showing why.
    pub slant: Vec<String>,
    /// Facts not given that could put a different option on top.
    pub missing_facts: Vec<String>,
}

/// The model-facing format for `n` options: methodology, deciding factors,
/// missing options, the four fact lists, and one required `option_<NN>_score`
/// (integer) and `option_<NN>_rationale` (string) per position. Flat + closed; registered for every accepted count.
fn pass_schema(n: usize) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = vec![
        json!("methodology"),
        json!("deciding_factors"),
        json!("missing_options"),
    ];
    properties.insert(
        "methodology".into(),
        json!({
            "description": "The methodology the model applied.",
            "type": "string",
            "enum": ["weigh", "causal", "probabilistic"]
        }),
    );
    properties.insert(
        "deciding_factors".into(),
        json!({
            "description": "The factors/criteria/effects/likelihoods the methodology used.",
            "type": "array",
            "items": { "type": "string" }
        }),
    );
    properties.insert(
        "missing_options".into(),
        json!({
            "description": "Unlisted options that could score higher than every listed one.",
            "type": "array",
            "items": { "type": "string" }
        }),
    );
    for (name, description) in facts::FACT_LISTS {
        properties.insert(
            name.into(),
            json!({
                "description": description,
                "type": "array",
                "items": { "type": "string" }
            }),
        );
        required.push(json!(name));
    }
    for i in 1..=n {
        let score = format!("option_{i:02}_score");
        let rationale = format!("option_{i:02}_rationale");
        properties.insert(
            score.clone(),
            json!({ "description": format!("Score for option {i} (0–100)."), "type": "integer" }),
        );
        properties.insert(
            rationale.clone(),
            json!({
                "description": format!("One sentence on why option {i} scored as it did."),
                "type": "string"
            }),
        );
        required.push(json!(score));
        required.push(json!(rationale));
    }
    json!({
        "description": "What the single pass is grammar-constrained to produce: one named score and rationale field per option (056).",
        "type": "object",
        "properties": properties,
        "required": required
    })
}

/// Read the per-option fields of an answer for `n` options, in option order.
///
/// A missing or wrong-type field is returned as a violation message, not an
/// error, so it can feed the single retry: on backends that do not enforce the
/// format (the OpenAI-compatible JSON-object and prompt-only modes) the model
/// can still leave one out (review finding 2).
fn read_option_fields(value: &Value, n: usize) -> Result<(Vec<i64>, Vec<String>), String> {
    let mut option_scores = Vec::with_capacity(n);
    let mut option_rationales = Vec::with_capacity(n);
    for i in 1..=n {
        let score = value[format!("option_{i:02}_score")]
            .as_i64()
            .ok_or_else(|| format!("option_{i:02}_score is missing or not an integer"))?;
        let rationale = value[format!("option_{i:02}_rationale")]
            .as_str()
            .ok_or_else(|| format!("option_{i:02}_rationale is missing or not a string"))?;
        option_scores.push(score);
        option_rationales.push(rationale.to_string());
    }
    Ok((option_scores, option_rationales))
}

/// Combine a validated answer's methodology, factors, missing options and fact
/// lists with its per-option fields into a [`DecidePass`].
fn parse_pass(
    value: &Value,
    (option_scores, option_rationales): (Vec<i64>, Vec<String>),
) -> Result<DecidePass, AppError> {
    let shape =
        |what: String| AppError::ValidationFailure(format!("decide assessment shape: {what}"));
    let methodology: Methodology = serde_json::from_value(value["methodology"].clone())
        .map_err(|e| shape(format!("methodology: {e}")))?;
    let deciding_factors: Vec<String> = serde_json::from_value(value["deciding_factors"].clone())
        .map_err(|e| shape(format!("deciding_factors: {e}")))?;
    let missing_options: Vec<String> = serde_json::from_value(value["missing_options"].clone())
        .map_err(|e| shape(format!("missing_options: {e}")))?;
    Ok(DecidePass {
        methodology,
        option_scores,
        option_rationales,
        deciding_factors,
        missing_options,
        relies_on_asserted: facts::read_list(&value["relies_on_asserted"]),
        relies_on_shown: facts::read_list(&value["relies_on_shown"]),
        slant: facts::read_list(&value["slant"]),
        missing_facts: facts::read_list(&value["missing_facts"]),
    })
}

/// The order one pass lists the options in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionOrder {
    /// As the caller listed them.
    Listed,
    /// Last to first.
    Reversed,
}

/// One option's server-assembled assessment: its scores and rationales from
/// both option orders, paired with the option label.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct OptionAssessment {
    /// The option label (from the input).
    pub option: String,
    /// The average of the two scores below (0–100).
    pub score: f64,
    /// Difference in points between the two scores below.
    pub spread: i64,
    /// The model's score with the options as listed (0–100, validated).
    pub score_listed: i64,
    /// The model's score with the options reversed (0–100, validated).
    pub score_reversed: i64,
    /// The model's one-sentence rationale for `score_listed`.
    pub rationale: String,
    /// The model's one-sentence rationale for `score_reversed`.
    pub rationale_reversed: String,
}

/// The aggregated tool output (data-model.md) — the server-derived recommendation
/// with its scored rationale. No verdict, no next step.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct DecideResult {
    /// The option with the highest average score. A tie goes to the one listed first.
    pub recommended: String,
    /// Why the recommendation should not be taken as it stands, to be told to the person with it; omitted when there is nothing to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caution: Option<String>,
    /// The option with the second-highest average score.
    pub runner_up: String,
    /// Why the runner-up lost (server-composed: margin + its rationale, from the order that favored the recommended option more).
    pub runner_up_reason: String,
    /// The top-two gap between the averaged scores rescaled to [0.5, 1.0] (0.5 + gap / 200). The spread is not included, and an identical call can score differently.
    pub confidence: f64,
    /// The largest `spread` of any option: how far one option's score moved, in points, between the two orders. Ordinary run-to-run variation is part of it.
    pub largest_spread: i64,
    /// True when the recommended option did not have the highest score, or a tie for it, in both orders.
    pub order_changed_winner: bool,
    /// The methodology used with the options as listed.
    pub methodology: Methodology,
    /// The methodology used with the options reversed. When it differs from `methodology`, the averages mix two ways of judging.
    pub methodology_reversed: Methodology,
    /// The factors either pass used; repeats, ignoring case or in other words,
    /// are dropped.
    pub deciding_factors: Vec<String>,
    /// Factors dropped because they made the same point as one that is listed,
    /// in other words; omitted when none were.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repeats_left_out: Vec<String>,
    /// Why factors were to be compared for such repeats and were not, so all
    /// are listed; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeats_skipped: Option<String>,
    /// Unlisted options a pass thought could score higher than every listed one, at most three. They change no score.
    pub missing_options: Vec<String>,
    /// Statements from the input, as the passes copied them, that the scores depend on and the input gives nothing to show are true. At most six; they are not checked.
    pub relies_on_asserted: Vec<String>,
    /// Statements the scores depend on for which the input itself gives a source, a number with where it came from, or an observation. At most six; they are not checked.
    pub relies_on_shown: Vec<String>,
    /// Ways the input pushes toward or against an option without showing why, at most three.
    pub slant: Vec<String>,
    /// Facts the input does not give that could put a different option on top, at most three.
    pub missing_facts: Vec<String>,
    /// The full per-option breakdown, in input order (for audit).
    pub assessments: Vec<OptionAssessment>,
}

/// One Decide run: the result plus token usage for the invocation record.
#[derive(Debug)]
pub struct DecideRun {
    /// The server-assembled recommendation.
    pub result: DecideResult,
    /// Input tokens, summed over both passes.
    pub input_tokens: u64,
    /// Output tokens, summed over both passes.
    pub output_tokens: u64,
    /// The factors each pass wrote: the listed order's, then the reversed.
    pub(crate) pass_factors: [Vec<String>; 2],
}

/// The score scale; the margin→confidence map uses it as the full range.
const SCALE: f64 = 100.0;

/// Most unlisted options a result names.
const MISSING_OPTIONS_MAX: usize = 3;

/// Initial pass + one violation-fed retry on a malformed assessment, mirroring
/// the deterministic layer's single retry (`TRANSLATION_ATTEMPTS_MAX`). The
/// grammar cannot constrain score ranges or a non-empty factor list, so such a
/// slip is recovered by feeding the exact rejection back once; a second
/// malformed pass errors loud.
const DECIDE_ATTEMPTS_MAX: u32 = 2;

/// Passes per call: one for each [`OptionOrder`].
const DECIDE_PASSES: u8 = 2;

/// Added under the options on the reversed pass, so that "option 2" in the
/// caller's own decision or context still points at the right option.
const REVERSED_NOTE: &str = "\n\n(These options are listed in the reverse of the order they were \
    given in. If the decision or context refers to an option by number or position, it counts in \
    the order given, where the last option here is option 1.)";

/// Register the decide mode (boot-time; enforces flat+closed for every
/// accepted option count). One pass per option order.
///
/// # Errors
///
/// Propagates the registry's schema-invariant failure.
pub fn register(registry: &mut ModeRegistry) -> Result<(), AppError> {
    registry.register_counted(
        DECIDE_ID,
        DECIDE_DESCRIPTION,
        PROMPT_TEMPLATE,
        DECIDE_OPTIONS_MIN..=DECIDE_OPTIONS_MAX,
        &pass_schema,
        DECIDE_PASSES,
    )
}

/// Build the prompt. Decision, the ordered options, and context are the only
/// subject content; there is no slot for a preferred option or stance. The
/// `violation` slot is empty on the first attempt and carries the prior pass's
/// rejection reason verbatim on the single retry (server-composed message, no
/// raw model text).
fn build_prompt(
    template: &str,
    params: &DecideParams,
    order: OptionOrder,
    violation: Option<&str>,
) -> String {
    let mut listed: Vec<&str> = params.options.iter().map(String::as_str).collect();
    if order == OptionOrder::Reversed {
        listed.reverse();
    }
    let mut options_text = listed
        .iter()
        .enumerate()
        .map(|(i, opt)| format!("{}. {opt}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    if order == OptionOrder::Reversed {
        options_text.push_str(REVERSED_NOTE);
    }
    let violation_clause = violation.map_or(String::new(), |v| {
        format!(
            "\nYOUR PREVIOUS ASSESSMENT WAS REJECTED for this exact reason: {v}. Produce a \
             corrected assessment — every score an integer 0-100, and non-empty deciding_factors."
        )
    });
    template
        .replace("<<decision>>", &params.decision)
        .replace("<<options>>", &options_text)
        .replace("<<context>>", params.context.as_deref().unwrap_or(""))
        .replace("<<violation_clause>>", &violation_clause)
}

/// Validate input before any model call (FR-008): non-empty/non-oversize
/// decision, and **two to ten** options. No fabricated comparison.
fn check_input(params: &DecideParams, max_chars: usize) -> Result<(), AppError> {
    if params.decision.trim().is_empty() {
        return Err(AppError::InvalidInput(
            "the decision (the question to settle) is empty or whitespace-only".to_string(),
        ));
    }
    if params.options.len() < DECIDE_OPTIONS_MIN {
        return Err(AppError::InvalidInput(format!(
            "decide requires at least two options; got {}",
            params.options.len()
        )));
    }
    if params.options.len() > DECIDE_OPTIONS_MAX {
        return Err(AppError::InvalidInput(format!(
            "decide accepts at most {DECIDE_OPTIONS_MAX} options; got {}",
            params.options.len()
        )));
    }
    let total = params.decision.chars().count()
        + params
            .options
            .iter()
            .map(|o| o.chars().count())
            .sum::<usize>()
        + params
            .context
            .as_deref()
            .unwrap_or_default()
            .chars()
            .count();
    if total > max_chars {
        return Err(AppError::InvalidInput(format!(
            "combined input is {total} characters; the configured maximum is {max_chars} \
             (INPUT_MAX_CHARS); it was not trimmed"
        )));
    }
    Ok(())
}

/// [`run`], with factors that make one point in other words listed once
/// ([`same_point`]).
///
/// # Errors
///
/// Exactly those of [`run`]: the comparison cannot fail the call.
pub async fn run_compared(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    repeats_mode: &CorrectiveMode,
    params: &DecideParams,
    max_chars: usize,
) -> Result<DecideRun, AppError> {
    let started = Instant::now();
    let mut run = run(client, mode, params, max_chars).await?;
    if same_point::contributed_apart(&run.pass_factors, factor_key) {
        let factors = std::mem::take(&mut run.result.deciding_factors);
        let compared =
            same_point::compare(client, repeats_mode, &params.decision, factors, started).await;
        run.result.deciding_factors = compared.kept;
        run.result.repeats_left_out = compared.left_out;
        run.result.repeats_skipped = compared.skipped;
        run.input_tokens = run.input_tokens.saturating_add(compared.tokens.0);
        run.output_tokens = run.output_tokens.saturating_add(compared.tokens.1);
    }
    Ok(run)
}

/// Run one Decide invocation: two stance-blind passes in parallel, one per
/// option order, then deterministic average + rank + confidence.
///
/// # Errors
///
/// `InvalidInput` before any model call; `ValidationFailure` if either order's
/// assessment is still malformed after its single violation-fed retry (empty
/// `deciding_factors` or a score outside 0–100 — a failed pass, never
/// normalized); provider classes from either pass. One failed order fails the
/// call: a result from the other alone would carry the position effect this
/// is here to average out. Both passes' tokens ride out on the error (020).
pub async fn run(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    params: &DecideParams,
    max_chars: usize,
) -> Result<DecideRun, AppError> {
    let mut owned = params.clone();
    owned.normalize(); // options_text -> options when the array argument was omitted
    let params = &owned;
    check_input(params, max_chars)?;

    // Joined, not short-circuited: dropping the second pass when the first
    // fails would lose the count of tokens it was billed for.
    let (listed, reversed) = futures::future::join(
        run_order(client, mode, params, OptionOrder::Listed),
        run_order(client, mode, params, OptionOrder::Reversed),
    )
    .await;
    match (listed, reversed) {
        (Ok((listed, in_a, out_a)), Ok((reversed, in_b, out_b))) => Ok(DecideRun {
            pass_factors: [
                listed.deciding_factors.clone(),
                reversed.deciding_factors.clone(),
            ],
            result: assemble(params, listed, reversed),
            input_tokens: in_a + in_b,
            output_tokens: out_a + out_b,
        }),
        (Err(error), Ok((_, inp, out))) | (Ok((_, inp, out)), Err(error)) => {
            Err(error.metered(inp, out))
        }
        (Err(a), Err(b)) => Err(dominant_failure_metered(vec![a, b], (0, 0))),
    }
}

/// One pass over one option order: the assessment in the caller's option order,
/// plus its input and output tokens.
async fn run_order(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    params: &DecideParams,
    order: OptionOrder,
) -> Result<(DecidePass, u64, u64), AppError> {
    // 020: the retry means a failure can follow two complete model calls. The
    // accumulated tokens ride out on the error rather than being discarded
    // with it — "the assessment was malformed twice" is not "the call was
    // free".
    let mut spent = (0_u64, 0_u64);
    match run_order_spent(client, mode, params, order, &mut spent).await {
        Ok(pass) => Ok((pass, spent.0, spent.1)),
        Err(error) => Err(error.metered(spent.0, spent.1)),
    }
}

async fn run_order_spent(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    params: &DecideParams,
    order: OptionOrder,
    spent: &mut (u64, u64),
) -> Result<DecidePass, AppError> {
    let n = params.options.len();
    // `check_input` already admitted `n`, so a missing format is a server
    // wiring fault, never the caller's (review finding 4).
    let (output_schema, sanitized_schema) = mode.schemas_for(n).ok_or_else(|| {
        AppError::ValidationFailure(format!(
            "decide has no registered output format for {n} options (server wiring fault)"
        ))
    })?;

    let mut violation: Option<String> = None;

    for _ in 1..=DECIDE_ATTEMPTS_MAX {
        let prompt = build_prompt(mode.prompt_template, params, order, violation.as_deref());
        let completion = client.complete(&prompt, sanitized_schema).await?;
        spent.0 += completion.input_tokens;
        spent.1 += completion.output_tokens;

        // A missing or wrong-type per-option field feeds the retry (review
        // finding 2). Any other breach of the constrained-output contract is a
        // hard error, not retried — beyond that, only a well-formed-but-
        // malformed assessment (the factors / score checks the grammar can't
        // express) feeds the retry.
        let mut answer = completion.value;
        let options = match read_option_fields(&answer, n) {
            Ok(options) => options,
            Err(v) => {
                violation = Some(v);
                continue;
            }
        };
        facts::tidy_lists(&mut answer);
        validate(output_schema, &answer)?;
        let mut pass = parse_pass(&answer, options)?;
        if let Err(v) = check_pass(&pass) {
            violation = Some(v);
            continue;
        }
        if order == OptionOrder::Reversed {
            pass.option_scores.reverse();
            pass.option_rationales.reverse();
        }
        return Ok(pass);
    }

    Err(AppError::ValidationFailure(format!(
        "decide produced a malformed assessment after the retry; last violation: {}",
        violation.unwrap_or_else(|| "(none recorded)".to_string())
    )))
}

/// The checks the grammar cannot express: a non-empty factor list and scores
/// within 0–100 (analyze M1: never clamped). The message feeds the retry. One
/// score and rationale per option is guaranteed by the per-option format (056).
fn check_pass(pass: &DecidePass) -> Result<(), String> {
    if pass.deciding_factors.iter().all(|f| f.trim().is_empty()) {
        return Err("deciding_factors is empty — the methodology's terms are required".to_string());
    }
    if let Some(bad) = pass
        .option_scores
        .iter()
        .find(|&&s| !(0..=100).contains(&s))
    {
        return Err(format!(
            "score {bad} is outside the 0-100 range — a malformed assessment is a failed pass"
        ));
    }
    Ok(())
}

/// Average the two checked passes, then rank + confidence (research D2/D3).
/// Ranking uses the sum of the two scores, which orders options exactly as
/// their average does and stays in integers.
fn assemble(params: &DecideParams, listed: DecidePass, reversed: DecidePass) -> DecideResult {
    #[allow(clippy::cast_precision_loss)] // sums are 0..=200, exact in f64
    let halve = |sum: i64| sum as f64 / 2.0;
    let (a, b) = (&listed.option_scores, &reversed.option_scores);
    let sums: Vec<i64> = a.iter().zip(b).map(|(x, y)| x + y).collect();

    // Rank by average descending; stable sort preserves input order on ties.
    let mut order: Vec<usize> = (0..sums.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(sums[i]));
    let (top, runner) = (order[0], order[1]);

    let margin = halve(sums[top] - sums[runner]);
    let confidence = (0.5 + 0.5 * margin.min(SCALE) / SCALE).clamp(0.5, 1.0);
    // The averaged margin is never negative, so the order with the larger lead
    // never scored the runner-up higher; the other order may have, and its
    // rationale would then argue against the result it is quoted for.
    let runner_rationale = if a[top] - a[runner] >= b[top] - b[runner] {
        &listed.option_rationales[runner]
    } else {
        &reversed.option_rationales[runner]
    };
    let runner_up_reason = format!(
        "scored {margin} below {}: {runner_rationale}",
        params.options[top]
    );
    let on_top = |scores: &[i64]| scores.iter().all(|&s| s <= scores[top]);
    let order_changed_winner = !(on_top(a) && on_top(b));

    let assessments: Vec<OptionAssessment> = params
        .options
        .iter()
        .enumerate()
        .map(|(i, option)| OptionAssessment {
            option: option.clone(),
            score: halve(sums[i]),
            spread: (a[i] - b[i]).abs(),
            score_listed: a[i],
            score_reversed: b[i],
            rationale: listed.option_rationales[i].clone(),
            rationale_reversed: reversed.option_rationales[i].clone(),
        })
        .collect();

    let top_spread = assessments[top].spread.max(assessments[runner].spread);
    let (relies_on_asserted, relies_on_shown) = facts::merge_relies_on(
        [listed.relies_on_asserted, reversed.relies_on_asserted],
        [listed.relies_on_shown, reversed.relies_on_shown],
    );

    let mut result = DecideResult {
        recommended: params.options[top].clone(),
        caution: None,
        runner_up: params.options[runner].clone(),
        runner_up_reason,
        confidence,
        largest_spread: assessments.iter().map(|a| a.spread).max().unwrap_or(0),
        order_changed_winner,
        methodology: listed.methodology,
        methodology_reversed: reversed.methodology,
        deciding_factors: merge_factors(listed.deciding_factors, reversed.deciding_factors),
        repeats_left_out: Vec::new(),
        repeats_skipped: None,
        missing_options: merge_missing(
            listed.missing_options,
            reversed.missing_options,
            &params.options,
        ),
        relies_on_asserted,
        relies_on_shown,
        slant: facts::merge_notes(listed.slant, reversed.slant),
        missing_facts: facts::merge_notes(listed.missing_facts, reversed.missing_facts),
        assessments,
    };
    result.caution = facts::caution(&result, margin, top_spread);
    result
}

/// Both passes' factors, listed order's first; a repeat that differs only in
/// case or surrounding space is dropped.
fn merge_factors(listed: Vec<String>, reversed: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    listed
        .into_iter()
        .chain(reversed)
        .filter(|factor| seen.insert(factor_key(factor)))
        .collect()
}

/// Factors that read the same under this are exact repeats.
fn factor_key(factor: &str) -> String {
    factor.trim().to_lowercase()
}

/// Both passes' missing options, taken in turn with the listed order's first
/// ([`facts::merge_in_turn`]). Listed options are dropped, ignoring case, and
/// the first [`MISSING_OPTIONS_MAX`] are kept.
fn merge_missing(listed: Vec<String>, reversed: Vec<String>, options: &[String]) -> Vec<String> {
    let already_listed = options.iter().map(|o| factor_key(o)).collect();
    facts::merge_in_turn(
        listed,
        reversed,
        factor_key,
        already_listed,
        MISSING_OPTIONS_MAX,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::traits::client::{Completion, MockModelClient};
    use serde_json::{json, Value};

    fn test_mode() -> CorrectiveMode {
        let mut registry = ModeRegistry::new();
        register(&mut registry).unwrap();
        registry.get(DECIDE_ID).unwrap().clone()
    }

    fn params(decision: &str, options: &[&str]) -> DecideParams {
        DecideParams {
            decision: decision.to_string(),
            options: options.iter().map(|s| (*s).to_string()).collect(),
            options_text: None,
            context: None,
            effort: None,
        }
    }

    /// A canned assessment body: methodology + parallel arrays.
    fn assessment(
        methodology: &str,
        scores: &[i64],
        rationales: &[&str],
        factors: &[&str],
    ) -> Value {
        // 056: the per-field shape — `option_<NN>_score` / `option_<NN>_rationale`.
        let mut answer = serde_json::Map::new();
        answer.insert("methodology".into(), json!(methodology));
        answer.insert("deciding_factors".into(), json!(factors));
        answer.insert("missing_options".into(), json!([]));
        for (i, score) in scores.iter().enumerate() {
            answer.insert(format!("option_{:02}_score", i + 1), json!(score));
        }
        for (i, rationale) in rationales.iter().enumerate() {
            answer.insert(format!("option_{:02}_rationale", i + 1), json!(rationale));
        }
        Value::Object(answer)
    }

    /// The answer a model gives when it judges each option the same wherever it
    /// is listed: the per-option fields swap places with the options.
    fn mirrored(value: &Value) -> Value {
        let mut answer = value.as_object().unwrap().clone();
        for field in ["score", "rationale"] {
            let n = value
                .as_object()
                .unwrap()
                .keys()
                .filter(|k| k.starts_with("option_") && k.ends_with(field))
                .count();
            for i in 1..=n {
                answer.insert(
                    format!("option_{i:02}_{field}"),
                    value[format!("option_{:02}_{field}", n + 1 - i)].clone(),
                );
            }
        }
        Value::Object(answer)
    }

    fn is_reversed(prompt: &str) -> bool {
        prompt.contains(REVERSED_NOTE)
    }

    fn completion(value: Value) -> Completion {
        Completion {
            value,
            input_tokens: 90,
            output_tokens: 30,
            reported_cost_micros: None,
        }
    }

    /// A model whose scores do not depend on the option order. `value` is
    /// written in the caller's order.
    fn client_returning(value: Value) -> MockModelClient {
        let reversed = mirrored(&value);
        client_per_order(value, reversed)
    }

    /// One answer per option order, each written in the order that pass lists
    /// the options.
    fn client_per_order(listed: Value, reversed: Value) -> MockModelClient {
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(2).returning(move |prompt, _| {
            Ok(completion(if is_reversed(prompt) {
                reversed.clone()
            } else {
                listed.clone()
            }))
        });
        mock
    }

    /// A mock that returns the same (malformed) body on every attempt: the
    /// initial pass and the single retry, in both option orders.
    fn client_always_malformed(value: Value) -> MockModelClient {
        let mut mock = MockModelClient::new();
        mock.expect_complete()
            .times(4)
            .returning(move |_, _| Ok(completion(value.clone())));
        mock
    }

    /// A mock whose first answer in each order is `bad` and whose retry is
    /// `good`; the retry prompt must carry `violation`.
    fn client_recovering(bad: Value, good: Value, violation: &'static str) -> MockModelClient {
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(4).returning(move |prompt, _| {
            let retry = prompt.contains("WAS REJECTED");
            assert_eq!(
                retry,
                prompt.contains(violation),
                "only a retry carries the violation: {prompt}"
            );
            let value = if retry { &good } else { &bad };
            Ok(completion(if is_reversed(prompt) {
                mirrored(value)
            } else {
                value.clone()
            }))
        });
        mock
    }

    // ---- T005: schema, prompt, confidence (pure) ---------------------------

    #[test]
    fn mode_registers_flat_closed_with_one_pass_per_order() {
        let mode = test_mode();
        assert_eq!(mode.ensemble_k, 2);
        assert_eq!(mode.sanitized_schema["additionalProperties"], json!(false));
        assert_eq!(
            mode.sanitized_schema["properties"]["methodology"]["enum"],
            json!(["weigh", "causal", "probabilistic"])
        );
        // 056: per-option fields, one format per count; the mode's default
        // schema is the two-option one.
        assert_eq!(
            mode.sanitized_schema["properties"]["option_01_score"]["type"],
            json!("integer")
        );
        assert!(mode.sanitized_schema["properties"]
            .get("option_scores")
            .is_none());
    }

    #[test]
    fn prompt_has_only_subject_and_violation_slots_no_stance() {
        let p = params("pick one", &["A", "B"]);
        let prompt = build_prompt(PROMPT_TEMPLATE, &p, OptionOrder::Listed, None);
        assert!(prompt.contains("1. A") && prompt.contains("2. B"));
        // The four slots: decision / options / context (subject) + the retry
        // violation feedback. No slot for a preferred option or stance.
        assert_eq!(PROMPT_TEMPLATE.matches("<<").count(), 4);
        assert!(
            PROMPT_TEMPLATE.contains("<<decision>>")
                && PROMPT_TEMPLATE.contains("<<options>>")
                && PROMPT_TEMPLATE.contains("<<context>>")
                && PROMPT_TEMPLATE.contains("<<violation_clause>>")
        );
        // First attempt carries no violation text.
        assert!(!prompt.contains("WAS REJECTED"));
    }

    #[tokio::test]
    async fn dominant_winner_is_recommended_with_high_confidence() {
        let mode = test_mode();
        let mock = client_returning(assessment(
            "weigh",
            &[85, 40],
            &["safe and reversible", "fast but risky"],
            &["risk", "speed"],
        ));
        let out = run(
            &mock,
            &mode,
            &params("how to ship?", &["ramp", "big-bang"]),
            50_000,
        )
        .await
        .unwrap()
        .result;
        assert_eq!(out.recommended, "ramp");
        assert_eq!(out.runner_up, "big-bang");
        // margin 45 → 0.5 + 0.5*45/100 = 0.725
        assert!((out.confidence - 0.725).abs() < 1e-9);
        assert!(out.runner_up_reason.contains("45 below ramp"));
        assert_eq!(out.assessments.len(), 2);
    }

    #[tokio::test]
    async fn near_tie_is_low_confidence() {
        let mode = test_mode();
        let mock = client_returning(assessment("weigh", &[60, 55], &["a", "b"], &["cost"]));
        let out = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap()
            .result;
        // margin 5 → 0.525
        assert!((out.confidence - 0.525).abs() < 1e-9);
    }

    #[tokio::test]
    async fn exact_tie_resolves_by_input_order_at_floor_confidence() {
        let mode = test_mode();
        let mock = client_returning(assessment("causal", &[70, 70], &["a", "b"], &["effect"]));
        let out = run(&mock, &mode, &params("d", &["first", "second"]), 50_000)
            .await
            .unwrap()
            .result;
        assert_eq!(out.recommended, "first"); // input order wins the tie
        assert!((out.confidence - 0.5).abs() < f64::EPSILON);
    }

    #[tokio::test]
    async fn methodology_is_surfaced_unchanged() {
        // T007 / US2: the surfaced methodology echoes the model's choice.
        for m in ["weigh", "causal", "probabilistic"] {
            let mode = test_mode();
            let mock = client_returning(assessment(m, &[80, 20], &["a", "b"], &["f"]));
            let out = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
                .await
                .unwrap()
                .result;
            assert_eq!(serde_json::to_value(out.methodology).unwrap(), json!(m));
        }
    }

    // ---- T006: validation (well-formedness, scope, input) ------------------

    // ---- 056: per-option fields ------------------------------------------

    /// A per-field answer: methodology, factors, and `option_<NN>_score` /
    /// `option_<NN>_rationale` for each position.
    fn per_field_answer(scores: &[i64], factors: &[&str]) -> Value {
        let mut answer = serde_json::Map::new();
        answer.insert("methodology".into(), json!("weigh"));
        answer.insert("deciding_factors".into(), json!(factors));
        answer.insert("missing_options".into(), json!([]));
        for (i, score) in scores.iter().enumerate() {
            answer.insert(format!("option_{:02}_score", i + 1), json!(score));
            answer.insert(
                format!("option_{:02}_rationale", i + 1),
                json!(format!("rationale {}", i + 1)),
            );
        }
        Value::Object(answer)
    }

    fn labels(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("option {i}")).collect()
    }

    /// T004(a): every accepted count has one required score and rationale
    /// field per position and no per-option lists.
    #[test]
    fn each_count_has_one_required_score_and_rationale_field_per_option() {
        let mode = test_mode();
        for n in 2..=10 {
            let (output, _) = mode
                .schemas_for(n)
                .expect("a format for every count 2..=10");
            let properties = output["properties"].as_object().unwrap();
            let required: Vec<&str> = output["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert!(!properties.contains_key("option_scores"));
            assert!(!properties.contains_key("option_rationales"));
            for field in [
                "methodology",
                "deciding_factors",
                "missing_options",
                "relies_on_asserted",
                "relies_on_shown",
                "slant",
                "missing_facts",
            ] {
                assert!(required.contains(&field), "{n}: {field} not required");
            }
            for i in 1..=n {
                let score = format!("option_{i:02}_score");
                let rationale = format!("option_{i:02}_rationale");
                assert_eq!(properties[&score]["type"], json!("integer"), "{n}: {score}");
                assert_eq!(
                    properties[&rationale]["type"],
                    json!("string"),
                    "{n}: {rationale}"
                );
                assert!(
                    required.contains(&score.as_str()) && required.contains(&rationale.as_str())
                );
            }
            assert_eq!(properties.len(), 7 + 2 * n, "{n}: no other fields");
        }
        assert!(mode.schemas_for(1).is_none() && mode.schemas_for(11).is_none());
    }

    /// Review finding 1: the model writes fields in the order the format lists
    /// them, so the option fields must run option 1, 2 … N in that order. With
    /// unpadded names, alphabetical key order put `option_10_*` second at 10.
    #[test]
    fn option_fields_are_sent_in_option_order_for_every_count() {
        let mode = test_mode();
        for n in 2..=10 {
            let (_, sanitized) = mode.schemas_for(n).unwrap();
            let sent: Vec<usize> = sanitized["properties"]
                .as_object()
                .unwrap()
                .keys()
                .filter_map(|k| k.strip_prefix("option_"))
                .map(|rest| rest.split('_').next().unwrap().parse().unwrap())
                .collect();
            let expected: Vec<usize> = (1..=n).flat_map(|i| [i, i]).collect();
            assert_eq!(sent, expected, "{n} options: option fields out of order");
        }
    }

    /// T004(b): a call sends the format registered for its option count.
    #[tokio::test]
    async fn a_call_sends_the_format_for_its_option_count() {
        let mode = test_mode();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let sink = std::sync::Arc::clone(&seen);
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(2).returning(move |_, schema| {
            sink.lock().unwrap().push(schema.clone());
            Ok(Completion {
                value: per_field_answer(&[70, 20, 40], &["cost"]),
                input_tokens: 90,
                output_tokens: 30,
                reported_cost_micros: None,
            })
        });
        let options = labels(3);
        let refs: Vec<&str> = options.iter().map(String::as_str).collect();
        run(&mock, &mode, &params("d", &refs), 50_000)
            .await
            .unwrap();
        let (_, sanitized) = mode.schemas_for(3).unwrap();
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [sanitized.clone(), sanitized.clone()]
        );
    }

    /// T004(b): the OpenAI-compatible backend receives the same format.
    #[tokio::test]
    async fn the_openai_compatible_backend_receives_the_same_format() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let body = json!({
            "choices": [{
                "message": { "content": per_field_answer(&[30, 60], &["f"]).to_string() },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
        });
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let client = crate::client::openai_compat::OpenAiCompatClient::with_base_url(
            &crate::client::openai_compat::openai_test_config(),
            &server.uri(),
        )
        .with_backoff_base_ms(1);
        let mode = test_mode();
        run(&client, &mode, &params("d", &["a", "b"]), 50_000)
            .await
            .unwrap();
        let sent: Value = server.received_requests().await.unwrap()[0]
            .body_json()
            .unwrap();
        let (_, sanitized) = mode.schemas_for(2).unwrap();
        assert_eq!(sent["response_format"]["json_schema"]["schema"], *sanitized);
    }

    /// T004(c): a well-formed per-field answer gives one assessment per
    /// option, in input order.
    #[tokio::test]
    async fn a_per_field_answer_gives_one_assessment_per_option_in_order() {
        let mode = test_mode();
        let mock = client_returning(per_field_answer(&[10, 90, 50, 30], &["f"]));
        let options = labels(4);
        let refs: Vec<&str> = options.iter().map(String::as_str).collect();
        let result = run(&mock, &mode, &params("d", &refs), 50_000)
            .await
            .unwrap()
            .result;
        let got: Vec<(String, f64)> = result
            .assessments
            .iter()
            .map(|a| (a.option.clone(), a.score))
            .collect();
        assert_eq!(
            got,
            vec![
                ("option 1".into(), 10.0),
                ("option 2".into(), 90.0),
                ("option 3".into(), 50.0),
                ("option 4".into(), 30.0)
            ]
        );
        assert_eq!(result.recommended, "option 2");
    }

    /// The whole `DecideResult` when order makes no difference: the ranking,
    /// runner-up reason, confidence and methodology are what one pass gave
    /// before both orders were scored (T011/US2 of 056 pinned them), with zero
    /// spread and factors not repeated.
    #[tokio::test]
    async fn scores_that_ignore_order_give_the_single_pass_result() {
        let mode = test_mode();
        let mock = client_returning(assessment(
            "causal",
            &[30, 90, 40],
            &["all at once", "safe and reversible", "slow to learn"],
            &["blast radius", "time to signal"],
        ));
        let out = run(
            &mock,
            &mode,
            &params("how to ship?", &["big-bang", "ramp", "canary"]),
            50_000,
        )
        .await
        .unwrap()
        .result;
        assert_eq!(
            serde_json::to_value(&out).unwrap(),
            json!({
                "recommended": "ramp",
                "runner_up": "canary",
                "runner_up_reason": "scored 50 below ramp: slow to learn",
                "confidence": 0.75,
                "largest_spread": 0,
                "order_changed_winner": false,
                "methodology": "causal",
                "methodology_reversed": "causal",
                "deciding_factors": ["blast radius", "time to signal"],
                "missing_options": [],
                "relies_on_asserted": [],
                "relies_on_shown": [],
                "slant": [],
                "missing_facts": [],
                "assessments": [
                    {
                        "option": "big-bang", "score": 30.0, "spread": 0,
                        "score_listed": 30, "score_reversed": 30,
                        "rationale": "all at once", "rationale_reversed": "all at once"
                    },
                    {
                        "option": "ramp", "score": 90.0, "spread": 0,
                        "score_listed": 90, "score_reversed": 90,
                        "rationale": "safe and reversible", "rationale_reversed": "safe and reversible"
                    },
                    {
                        "option": "canary", "score": 40.0, "spread": 0,
                        "score_listed": 40, "score_reversed": 40,
                        "rationale": "slow to learn", "rationale_reversed": "slow to learn"
                    }
                ]
            })
        );
    }

    /// T005: more than ten options is rejected before any model call; ten is
    /// accepted.
    #[tokio::test]
    async fn more_than_ten_options_is_rejected_and_ten_is_accepted() {
        let mode = test_mode();
        let mut none = MockModelClient::new();
        none.expect_complete().times(0);
        let eleven = labels(11);
        let refs: Vec<&str> = eleven.iter().map(String::as_str).collect();
        let err = run(&none, &mode, &params("d", &refs), 50_000)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)), "{err}");
        assert!(
            err.to_string().contains("11") && err.to_string().contains("10"),
            "{err}"
        );

        let ten = labels(10);
        let refs: Vec<&str> = ten.iter().map(String::as_str).collect();
        let scores: Vec<i64> = (1..=10).map(|i| i * 9).collect();
        let mock = client_returning(per_field_answer(&scores, &["f"]));
        run(&mock, &mode, &params("d", &refs), 50_000)
            .await
            .unwrap();
    }

    /// Review finding 4: a mode wired without per-count formats is a server
    /// fault, not the caller's — it must not be recorded as `invalid_input`.
    #[tokio::test]
    async fn a_mode_without_count_formats_is_a_server_fault_not_invalid_input() {
        let mut registry = ModeRegistry::new();
        registry
            .register(
                DECIDE_ID,
                DECIDE_DESCRIPTION,
                PROMPT_TEMPLATE,
                pass_schema(2),
                1,
            )
            .unwrap();
        let mode = registry.get(DECIDE_ID).unwrap().clone();
        let mut none = MockModelClient::new();
        none.expect_complete().times(0);
        let err = run(&none, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap_err();
        assert!(
            matches!(err.root(), AppError::ValidationFailure(_)),
            "{err}"
        );
        assert!(err.to_string().contains("server wiring fault"), "{err}");
    }

    #[tokio::test]
    async fn fewer_than_two_options_is_rejected_before_any_model_call() {
        let mode = test_mode();
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(0);
        let err = run(&mock, &mode, &params("d", &["only one"]), 50_000)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)), "{err}");
    }

    #[tokio::test]
    async fn empty_decision_is_rejected_before_any_model_call() {
        let mode = test_mode();
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(0);
        let err = run(&mock, &mode, &params("  ", &["a", "b"]), 50_000)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)));
    }

    /// Review finding 2: where the backend does not enforce the format (the
    /// OpenAI-compatible JSON-object and prompt-only modes), the model can
    /// still leave a per-option field out. That gets the single retry, as the
    /// old list-length slip did; missing twice is a failed pass.
    #[tokio::test]
    async fn a_missing_per_option_field_twice_is_a_failed_pass_after_the_retry() {
        let mode = test_mode();
        // 2 options, but option 2's score and rationale are absent — twice.
        let mock = client_always_malformed(assessment("weigh", &[80], &["a"], &["f"]));
        let err = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap_err();
        assert!(
            matches!(err.root(), AppError::ValidationFailure(_)),
            "{err}"
        );
        // 020: both calls were billed; a malformed answer is not free.
        assert!(err.billed().0 > 0, "spend lost on the failure path");
        assert!(err.to_string().contains("after the retry"), "{err}");
        assert!(err.to_string().contains("option_02_score"), "{err}");
    }

    #[tokio::test]
    async fn a_missing_per_option_field_then_a_good_answer_succeeds() {
        let mode = test_mode();
        // The bad answer lacks option 2's fields, so it cannot be mirrored:
        // send it as it is in both orders.
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(4).returning(|prompt, _| {
            let good = assessment("weigh", &[80, 40], &["a", "b"], &["f"]);
            Ok(completion(if prompt.contains("WAS REJECTED") {
                assert!(prompt.contains("option_02_score is missing"), "{prompt}");
                if is_reversed(prompt) {
                    mirrored(&good)
                } else {
                    good
                }
            } else {
                assessment("weigh", &[80], &["a"], &["f"])
            }))
        });
        let out = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap();
        assert_eq!(out.result.recommended, "x");
        assert_eq!(out.input_tokens, 360);
    }

    #[tokio::test]
    async fn out_of_range_score_after_retry_is_a_failed_pass_not_clamped() {
        let mode = test_mode();
        let mock = client_always_malformed(assessment("weigh", &[105, 40], &["a", "b"], &["f"]));
        let err = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap_err();
        assert!(
            matches!(err.root(), AppError::ValidationFailure(_)),
            "{err}"
        );
        // 020: both attempts were billed; a malformed assessment is not free.
        assert!(err.billed().0 > 0, "spend lost on the failure path");
        assert!(err.to_string().contains("0-100"));
        assert!(err.to_string().contains("after the retry"));
    }

    #[tokio::test]
    async fn empty_deciding_factors_after_retry_is_a_failed_pass() {
        let mode = test_mode();
        let mock = client_always_malformed(assessment("weigh", &[80, 40], &["a", "b"], &[]));
        let err = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap_err();
        assert!(
            matches!(err.root(), AppError::ValidationFailure(_)),
            "{err}"
        );
        // 020: both attempts were billed; a malformed assessment is not free.
        assert!(err.billed().0 > 0, "spend lost on the failure path");
        assert!(err.to_string().contains("deciding_factors"));
        assert!(err.to_string().contains("after the retry"));
    }

    #[tokio::test]
    async fn a_malformed_assessment_triggers_one_retry_then_succeeds() {
        let mode = test_mode();
        // First pass: a score outside 0–100 → rejected (056: was an arity
        // mismatch, which the per-option format rules out). The retry prompt
        // carries the violation verbatim, in both orders.
        let mock = client_recovering(
            assessment("weigh", &[180, 50], &["a", "b"], &["f"]),
            assessment("weigh", &[80, 40], &["a", "b"], &["f"]),
            "score 180",
        );
        let out = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap();
        assert_eq!(out.result.recommended, "x");
        // Both attempts of both orders are metered.
        assert_eq!((out.input_tokens, out.output_tokens), (360, 120));
    }

    // ---- both option orders ----------------------------------------------

    /// The reversed pass lists the options last to first and says so; the
    /// listed pass carries no such note.
    #[test]
    fn the_reversed_prompt_lists_the_options_last_to_first() {
        let p = params("pick one", &["A", "B", "C"]);
        let listed = build_prompt(PROMPT_TEMPLATE, &p, OptionOrder::Listed, None);
        let reversed = build_prompt(PROMPT_TEMPLATE, &p, OptionOrder::Reversed, None);
        assert!(listed.contains("1. A\n2. B\n3. C\n") && !is_reversed(&listed));
        assert!(reversed.contains("1. C\n2. B\n3. A\n") && is_reversed(&reversed));
    }

    /// The scores are averaged per option, not per position, and each option's
    /// spread is the difference between its own two scores.
    #[tokio::test]
    async fn scores_are_averaged_per_option_with_the_spread_reported() {
        let mode = test_mode();
        // Reversed pass lists c, b, a: so a = 61, b = 72, c = 20 there.
        let mock = client_per_order(
            assessment(
                "weigh",
                &[80, 52, 20],
                &["a1", "b1", "c1"],
                &["Cost", "risk"],
            ),
            assessment(
                "causal",
                &[20, 72, 61],
                &["c2", "b2", "a2"],
                &["cost ", "speed"],
            ),
        );
        let out = run(&mock, &mode, &params("d", &["a", "b", "c"]), 50_000)
            .await
            .unwrap();
        assert_eq!((out.input_tokens, out.output_tokens), (180, 60));
        let out = out.result;
        let got: Vec<_> = out
            .assessments
            .iter()
            .map(|a| (a.score, a.spread, a.score_listed, a.score_reversed))
            .collect();
        assert_eq!(
            got,
            [(70.5, 19, 80, 61), (62.0, 20, 52, 72), (20.0, 0, 20, 20)]
        );
        assert_eq!(out.largest_spread, 20);
        assert_eq!(
            (out.recommended.as_str(), out.runner_up.as_str()),
            ("a", "b")
        );
        // Averaged gap 8.5 → 0.5 + 8.5 / 200.
        assert!((out.confidence - 0.5425).abs() < 1e-9);
        // b won the reversed pass, so its rationale there would argue for it;
        // the reason quotes the listed pass.
        assert_eq!(out.runner_up_reason, "scored 8.5 below a: b1");
        assert!(out.order_changed_winner);
        assert_eq!(out.assessments[0].rationale_reversed, "a2");
        assert_eq!(out.methodology, Methodology::Weigh);
        assert_eq!(out.methodology_reversed, Methodology::Causal);
        assert_eq!(out.deciding_factors, ["Cost", "risk", "speed"]);
    }

    /// When the reversed pass is the one that favored the winner, its
    /// rationale for the runner-up is the one quoted.
    #[tokio::test]
    async fn the_runner_up_reason_comes_from_the_order_that_favored_the_winner() {
        let mode = test_mode();
        let mock = client_per_order(
            assessment("weigh", &[50, 60], &["a1", "b1"], &["f"]),
            assessment("weigh", &[40, 90], &["b2", "a2"], &["f"]),
        );
        let out = run(&mock, &mode, &params("d", &["a", "b"]), 50_000)
            .await
            .unwrap()
            .result;
        assert_eq!(out.runner_up_reason, "scored 20 below a: b2");
        assert!(out.order_changed_winner);
    }

    /// A pure position effect (first place always gets the same bonus) cancels:
    /// the result is a tie, not a win for whichever option came first.
    #[tokio::test]
    async fn a_pure_position_effect_averages_out() {
        let mode = test_mode();
        let by_place = assessment("weigh", &[72, 52], &["first", "second"], &["f"]);
        let mock = client_per_order(by_place.clone(), by_place);
        let out = run(&mock, &mode, &params("d", &["a", "b"]), 50_000)
            .await
            .unwrap()
            .result;
        assert!((out.confidence - 0.5).abs() < f64::EPSILON);
        assert_eq!(out.largest_spread, 20);
        assert!(out.order_changed_winner);
    }

    /// A tie for the top in one order is not a changed winner.
    #[tokio::test]
    async fn a_tie_for_the_top_in_one_order_is_not_a_changed_winner() {
        let mode = test_mode();
        let mock = client_per_order(
            assessment("weigh", &[70, 70], &["a", "b"], &["f"]),
            assessment("weigh", &[40, 80], &["b", "a"], &["f"]),
        );
        let out = run(&mock, &mode, &params("d", &["a", "b"]), 50_000)
            .await
            .unwrap()
            .result;
        assert_eq!(out.recommended, "a");
        assert!(!out.order_changed_winner);
    }

    /// One failed order fails the call: the other's scores alone would carry
    /// the position effect. The successful pass was still billed.
    #[tokio::test]
    async fn one_failed_order_fails_the_call_with_both_passes_metered() {
        for fail_reversed in [false, true] {
            let mode = test_mode();
            let mut mock = MockModelClient::new();
            mock.expect_complete().returning(move |prompt, _| {
                let scores = if is_reversed(prompt) == fail_reversed {
                    [180, 40]
                } else {
                    [80, 40]
                };
                Ok(completion(assessment(
                    "weigh",
                    &scores,
                    &["a", "b"],
                    &["f"],
                )))
            });
            let err = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
                .await
                .unwrap_err();
            assert!(
                matches!(err.root(), AppError::ValidationFailure(_)),
                "{err}"
            );
            // Two attempts in the failing order, one in the other.
            assert_eq!(err.billed(), (270, 90));
        }
    }

    // ---- the fact lists --------------------------------------------------

    /// A list left out, one that is not an array and an entry that is not a
    /// string are read as empty: no retry and no error.
    #[tokio::test]
    async fn a_badly_filled_fact_list_causes_no_retry_and_no_error() {
        let mode = test_mode();
        let mut answer = assessment("weigh", &[80, 40], &["a", "b"], &["f"]);
        answer["relies_on_shown"] = json!("not a list");
        answer["slant"] = json!([7, "kept.", null]);
        answer["missing_facts"] = json!(null);
        // `client_returning` expects exactly one call per option order.
        let mock = client_returning(answer);
        let out = run(&mock, &mode, &params("d", &["x", "y"]), 50_000)
            .await
            .unwrap()
            .result;
        assert!(out.relies_on_asserted.is_empty() && out.relies_on_shown.is_empty());
        assert!(out.missing_facts.is_empty());
        assert_eq!(out.slant, ["kept."]);
    }

    // ---- missing options -------------------------------------------------

    fn merged(listed: &[&str], reversed: &[&str], options: &[&str]) -> Vec<String> {
        let owned = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        merge_missing(owned(listed), owned(reversed), &owned(options))
    }

    #[test]
    fn missing_options_are_taken_in_turn_listed_order_first() {
        assert_eq!(merged(&["a", "c"], &["b", "d"], &[]), ["a", "b", "c"]);
        // The longer list carries on alone once the other runs out.
        assert_eq!(merged(&["a"], &["b", "c"], &[]), ["a", "b", "c"]);
        assert_eq!(merged(&[], &["b", "c"], &[]), ["b", "c"]);
        assert!(merged(&[], &[], &["x"]).is_empty());
    }

    #[test]
    fn missing_options_are_trimmed_and_blanks_and_repeats_dropped() {
        assert_eq!(
            merged(&["  First. ", " ", "Second."], &["", "first."], &[]),
            ["First.", "Second."]
        );
    }

    /// A dropped entry does not use one of the three places.
    #[test]
    fn missing_options_equal_to_a_listed_option_are_dropped_before_the_cap() {
        assert_eq!(
            merged(
                &[" replays ", "a", "c"],
                &["ROBOT NOTES", "b", "d"],
                &["Replays", " robot notes "],
            ),
            ["a", "b", "c"]
        );
    }

    #[test]
    fn margin_to_confidence_map() {
        // Build assessments directly and exercise the confidence via assemble.
        let p = params("d", &["x", "y"]);
        let mk = |a: i64, b: i64| {
            let pass = DecidePass {
                methodology: Methodology::Weigh,
                option_scores: vec![a, b],
                option_rationales: vec!["a".into(), "b".into()],
                deciding_factors: vec!["f".into()],
                missing_options: Vec::new(),
                relies_on_asserted: Vec::new(),
                relies_on_shown: Vec::new(),
                slant: Vec::new(),
                missing_facts: Vec::new(),
            };
            assemble(&p, pass.clone(), pass).confidence
        };
        assert!((mk(50, 50) - 0.5).abs() < f64::EPSILON); // margin 0
        assert!((mk(75, 25) - 0.75).abs() < 1e-9); // margin 50
        assert!((mk(100, 0) - 1.0).abs() < f64::EPSILON); // margin 100
    }
    /// 038: the contract file and the derived schemas must agree.
    ///
    /// `decide` shipped without a contract, so for four of fifteen tools the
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
            "../../specs/013-decide-methodology/contracts/decide.tool.json"
        ))
        .unwrap();

        let input = serde_json::to_value(schemars::schema_for!(DecideParams)).unwrap();
        let props = |v: &Value| -> Vec<String> {
            v["properties"]
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(
            props(&contract["inputSchema"]),
            props(&input),
            "decide input properties drifted from the contract"
        );
        assert_eq!(
            contract["inputSchema"]["required"], input["required"],
            "decide required inputs drifted"
        );
        crate::schema::assert_constraints_agree(&contract["inputSchema"], &input, "decide");

        let output = serde_json::to_value(schemars::schema_for!(
            crate::server::outside::WithOutsideText<DecideResult>
        ))
        .unwrap();
        assert_eq!(
            props(&contract["outputSchema"]),
            props(&output),
            "decide output properties drifted from the contract"
        );
        crate::schema::assert_constraints_agree(
            &contract["outputSchema"],
            &output,
            "decide output",
        );
    }

    /// Callers repeatedly wrote the question under `question` (7 calls in
    /// the calling agents' session transcripts, each failing with "missing
    /// field `decision`" before the server could record it), so that name is
    /// read too. Sending both is still an error, not a silent choice; the
    /// parser's wording is pinned so a change to it is noticed.
    #[test]
    fn question_is_accepted_as_a_second_name_for_decision() {
        let params: DecideParams = serde_json::from_value(serde_json::json!({
            "question": "Which one?",
            "options": ["a", "b"],
        }))
        .unwrap();
        assert_eq!(params.decision, "Which one?");

        let both = serde_json::from_value::<DecideParams>(serde_json::json!({
            "decision": "Which one?",
            "question": "Which other?",
            "options": ["a", "b"],
        }));
        let err = both.unwrap_err().to_string();
        assert_eq!(err, "duplicate field `decision`");
    }

    // ---- 054: what the description says, and what must not move -----------

    /// The prompt as built for one fixed input, the same with the retry
    /// wording, and the schema the request carries.
    const PIN_PROMPT: &str = "You are an external decision aid. Someone must choose among the options below and is either stalling or about to pick on a gut feel. Assess the options explicitly and score them; you do not pick the winner — the server does, from your scores.\n\nRules:\n1. Choose the decision methodology that fits this decision's shape and report it in `methodology`: \"weigh\" (the decision turns on several named criteria), \"causal\" (it turns on what each option causes or prevents downstream), or \"probabilistic\" (it turns on uncertainty about which outcome obtains).\n2. In `deciding_factors`, name the factors/criteria/effects/likelihoods your methodology uses — the terms the decision actually turns on. Non-empty.\n3. Score every option from 0 to 100 on its overall standing under your methodology: `option_01_score` and `option_01_rationale` are for option 1 as listed, `option_02_score` and `option_02_rationale` for option 2, and so on for every option. A score is an integer in 0–100.\n4. Each `option_<NN>_rationale` is one self-contained sentence on why that option scored as it did, in the methodology's terms; NN is the option's number as two digits. In rationales and factors, refer to an option by its text, never by its number.\n5. Do not state a verdict, and do not name a single winner — only assess and score. The higher score is the better option.\n6. In `missing_options`, name at most three options that are not listed and that you believe could plausibly score higher than every listed option. Each is one self-contained sentence: the option, then why. Leave it empty when the listed options cover the sensible choices. It changes no score.\n7. In `relies_on_asserted` and `relies_on_shown`, copy word for word the statements in the decision, options or context that your scores depend on: a statement that, if wrong or left out, could put a different option on top. Put it in `relies_on_shown` only when the input itself gives a source, a number with where it came from, or an observation for it; otherwise put it in `relies_on_asserted`. At most three in each.\n8. In `slant`, name at most three ways the input pushes toward or against an option without showing why, such as an opinion stated as fact, a sweeping \"cannot\" or \"never\", reasons given for one option only, or loaded words. One sentence each, quoting the words.\n9. In `missing_facts`, name at most three facts the input does not give that could put a different option on top. One sentence each.\nRules 7 to 9 change no score. Leave a list empty when there is nothing to name; do not fill it for the sake of it.\n\nDecision:\nWhich database?\n\nOptions (score in this order):\n1. Postgres\n2. SQLite\n\nContext provided with the decision (may be empty):\nSingle user, local.\n";
    const PIN_PROMPT_RETRY: &str = "You are an external decision aid. Someone must choose among the options below and is either stalling or about to pick on a gut feel. Assess the options explicitly and score them; you do not pick the winner — the server does, from your scores.\n\nRules:\n1. Choose the decision methodology that fits this decision's shape and report it in `methodology`: \"weigh\" (the decision turns on several named criteria), \"causal\" (it turns on what each option causes or prevents downstream), or \"probabilistic\" (it turns on uncertainty about which outcome obtains).\n2. In `deciding_factors`, name the factors/criteria/effects/likelihoods your methodology uses — the terms the decision actually turns on. Non-empty.\n3. Score every option from 0 to 100 on its overall standing under your methodology: `option_01_score` and `option_01_rationale` are for option 1 as listed, `option_02_score` and `option_02_rationale` for option 2, and so on for every option. A score is an integer in 0–100.\n4. Each `option_<NN>_rationale` is one self-contained sentence on why that option scored as it did, in the methodology's terms; NN is the option's number as two digits. In rationales and factors, refer to an option by its text, never by its number.\n5. Do not state a verdict, and do not name a single winner — only assess and score. The higher score is the better option.\n6. In `missing_options`, name at most three options that are not listed and that you believe could plausibly score higher than every listed option. Each is one self-contained sentence: the option, then why. Leave it empty when the listed options cover the sensible choices. It changes no score.\n7. In `relies_on_asserted` and `relies_on_shown`, copy word for word the statements in the decision, options or context that your scores depend on: a statement that, if wrong or left out, could put a different option on top. Put it in `relies_on_shown` only when the input itself gives a source, a number with where it came from, or an observation for it; otherwise put it in `relies_on_asserted`. At most three in each.\n8. In `slant`, name at most three ways the input pushes toward or against an option without showing why, such as an opinion stated as fact, a sweeping \"cannot\" or \"never\", reasons given for one option only, or loaded words. One sentence each, quoting the words.\n9. In `missing_facts`, name at most three facts the input does not give that could put a different option on top. One sentence each.\nRules 7 to 9 change no score. Leave a list empty when there is nothing to name; do not fill it for the sake of it.\n\nDecision:\nWhich database?\n\nOptions (score in this order):\n1. Postgres\n2. SQLite\n\nContext provided with the decision (may be empty):\nSingle user, local.\n\nYOUR PREVIOUS ASSESSMENT WAS REJECTED for this exact reason: score 180 is outside the 0-100 range — a malformed assessment is a failed pass. Produce a corrected assessment — every score an integer 0-100, and non-empty deciding_factors.";
    const PIN_SCHEMA: &str = "{\"additionalProperties\":false,\"description\":\"What the single pass is grammar-constrained to produce: one named score and rationale field per option (056).\",\"properties\":{\"deciding_factors\":{\"description\":\"The factors/criteria/effects/likelihoods the methodology used.\",\"items\":{\"type\":\"string\"},\"type\":\"array\"},\"methodology\":{\"description\":\"The methodology the model applied.\",\"enum\":[\"weigh\",\"causal\",\"probabilistic\"],\"type\":\"string\"},\"missing_facts\":{\"description\":\"Facts not given that could put a different option on top.\",\"items\":{\"type\":\"string\"},\"type\":\"array\"},\"missing_options\":{\"description\":\"Unlisted options that could score higher than every listed one.\",\"items\":{\"type\":\"string\"},\"type\":\"array\"},\"option_01_rationale\":{\"description\":\"One sentence on why option 1 scored as it did.\",\"type\":\"string\"},\"option_01_score\":{\"description\":\"Score for option 1 (0–100).\",\"type\":\"integer\"},\"option_02_rationale\":{\"description\":\"One sentence on why option 2 scored as it did.\",\"type\":\"string\"},\"option_02_score\":{\"description\":\"Score for option 2 (0–100).\",\"type\":\"integer\"},\"relies_on_asserted\":{\"description\":\"Statements from the input that the scores depend on and it does not show to be true.\",\"items\":{\"type\":\"string\"},\"type\":\"array\"},\"relies_on_shown\":{\"description\":\"Statements from the input that the scores depend on and it gives a source, number or observation for.\",\"items\":{\"type\":\"string\"},\"type\":\"array\"},\"slant\":{\"description\":\"Ways the input pushes toward or against an option without showing why.\",\"items\":{\"type\":\"string\"},\"type\":\"array\"}},\"required\":[\"deciding_factors\",\"methodology\",\"missing_facts\",\"missing_options\",\"option_01_rationale\",\"option_01_score\",\"option_02_rationale\",\"option_02_score\",\"relies_on_asserted\",\"relies_on_shown\",\"slant\"],\"type\":\"object\"}";

    /// 054 changes words callers read, never what the model is sent. Nothing
    /// pinned the prompt text before (the existing prompt test only counts
    /// placeholders), and the retry wording lives outside the template, so
    /// all three are held here as literals.
    #[test]
    fn the_prompt_the_model_sees_is_unchanged_by_054() {
        let mode = test_mode();
        let mut p = params("Which database?", &["Postgres", "SQLite"]);
        p.context = Some("Single user, local.".to_string());
        // Re-taken when both option orders came to be scored: rule 4 now keeps
        // option numbers, which differ between the orders, out of the answer.
        // Re-taken again for rule 6 and the `missing_options` field, and for
        // rules 7 to 9 and the four fact lists.
        // 056: the pins were re-taken for the per-option prompt and format; the
        // retry pin now carries a score violation (arity can no longer occur).
        let violation =
            "score 180 is outside the 0-100 range — a malformed assessment is a failed pass";
        assert_eq!(
            (
                build_prompt(mode.prompt_template, &p, OptionOrder::Listed, None),
                build_prompt(
                    mode.prompt_template,
                    &p,
                    OptionOrder::Listed,
                    Some(violation)
                ),
                serde_json::to_string(&mode.sanitized_schema).unwrap(),
            ),
            (
                PIN_PROMPT.to_string(),
                PIN_PROMPT_RETRY.to_string(),
                PIN_SCHEMA.to_string(),
            )
        );
    }

    /// The description must say what was measured and must not claim the
    /// confidence is tuned to reliability. Every problem is collected, so one
    /// run shows all of them.
    #[test]
    fn decide_description_states_what_was_measured() {
        let required = [
            "Every option is scored twice, once with the options as listed and once reversed; its score is the average, and its spread is the difference in points.",
            "`order_changed_winner` is true when the recommended option was not on top in both orders.",
            "Confidence restates the top-two gap between the averages (0.5 + gap / 200) and does not include the spread.",
            "A small spread is not proof: an identical call can still give different scores and a different winner (seen between single passes on one input, with leads of 38 points one way and 33 the other), and the winner has changed when one sentence of context was removed.",
            "Report the lead and the spread in points alongside the recommendation, and say when the lead is small or the order changed the winner.",
            "`missing_options` names unlisted options that might beat every listed one; report it with the recommendation and, if one matters, call again with it listed.",
        ];
        let mut problems = Vec::new();
        for sentence in required {
            let found = DECIDE_DESCRIPTION.matches(sentence).count();
            if found != 1 {
                problems.push(format!("found {found} times, expected once: {sentence}"));
            }
        }
        if DECIDE_DESCRIPTION.to_lowercase().contains("calibrat") {
            problems.push("contains the forbidden word stem".to_string());
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// The confidence field's description is what callers read beside the
    /// number. The contract test compares names and constraints only, so the
    /// text is held here: first to the specified wording, then to the
    /// contract file.
    #[test]
    fn decide_description_of_confidence_matches_the_contract() {
        let expected = "The top-two gap between the averaged scores rescaled to [0.5, 1.0] (0.5 + gap / 200). The spread is not included, and an identical call can score differently.";
        let derived = serde_json::to_value(schemars::schema_for!(DecideResult)).unwrap();
        let derived = derived["properties"]["confidence"]["description"]
            .as_str()
            .unwrap()
            .to_string();
        let contract: Value = serde_json::from_str(include_str!(
            "../../specs/013-decide-methodology/contracts/decide.tool.json"
        ))
        .unwrap();
        let contract = contract["outputSchema"]["properties"]["confidence"]["description"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(derived, expected, "the derived schema's description");
        assert_eq!(derived, contract, "the contract file's description");
    }
}

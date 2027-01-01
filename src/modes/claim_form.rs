//! How `verify`'s claim was worded, and what is left of a refuted absolute.
//!
//! A verdict reads the same for a claim that could hardly fail as for a sharp
//! one. A form call beside the passes says which it was, and a refuted
//! absolute gets a second call that proposes a narrower claim. Both are
//! advice: they never change the verdict, and their failure never fails
//! `verify`. Only the `verify` tool makes them; [`verify::run`] does not.

use crate::error::AppError;
use crate::modes::verify::{self, VerdictKind, VerifyParams, VerifyRun};
use crate::modes::{same_point, CorrectiveMode, ModeRegistry};
use crate::schema::validate;
use crate::traits::client::ModelClient;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::future::Future;
use std::time::Duration;
use tokio::time::{timeout, Instant};

/// Registry id of the form call. Not a tool.
pub const CLAIM_FORM_ID: &str = "claim_form";

/// Registry id of the narrowing call. Not a tool.
pub const CLAIM_NARROW_ID: &str = "claim_narrow";

/// Neither call is waited for past this, counted from the start of `verify`.
const CALL_BUDGET: Duration = Duration::from_secs(50);
/// The longest either call is waited for once the verdict is ready.
const MAX_WAIT: Duration = Duration::from_secs(20);
/// With less than this left, no further call is made.
pub(super) const MIN_TO_CALL: Duration = Duration::from_secs(5);

/// The form call gets the claim and context only.
const FORM_PROMPT: &str = "\
You check how a claim is worded. You are given the claim and its context. Judge the wording only, not whether the claim is true. You know nothing about who made it or what they prefer.

claim_form is one of:
- absolute: it asserts a guarantee or a rule with no exception, including a promise about every outcome, so one counterexample is enough.
- testable: not absolute, and the claim or its context says what would be observed: an outcome, quantity or fact that evidence could show to be otherwise.
- cannot_fail: nothing in the claim or context says what would be observed, so someone would have to choose what to measure before any evidence could count against it.

A word of praise or blame on its own is not an observation. Do not supply a measure of your own: if the claim and context name none, do not assume one. This applies to a guarantee too: if what is guaranteed is only praise or blame, it is cannot_fail. A cautiously worded sentence that says what would be observed is testable.

A term with an established technical meaning, such as a sound statistical test or a thread-safe function, names what would be observed.

A claim that only says something among open-ended possibilities could or might help (some layout could improve the bot) is cannot_fail unless it says which possibilities, how many, or by when: no number of failed tries counts against it. This holds even when it names what would be observed.

reason: one sentence.

Claim:
<<claim>>

Context (may be empty):
<<context>>
";

const NARROW_PROMPT: &str = r#"A claim stated as an absolute was checked and refuted. You are given the claim, its context and the findings. Propose a narrower claim worth testing next.

claim_to_test:
- It may only limit the original claim to cases or conditions named in the claim, context or findings.
- It asserts nothing new: no results, observations or measurements, and nothing about what has been tested.
- It is not a guarantee or a rule without exceptions. Limiting the cases is not enough: where the claim says something holds every time, say that it holds in most of those cases, or more often than not. Do not weaken it to "can" or "may".
- It must say what would be observed, so that evidence could show it false, and it must not be true by definition.
- Give null when the findings show the idea itself is wrong, or when no such narrower claim exists.

claim_to_test_form is the form of your claim_to_test as you wrote it:
- absolute: it asserts a guarantee or a rule with no exception, so one counterexample is enough.
- testable: not absolute, and it says what would be observed.
- cannot_fail: it does not say what would be observed.
When claim_to_test is null, give testable.

Claim:
<<claim>>

Context (may be empty):
<<context>>

Findings:
<<findings>>
"#;

const CANNOT_FAIL: &str = "Nothing in the claim or its context says what would be observed, so \
    this verdict says little.";
const CANNOT_FAIL_REFUTED: &str = "Nothing in the claim or its context says what would be \
    observed, so the refutation rests on a measure the passes supplied: read the findings for what \
    they measured.";
const NARROWED: &str = "The claim is stated as an absolute, so the refutation may concern only \
    the guarantee, not the idea behind it. claim_to_test is a narrower claim worth testing next; \
    it is a proposal and has not been verified.";
const NOT_NARROWED: &str = "The claim is stated as an absolute, and no narrower claim is \
    offered: do not read the refutation as being about the wording alone.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
enum ClaimForm {
    Testable,
    Absolute,
    CannotFail,
}

impl ClaimForm {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Testable => "testable",
            Self::Absolute => "absolute",
            Self::CannotFail => "cannot_fail",
        }
    }
}

/// The form call's constrained output (flat + closed).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct FormOut {
    claim_form: ClaimForm,
    reason: String,
}

/// The narrowing call's constrained output (flat + closed).
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct NarrowOut {
    claim_to_test: Option<String>,
    /// The same model's label of its own proposal. Declared second, so the
    /// proposal is written before it is classified.
    claim_to_test_form: ClaimForm,
}

/// A call's answer and the tokens it was billed, also when it failed.
type Reply<T> = (Result<T, AppError>, (u64, u64));

/// Register both calls (boot-time; enforces flat+closed).
///
/// # Errors
///
/// Propagates the registry's schema-invariant failure.
pub fn register(registry: &mut ModeRegistry) -> Result<(), AppError> {
    let schema = |derived| {
        serde_json::to_value::<schemars::Schema>(derived)
            .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))
    };
    registry.register(
        CLAIM_FORM_ID,
        "Says how the claim given to verify is worded. Not a tool.",
        FORM_PROMPT,
        schema(schemars::schema_for!(FormOut))?,
        1,
    )?;
    registry.register(
        CLAIM_NARROW_ID,
        "Proposes a narrower claim for a refuted absolute. Not a tool.",
        NARROW_PROMPT,
        schema(schemars::schema_for!(NarrowOut))?,
        1,
    )
}

/// [`verify::run`], with the claim's wording checked beside it and findings
/// that repeat one another listed once ([`same_point`]).
///
/// # Errors
///
/// Exactly those of [`verify::run`]: no added call can fail the run.
pub async fn run(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    form_mode: &CorrectiveMode,
    narrow_mode: &CorrectiveMode,
    repeats_mode: &CorrectiveMode,
    params: &VerifyParams,
    max_claim_chars: usize,
) -> Result<VerifyRun, AppError> {
    // Refused input must reach no model, so it is checked here, before the
    // form call can start.
    verify::check_input(params, max_claim_chars)?;
    super::resolve_passes(params.passes, mode.ensemble_k)?;
    let passes = verify::run(client, mode, params, max_claim_chars);
    check_beside(client, form_mode, narrow_mode, repeats_mode, params, passes).await
}

/// Run `passes` with the form call beside them, then apply the rules.
async fn check_beside<P>(
    client: &dyn ModelClient,
    form_mode: &CorrectiveMode,
    narrow_mode: &CorrectiveMode,
    repeats_mode: &CorrectiveMode,
    params: &VerifyParams,
    passes: P,
) -> Result<VerifyRun, AppError>
where
    P: Future<Output = Result<VerifyRun, AppError>> + Send,
{
    let started = Instant::now();
    let context = params.context.as_deref().unwrap_or("");
    let prompt = fill(form_mode.prompt_template, &params.claim, context);
    let form = ask::<FormOut>(client, form_mode, &prompt);
    tokio::pin!(form, passes);

    let mut early = None;
    let verdict = loop {
        tokio::select! {
            // The passes are polled first, so they are first in line where
            // the client limits how many calls run at once.
            biased;
            verdict = &mut passes => break verdict,
            reply = &mut form, if early.is_none() => early = Some(reply),
        }
    };
    // Failed passes drop a form call that is still running.
    let mut run = verdict.map_err(|error| {
        let (input, output) = early.as_ref().map_or((0, 0), |(_, tokens)| *tokens);
        error.metered(input, output)
    })?;
    // The comparison runs beside the rest of the wording check, so that
    // neither is waited for after the other.
    let by_pass = std::mem::take(&mut run.pass_findings);
    let findings = run.verdict.findings.clone();
    let repeats = same_point::drop_from_findings(
        client,
        repeats_mode,
        &params.claim,
        findings,
        &by_pass,
        started,
    );
    let wording = add_wording(client, narrow_mode, params, &mut run, early, form, started);
    let (compared, ()) = futures::future::join(repeats, wording).await;
    bill(&mut run, compared.tokens);
    run.verdict.findings = compared.kept;
    run.verdict.repeats_left_out = compared.left_out;
    run.verdict.repeats_skipped = compared.skipped;
    Ok(run)
}

/// Wait for the form call, narrow a refuted absolute, and write the wording
/// fields. `early` is the form call's reply if it beat the passes.
async fn add_wording<F>(
    client: &dyn ModelClient,
    narrow_mode: &CorrectiveMode,
    params: &VerifyParams,
    run: &mut VerifyRun,
    mut early: Option<Reply<FormOut>>,
    form_call: F,
    started: Instant,
) where
    F: Future<Output = Reply<FormOut>> + Send,
{
    // `timeout` polls the call before the clock, so a finished answer is
    // used even when no time is left.
    if early.is_none() {
        early = timeout(time_left(started), form_call).await.ok();
    }

    let Some((answer, tokens)) = early else {
        skip(run, "form check: no answer in time".to_string());
        return;
    };
    bill(run, tokens);
    let form = match answer {
        Ok(form) => form,
        Err(error) => {
            skip(run, format!("form check failed: {error}"));
            return;
        }
    };

    let refuted = run.verdict.verdict == VerdictKind::Refuted;
    let mut narrower = None;
    if narrows(form.claim_form, refuted) {
        let wait = time_left(started);
        if wait < MIN_TO_CALL {
            skip(
                run,
                "narrowing call not made: under 5 s of the call's 50 s was left".to_string(),
            );
        } else {
            let prompt = narrow_prompt(narrow_mode, params, &run.verdict.findings);
            let call = ask::<NarrowOut>(client, narrow_mode, &prompt);
            match timeout(wait, call).await {
                Err(_) => skip(run, "narrowing call: no answer in time".to_string()),
                Ok((answer, tokens)) => {
                    bill(run, tokens);
                    match answer {
                        Ok(out) => narrower = offered(out, &params.claim),
                        Err(error) => skip(run, format!("narrowing call failed: {error}")),
                    }
                }
            }
        }
    }

    run.verdict.claim_form = Some(form.claim_form.as_str().to_string());
    run.verdict.caution = caution(form.claim_form, refuted, &form.reason, narrower.is_some());
    run.verdict.claim_to_test = narrower;
}

/// How long a call may still be waited for.
pub(super) fn time_left(started: Instant) -> Duration {
    CALL_BUDGET.saturating_sub(started.elapsed()).min(MAX_WAIT)
}

/// Only a refuted absolute is narrowed.
fn narrows(form: ClaimForm, refuted: bool) -> bool {
    refuted && form == ClaimForm::Absolute
}

/// The sentence the server writes, if there is anything to warn about.
fn caution(form: ClaimForm, refuted: bool, reason: &str, narrowed: bool) -> Option<String> {
    match form {
        ClaimForm::CannotFail => {
            let sentence = if refuted {
                CANNOT_FAIL_REFUTED
            } else {
                CANNOT_FAIL
            };
            let reason = reason.trim();
            Some(if reason.is_empty() {
                sentence.to_string()
            } else {
                format!("{sentence} The form check's reason: {reason}")
            })
        }
        ClaimForm::Absolute if refuted => {
            Some(if narrowed { NARROWED } else { NOT_NARROWED }.to_string())
        }
        ClaimForm::Absolute | ClaimForm::Testable => None,
    }
}

/// The proposal to offer: a real one that its author labelled `testable`.
fn offered(out: NarrowOut, claim: &str) -> Option<String> {
    let proposal = real_narrower(out.claim_to_test, claim)?;
    if out.claim_to_test_form == ClaimForm::Testable {
        Some(proposal)
    } else {
        let form = out.claim_to_test_form.as_str();
        tracing::debug!(form, "narrower claim dropped: it is not testable");
        None
    }
}

/// A proposal that is blank or only repeats the claim counts as none.
fn real_narrower(proposal: Option<String>, claim: &str) -> Option<String> {
    let claim = claim.trim().to_lowercase();
    proposal
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty() && text.to_lowercase() != claim)
}

fn fill(template: &str, claim: &str, context: &str) -> String {
    template
        .replace("<<claim>>", claim)
        .replace("<<context>>", context)
}

fn narrow_prompt(mode: &CorrectiveMode, params: &VerifyParams, findings: &[String]) -> String {
    let listed = findings
        .iter()
        .map(|f| format!("- {}", f.split_whitespace().collect::<Vec<_>>().join(" ")))
        .collect::<Vec<_>>()
        .join("\n");
    fill(
        &mode.prompt_template.replace("<<findings>>", &listed),
        &params.claim,
        params.context.as_deref().unwrap_or(""),
    )
}

/// One constrained call: completion, local validation, typed answer.
async fn ask<T: DeserializeOwned + Send>(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    prompt: &str,
) -> Reply<T> {
    let completion = match client.complete(prompt, &mode.sanitized_schema).await {
        Ok(completion) => completion,
        Err(error) => {
            let tokens = error.billed();
            return (Err(error), tokens);
        }
    };
    let tokens = (completion.input_tokens, completion.output_tokens);
    let answer = validate(&mode.output_schema, &completion.value).and_then(|()| {
        serde_json::from_value(completion.value)
            .map_err(|e| AppError::ValidationFailure(format!("{} shape: {e}", mode.id)))
    });
    (answer, tokens)
}

/// Say on the result which part did not run or gave no answer.
fn skip(run: &mut VerifyRun, why: String) {
    tracing::warn!(reason = %why, "verify's claim wording check is incomplete");
    run.verdict.claim_check_skipped = Some(why);
}

fn bill(run: &mut VerifyRun, (input, output): (u64, u64)) {
    run.input_tokens = run.input_tokens.saturating_add(input);
    run.output_tokens = run.output_tokens.saturating_add(output);
}

#[cfg(test)]
mod tests;

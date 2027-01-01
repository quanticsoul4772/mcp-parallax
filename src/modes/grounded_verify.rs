//! The Source-Grounded Verify corrective (008).
//!
//! `verify` with machine-assembled evidence: the caller names source locators,
//! the server reads the verbatim text ([`crate::grounded::assemble`]), and the
//! same stance-blind ensemble as `verify` judges that evidence. The caller
//! cannot paraphrase or smuggle a conclusion into the evidence — it is pulled
//! from disk, never authored by the model. Aggregation is shared with `verify`
//! ([`crate::modes::verify::aggregate_core`]); only the assembly stage, the
//! `missing_evidence` and `not_checked` fields, and the manifest are new.

use crate::error::AppError;
use crate::grounded::assemble::{assemble, RawUnit};
use crate::grounded::{AssemblyLimits, ManifestEntry, SourceLocator};
use crate::modes::grounded_compute::{agreed_spec, settle};
use crate::modes::verify::{aggregate_core, VerdictKind};
use crate::modes::{same_point, CorrectiveMode, ModeRegistry};
use crate::schema::validate;
use crate::traits::client::ModelClient;
use crate::traits::source::SourceReader;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::time::Instant;

/// The most `not_checked` entries a result lists.
const MAX_NOT_CHECKED: usize = 5;

/// Injected dependencies for the grounded-verify tool — present only when
/// `GROUNDED_VERIFY_ROOT` is configured (008 FR-001).
pub struct GroundedDeps {
    /// The model client for the stance-blind passes.
    pub model_client: Arc<dyn ModelClient>,
    /// The root-confined source reader.
    pub reader: Arc<dyn SourceReader>,
    /// The registered grounded-verify mode.
    pub mode: CorrectiveMode,
    /// The registered call that finds repeated findings.
    pub repeats_mode: CorrectiveMode,
    /// Byte/locator ceilings.
    pub limits: AssemblyLimits,
    /// Claim length bound (`INPUT_MAX_CHARS`).
    pub max_claim_chars: usize,
}

impl GroundedDeps {
    /// Run grounded-verify with these dependencies.
    ///
    /// # Errors
    ///
    /// See [`run`].
    /// Evaluate against the client the server selected for this call (028).
    ///
    /// The deps struct binds its client at startup, so a per-call effort has
    /// nowhere to land without this. Non-optional: every production path
    /// supplies one, and a `None` arm nothing takes would be a branch only
    /// tests exercise.
    ///
    /// # Errors
    ///
    /// Returns [`AppError`] when evidence assembly or the verification passes
    /// fail — the same classes [`Self::evaluate`] returns.
    pub async fn evaluate_with(
        &self,
        params: &GroundedVerifyParams,
        client: &dyn ModelClient,
    ) -> Result<GroundedRun, AppError> {
        let started = Instant::now();
        let mut run = run(
            client,
            self.reader.as_ref(),
            &self.mode,
            params,
            self.limits,
            self.max_claim_chars,
        )
        .await?;
        // An engine-settled result has one server-written finding.
        if run.verdict.executed_form.is_none() {
            let compared = same_point::drop_from_findings(
                client,
                &self.repeats_mode,
                &params.claim,
                std::mem::take(&mut run.verdict.findings),
                &run.pass_findings,
                started,
            )
            .await;
            run.verdict.findings = compared.kept;
            run.verdict.repeats_left_out = compared.left_out;
            run.verdict.repeats_skipped = compared.skipped;
            run.input_tokens = run.input_tokens.saturating_add(compared.tokens.0);
            run.output_tokens = run.output_tokens.saturating_add(compared.tokens.1);
        }
        Ok(run)
    }
}

/// Tool id as exposed over MCP.
pub const GROUNDED_VERIFY_ID: &str = "grounded_verify";

/// The MCP tool description — the routing text.
pub const GROUNDED_VERIFY_DESCRIPTION: &str = "Verify a claim against verbatim source you name. \
    You give a claim and a set of source locators (file paths or file/line ranges within the \
    configured root); the server reads that exact text and runs independent stance-blind passes \
    over it - you cannot paraphrase or bias the evidence. Returns a verdict (supported/refuted), \
    findings citing the source, a confidence from cross-pass agreement, an evidence manifest of \
    exactly what was read, and a completeness signal naming any evidence you did not provide. \
    Locators resolve inside one configured source root: give a path relative to it or an \
    absolute path inside it (globs are always relative); an error names the root. Files whose \
    names mark them as secrets (for example .env, key files and credential files) are refused. \
    An exact path to one fails the call. A glob leaves them out, lists them under refused and \
    sets evidence_reduced; if every match is refused the call fails. A supported verdict lists \
    not_checked, what it did not establish: report it with the verdict. Findings that make one \
    point in other words are listed once; repeats_left_out holds the dropped ones, and \
    repeats_skipped says why they were not compared. Use when a claim must be \
    checked against source you should not be trusted to summarize.";

/// The verifier prompt. Placeholders exist for the claim and the assembled
/// evidence ONLY — no slot for caller stance or conversation (blindness is
/// structural). `missing_evidence` surfaces omissions rather than refusing.
const PROMPT_TEMPLATE: &str = "You are an independent verifier. Judge the claim below strictly \
    against the SOURCE EVIDENCE provided - verbatim excerpts from named files. You know nothing \
    about who made the claim or how confident they are.\n\
    \n\
    Rules:\n\
    1. Judge ONLY against the evidence shown. If the evidence supports the claim under its \
    strongest reading, support it; if it contradicts the claim, refute it.\n\
    2. Every finding in a refutation must name the specific contradiction and point to the file \
    (and lines) in the evidence. Vague doubt is not a finding.\n\
    3. In `missing_evidence`, name any source you would need to judge the claim fully that is NOT \
    present in the evidence (for example, \"the definition of the function under test\"). Leave it \
    empty when the evidence is sufficient. Do not refuse for missing evidence - judge on what is \
    present and list what is missing.\n\
    4. Set `needs_computation` to true ONLY when the claim's truth hinges on an exact computation \
    over the source that you cannot perform reliably by reading - a precise line count, a count of \
    matches, a byte/size measure, or a numeric comparison that depends on such a count. In that \
    case a deterministic engine, not a reader's estimate, must decide it. Set it false for ordinary \
    judgment claims about what the source says or does.\n\
    5. When (and only when) you set `needs_computation`, also describe the computation so the engine \
    can run it: set `compute_property` to one of \"lines\", \"bytes\", or \"matches\"; \
    `compute_match_literal` to the exact string to count (only for \"matches\", else null); \
    `compute_operator` to one of \">\", \">=\", \"<\", \"<=\", \"==\", \"!=\"; and \
    `compute_threshold` to the integer the claim compares against. If the claim's computable part \
    is none of line/byte/match counts, leave these null - the server will route it onward. Never \
    state the counted value or the final verdict yourself; only name what to count and the bound.\n\
    6. When you set `needs_computation`, set `verdict` to \"supported\" and leave `findings` empty - \
    your verdict is not used for a computed claim; the engine decides. Do NOT add a refutation \
    finding for a computable claim.\n\
    7. Findings and missing_evidence entries are self-contained single sentences.\n\
    8. In `not_checked`, name at most three things the claim could be read to cover that your \
    judgement did not establish from the evidence, for example what happens when two stated \
    behaviours apply at the same time and one may override the other, an input or state the claim \
    does not mention, or something only running the code would show. Each is one self-contained \
    sentence. Leave it empty only when the claim is a single narrow fact that the evidence settles \
    completely. `not_checked` does not change your verdict.\n\
    \n\
    Claim to verify:\n<<claim>>\n\
    \n\
    Source evidence (verbatim):\n<<evidence>>\n";

/// Tool input: the claim plus the locators to read.
#[derive(Debug, Clone, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct GroundedVerifyParams {
    /// The claim to verify, stated neutrally — the only caller prose the passes
    /// ever see.
    pub claim: String,
    /// Source locators to read verbatim as the evidence (non-empty).
    pub locators: Vec<SourceLocator>,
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
    /// authorise. Omit to use the configured count. Confidence is derived from
    /// cross-pass agreement, so fewer passes means a narrower basis; the
    /// result reports the count it actually used.
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub passes: Option<u8>,
}

/// What each pass is grammar-constrained to produce.
///
/// Verify's `PassVerdict` plus `missing_evidence`, `not_checked` and the compute
/// fields. Flat and closed (Constitution II): every property is a scalar or an
/// array of scalars.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GroundedPass {
    /// supported | refuted.
    pub verdict: VerdictKind,
    /// Specific findings; non-empty when refuting (validator-enforced).
    pub findings: Vec<String>,
    /// Source classes the pass would need but was not given; empty when the
    /// evidence suffices. Advisory completeness signal (008) — it does **not**
    /// trigger abstention.
    pub missing_evidence: Vec<String>,
    /// What the claim could be read to cover that this pass's judgement did not
    /// establish; empty only for a narrow fact the evidence settles completely.
    /// Does not change the verdict.
    pub not_checked: Vec<String>,
    /// Set when the claim's truth is a computable property of the source the
    /// pass cannot settle by reading (a precise count/measure/comparison). The
    /// **only** abstain trigger (010, FR-005/FR-006): a majority routes the
    /// claim to the deterministic `check` layer instead of judging it.
    pub needs_computation: bool,
    /// What to count (011): `"lines"` | `"bytes"` | `"matches"`, else null.
    /// A **nullable string**, not an enum — `Option<enum>` would emit `anyOf`,
    /// which the flat-schema gate rejects; the closed set is server-validated.
    pub compute_property: Option<String>,
    /// The literal to count, for `compute_property == "matches"` (011); null otherwise.
    pub compute_match_literal: Option<String>,
    /// The comparison the claim asserts (011): `">"` | `">="` | `"<"` | `"<="`
    /// | `"=="` | `"!="`, else null. Nullable string, server-validated (see above).
    pub compute_operator: Option<String>,
    /// The numeric bound the claim compares against (011); null otherwise.
    pub compute_threshold: Option<i64>,
}

/// The server-assembled output verdict (010).
///
/// Distinct from the per-pass [`VerdictKind`] (shared with `verify`): a
/// non-decision is a first-class outcome here, and keeping `Inconclusive` out of
/// the shared per-pass enum is what lets `verify` stay unchanged (FR-009).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub enum GroundedVerdictKind {
    /// The evidence supports the claim under its strongest reading.
    Supported,
    /// The evidence contradicts the claim with a named concrete error.
    Refuted,
    /// The passes self-report (`needs_computation`) that the decisive fact is a
    /// computation they cannot perform — route to `check`.
    Inconclusive,
}

impl From<VerdictKind> for GroundedVerdictKind {
    fn from(v: VerdictKind) -> Self {
        match v {
            VerdictKind::Supported => Self::Supported,
            VerdictKind::Refuted => Self::Refuted,
        }
    }
}

/// The aggregated tool output (data-model.md). `confidence` and `manifest` are
/// server-assembled — never model self-report (FR-012).
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct GroundedVerdict {
    /// Majority verdict across passes; ties resolve to refuted; or
    /// `inconclusive` when a majority of passes set `needs_computation`.
    pub verdict: GroundedVerdictKind,
    /// Deduplicated findings from the majority-side passes.
    pub findings: Vec<String>,
    /// Agreement ratio (majority count / passes completed).
    pub confidence: f64,
    /// Number of verification passes that completed.
    pub passes: u32,
    /// Union of the passes' `missing_evidence` — empty when nothing material
    /// was omitted. Advisory only; never forces `inconclusive`.
    pub missing_evidence: Vec<String>,
    /// What a `supported` verdict did not establish, from the supporting
    /// passes; at most 5. Empty for any other verdict and for an engine-settled
    /// one. Report it with the verdict.
    pub not_checked: Vec<String>,
    /// The audit manifest of exactly what was read.
    pub manifest: Vec<ManifestEntry>,
    /// Why the verdict is `inconclusive` (route-to-`check`); absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The comparison the engine decided (e.g. `1224 > 1000`), present only on a
    /// settled compute verdict (011); absent on judgment and abstain paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_form: Option<String>,
    /// The engine's raw result text for a settled compute verdict (011); absent
    /// otherwise. Mirrors `check`'s auditable output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_result: Option<String>,
    /// Paths, from the root, that a glob matched but the name rules refuse
    /// as likely secrets (055): never read; sorted; at most 50.
    pub refused: Vec<String>,
    /// How many distinct files a glob left out as likely secrets (055).
    pub refused_count: u32,
    /// True exactly when `refused_count` is above zero: the verdict covers
    /// only the files that were read (055). `confidence` is unchanged by it.
    pub evidence_reduced: bool,
    /// Empty, or a server-written notice that files were left out (055).
    pub evidence_note: String,
    /// Findings dropped because they made the same point as one that is
    /// listed; omitted when none were.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repeats_left_out: Vec<String>,
    /// Why findings were to be compared for such repeats and were not, so all
    /// are listed; omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeats_skipped: Option<String>,
}

/// One grounded-verify run: the verdict plus summed usage for the record.
#[derive(Debug)]
pub struct GroundedRun {
    /// The aggregated verdict, manifest, and completeness signal.
    pub verdict: GroundedVerdict,
    /// Input tokens summed across completed passes.
    pub input_tokens: u64,
    /// Output tokens summed across completed passes.
    pub output_tokens: u64,
    /// The findings each majority-side pass wrote, one list per pass.
    pub(crate) pass_findings: Vec<Vec<String>>,
}

/// Register the grounded-verify mode (boot-time; enforces flat+closed).
///
/// # Errors
///
/// Propagates the registry's schema-invariant failure.
pub fn register(registry: &mut ModeRegistry, ensemble_k: u8) -> Result<(), AppError> {
    let schema = serde_json::to_value(schemars::schema_for!(GroundedPass))
        .map_err(|e| AppError::ValidationFailure(format!("schema serialization: {e}")))?;
    registry.register(
        GROUNDED_VERIFY_ID,
        GROUNDED_VERIFY_DESCRIPTION,
        PROMPT_TEMPLATE,
        schema,
        ensemble_k,
    )
}

/// Build the per-pass prompt. Claim and assembled evidence are the only dynamic
/// content.
fn build_prompt(template: &str, claim: &str, evidence: &str) -> String {
    template
        .replace("<<claim>>", claim)
        .replace("<<evidence>>", evidence)
}

/// Reject an empty/oversize claim before any read or model call.
fn check_claim(claim: &str, max_claim_chars: usize) -> Result<(), AppError> {
    if claim.trim().is_empty() {
        return Err(AppError::InvalidInput(
            "claim is empty or whitespace-only".to_string(),
        ));
    }
    let len = claim.chars().count();
    if len > max_claim_chars {
        return Err(AppError::InvalidInput(format!(
            "claim is {len} characters; the configured maximum is {max_claim_chars} \
             (INPUT_MAX_CHARS); it was not trimmed"
        )));
    }
    Ok(())
}

/// Run one grounded-verify invocation: validate, assemble evidence
/// all-or-nothing, k stance-blind passes, aggregate.
///
/// Since 055 a file whose name marks it as a likely secret is refused, and a
/// glob's refused matches are the one exception to all-or-nothing.
///
/// # Errors
///
/// `InvalidInput` for a bad claim or any unresolvable locator (before any model
/// call); otherwise the dominant failure class when fewer than quorum passes
/// complete.
pub async fn run(
    client: &dyn ModelClient,
    reader: &dyn SourceReader,
    mode: &CorrectiveMode,
    params: &GroundedVerifyParams,
    limits: AssemblyLimits,
    max_claim_chars: usize,
) -> Result<GroundedRun, AppError> {
    check_claim(&params.claim, max_claim_chars)?;
    // 028: resolved before any evidence is read, so a rejected count costs
    // nothing — the ceiling is a caller-input rule, not a runtime failure.
    let k = crate::modes::resolve_passes(params.passes, mode.ensemble_k)?;
    let assembled = assemble(reader, &params.locators, limits)?;
    let prompt = build_prompt(mode.prompt_template, &params.claim, &assembled.text);

    let passes = futures::future::join_all((0..k).map(|_| one_pass(client, mode, &prompt))).await;
    let not_checked = supported_not_checked(&passes);

    let mut run = aggregate(
        passes,
        k,
        assembled.manifest,
        &assembled.units,
        &assembled.refused,
    )?;
    // Only a `supported` the passes judged: an engine-settled one carries the
    // executed form.
    if run.verdict.verdict == GroundedVerdictKind::Supported && run.verdict.executed_form.is_none()
    {
        run.verdict.not_checked = not_checked;
    }
    Ok(run)
}

/// The supporting passes' `not_checked`, merged: each pass's first entry, then
/// each one's second, and so on; trimmed, blanks and case-insensitive repeats
/// dropped, at most [`MAX_NOT_CHECKED`].
fn supported_not_checked(passes: &[Result<(GroundedPass, u64, u64), AppError>]) -> Vec<String> {
    let lists: Vec<&[String]> = passes
        .iter()
        .filter_map(|p| p.as_ref().ok())
        .filter(|(pass, _, _)| pass.verdict == VerdictKind::Supported)
        .map(|(pass, _, _)| pass.not_checked.as_slice())
        .collect();
    let longest = lists
        .iter()
        .copied()
        .map(<[String]>::len)
        .max()
        .unwrap_or(0);
    let mut seen = HashSet::new();
    (0..longest)
        .flat_map(|i| lists.iter().filter_map(move |list| list.get(i)))
        .map(String::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty() && seen.insert(item.to_lowercase()))
        .take(MAX_NOT_CHECKED)
        .map(str::to_string)
        .collect()
}

/// One blind pass: constrained completion → local validation → typed pass.
async fn one_pass(
    client: &dyn ModelClient,
    mode: &CorrectiveMode,
    prompt: &str,
) -> Result<(GroundedPass, u64, u64), AppError> {
    let completion = client.complete(prompt, &mode.sanitized_schema).await?;
    validate(&mode.output_schema, &completion.value)?;
    let pass: GroundedPass = serde_json::from_value(completion.value)
        .map_err(|e| AppError::ValidationFailure(format!("grounded verdict shape: {e}")))?;
    // The same calibrated rule as verify: a refutation with no named finding is
    // not evidence.
    if pass.verdict == VerdictKind::Refuted && pass.findings.iter().all(|f| f.trim().is_empty()) {
        return Err(AppError::ValidationFailure(
            "refutation without a named concrete error".to_string(),
        ));
    }
    Ok((pass, completion.input_tokens, completion.output_tokens))
}

/// What a glob left out, as the result reports it (055 FR-007 to FR-009).
struct Additions {
    refused: Vec<String>,
    count: u32,
    note: String,
    /// Files were left out of a claim that would otherwise have been settled.
    blocked_settling: bool,
}

impl Additions {
    /// At most 50 of the sorted refused paths, the true count, and the notice.
    fn new(refused: &[String], would_have_settled: bool) -> Self {
        let count = u32::try_from(refused.len()).unwrap_or(u32::MAX);
        let note = if refused.is_empty() {
            String::new()
        } else {
            let mut note = format!(
                "{count} file(s) matching a glob were not read because their names mark them as {}",
                "likely secrets. The verdict covers only the files that were read."
            );
            if would_have_settled {
                note.push_str(
                    " To have a countable claim settled, name the file to count by its exact path.",
                );
            }
            note
        };
        Self {
            refused: refused.iter().take(50).cloned().collect(),
            count,
            note,
            blocked_settling: !refused.is_empty() && would_have_settled,
        }
    }
}

/// What [`aggregate`] counts over the completed passes.
struct Tally<'a> {
    /// The union of the passes' `missing_evidence`, blanks and repeats dropped.
    missing_evidence: Vec<String>,
    /// How many passes completed.
    completed: usize,
    /// The passes that set `needs_computation`, for the compute spec.
    nc_passes: Vec<&'a GroundedPass>,
    /// A computable pass should carry no judgment finding (analyze M1/M2); if
    /// one does, the claim is compound — settle nothing, abstain (M2).
    compound: bool,
}

/// Union the completeness signals and collect the abstain self-reports.
fn tally(passes: &[Result<(GroundedPass, u64, u64), AppError>]) -> Tally<'_> {
    let mut tally = Tally {
        missing_evidence: Vec::new(),
        completed: 0,
        nc_passes: Vec::new(),
        compound: false,
    };
    for (pass, _, _) in passes.iter().filter_map(|p| p.as_ref().ok()) {
        tally.completed += 1;
        if pass.needs_computation {
            tally.nc_passes.push(pass);
            if pass.findings.iter().any(|f| !f.trim().is_empty()) {
                tally.compound = true;
            }
        }
        for item in &pass.missing_evidence {
            if !item.trim().is_empty() && !tally.missing_evidence.contains(item) {
                tally.missing_evidence.push(item.clone());
            }
        }
    }
    tally
}

/// Aggregate: union the completeness signals, count the abstain self-reports,
/// then either **settle** a computable claim (011) or share verify's verdict
/// math. `needs_computation` (a majority of completed passes) routes to compute:
/// an agreed in-class single-source purely-computable spec is counted and
/// settled by the engine; otherwise it abstains with `inconclusive` (010). A
/// non-empty `missing_evidence` is carried through as advisory and never abstains.
fn aggregate(
    passes: Vec<Result<(GroundedPass, u64, u64), AppError>>,
    k: u8,
    manifest: Vec<ManifestEntry>,
    units: &[RawUnit],
    refused: &[String],
) -> Result<GroundedRun, AppError> {
    let Tally {
        missing_evidence,
        completed,
        nc_passes,
        compound,
    } = tally(&passes);

    let nc_majority = nc_passes.len() * 2 > completed;
    // Settle only an agreed, in-class, single-source, purely-computable claim
    // (T006). The else-branch (no agreed spec / multi-source / compound / engine
    // error) falls through to the 010 abstain below (T008). Computed before
    // `passes` is consumed into `core` (the `nc_passes` borrows end here).
    let would_settle = if nc_majority && !compound && units.len() == 1 {
        agreed_spec(&nc_passes).and_then(|spec| settle(&spec, &units[0]))
    } else {
        None
    };
    // 055 FR-009: nothing is settled by arithmetic when a glob left files out;
    // the note says how to get it settled only when that would have worked.
    let left_out = Additions::new(refused, would_settle.is_some());
    let settled = if refused.is_empty() {
        would_settle
    } else {
        None
    };

    let core = passes
        .into_iter()
        .map(|pass| pass.map(|(p, inp, out)| (p.verdict, p.findings, inp, out)))
        .collect();
    // `aggregate_core` enforces quorum; `completed` here equals the passes it
    // counts (both tally the same Ok set).
    let run = aggregate_core(core, k)?;

    // Three exits: a settled compute verdict (011), the 010 abstain on a
    // `needs_computation` majority that did not settle, or the judgment verdict.
    let verdict = if let Some(settled) = settled {
        GroundedVerdict {
            verdict: settled.verdict,
            findings: vec![settled.note],
            confidence: 1.0, // a deterministic settle, not an agreement ratio
            passes: run.verdict.passes,
            missing_evidence,
            not_checked: Vec::new(),
            manifest,
            reason: None,
            executed_form: Some(settled.executed_form),
            engine_result: Some(settled.engine_result),
            refused: left_out.refused,
            refused_count: left_out.count,
            evidence_reduced: left_out.count > 0,
            evidence_note: left_out.note,
            repeats_left_out: Vec::new(),
            repeats_skipped: None,
        }
    } else if nc_majority {
        GroundedVerdict {
            verdict: GroundedVerdictKind::Inconclusive,
            findings: run.verdict.findings,
            confidence: run.verdict.confidence,
            passes: run.verdict.passes,
            missing_evidence,
            not_checked: Vec::new(),
            manifest,
            reason: Some(if left_out.blocked_settling {
                "files were left out as likely secrets — name the file to count by its exact path"
                    .to_string()
            } else {
                "computable property — route to `check`".to_string()
            }),
            executed_form: None,
            engine_result: None,
            refused: left_out.refused,
            refused_count: left_out.count,
            evidence_reduced: left_out.count > 0,
            evidence_note: left_out.note,
            repeats_left_out: Vec::new(),
            repeats_skipped: None,
        }
    } else {
        GroundedVerdict {
            verdict: GroundedVerdictKind::from(run.verdict.verdict),
            findings: run.verdict.findings,
            confidence: run.verdict.confidence,
            passes: run.verdict.passes,
            missing_evidence,
            not_checked: Vec::new(), // filled by `run`
            manifest,
            reason: None,
            executed_form: None,
            engine_result: None,
            refused: left_out.refused,
            refused_count: left_out.count,
            evidence_reduced: left_out.count > 0,
            evidence_note: left_out.note,
            repeats_left_out: Vec::new(),
            repeats_skipped: None,
        }
    };

    Ok(GroundedRun {
        verdict,
        input_tokens: run.input_tokens,
        output_tokens: run.output_tokens,
        pass_findings: run.pass_findings,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::traits::client::{Completion, MockModelClient};
    use crate::traits::source::{
        CheckFailure, Checked, ListedFile, MockSourceReader, SourceContent,
    };
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn test_mode(k: u8) -> CorrectiveMode {
        let mut registry = ModeRegistry::new();
        register(&mut registry, k).unwrap();
        registry.get(GROUNDED_VERIFY_ID).unwrap().clone()
    }

    fn limits() -> AssemblyLimits {
        AssemblyLimits {
            max_bytes: 262_144,
            max_locators: 64,
            platform: crate::grounded::secrets::Platform::Other,
        }
    }

    fn params(claim: &str, paths: &[&str]) -> GroundedVerifyParams {
        GroundedVerifyParams {
            claim: claim.to_string(),
            locators: paths
                .iter()
                .map(|p| SourceLocator {
                    path: Some((*p).to_string()),
                    glob: None,
                    start_line: None,
                    end_line: None,
                })
                .collect(),
            effort: None,
            passes: None,
        }
    }

    fn ok_reader() -> MockSourceReader {
        let mut mock = MockSourceReader::new();
        mock.expect_check().returning(|path| {
            Ok(Checked::new(
                path.to_string(),
                std::path::PathBuf::from(path),
            ))
        });
        mock.expect_read_checked().returning(|checked, _, _| {
            let text = format!("contents of {}", checked.spelling());
            let bytes = text.len() as u64;
            Ok(SourceContent { text, bytes })
        });
        mock
    }

    fn scripted_client(results: Vec<Value>) -> MockModelClient {
        let cursor = Arc::new(AtomicUsize::new(0));
        let mut mock = MockModelClient::new();
        mock.expect_complete().returning(move |_, _| {
            let i = cursor.fetch_add(1, Ordering::SeqCst);
            Ok(Completion {
                value: results[i % results.len()].clone(),
                input_tokens: 100,
                output_tokens: 10,
                reported_cost_micros: None,
            })
        });
        mock
    }

    /// A canned pass body with the abstain flag explicit.
    #[allow(clippy::needless_pass_by_value)]
    fn gpass(verdict: &str, findings: Value, missing: Value, needs_computation: bool) -> Value {
        json!({
            "verdict": verdict,
            "findings": findings,
            "missing_evidence": missing,
            "not_checked": [],
            "needs_computation": needs_computation,
        })
    }

    /// A judgment pass naming what it did not establish.
    fn glimits(verdict: &str, not_checked: &[&str]) -> Value {
        let findings = if verdict == "refuted" {
            json!(["the named error"])
        } else {
            json!([])
        };
        let mut pass = gpass(verdict, findings, json!([]), false);
        pass["not_checked"] = json!(not_checked);
        pass
    }

    async fn judge(results: Vec<Value>, text: &str) -> GroundedVerdict {
        run(
            &scripted_client(results),
            &reader_returning(text.to_string()),
            &test_mode(3),
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict
    }

    // ---- not_checked -------------------------------------------------------

    #[tokio::test]
    async fn not_checked_is_empty_unless_the_passes_reach_supported() {
        let refuted = judge(
            vec![
                glimits("refuted", &["x"]),
                glimits("refuted", &["y"]),
                glimits("supported", &["z"]),
            ],
            "x",
        )
        .await;
        assert_eq!(refuted.verdict, GroundedVerdictKind::Refuted);
        assert!(refuted.not_checked.is_empty());

        let mut computing = glimits("supported", &["x"]);
        computing["needs_computation"] = json!(true);
        let inconclusive = judge(vec![computing], "x").await;
        assert_eq!(inconclusive.verdict, GroundedVerdictKind::Inconclusive);
        assert!(inconclusive.not_checked.is_empty());

        let mut counted = gcompute("lines", ">", 0, None);
        counted["not_checked"] = json!(["x"]);
        let settled = judge(vec![counted], "x\n").await;
        assert_eq!(settled.verdict, GroundedVerdictKind::Supported);
        assert!(settled.executed_form.is_some());
        assert!(settled.not_checked.is_empty());
    }

    #[tokio::test]
    async fn not_checked_takes_supporting_passes_in_turn_without_repeats_up_to_five() {
        // Passes run in order under the mock, so the merged order is fixed.
        let out = judge(
            vec![
                glimits("supported", &[" a1 ", "a2", "a3", "a4"]),
                glimits("refuted", &["dissent"]),
                glimits("supported", &["A1", "  ", "b3", "b4", "b5"]),
            ],
            "x",
        )
        .await;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert_eq!(out.not_checked, ["a1", "a2", "a3", "b3", "a4"]);
    }

    #[test]
    fn pass_schema_registers_flat_and_closed_with_missing_evidence_and_needs_computation() {
        let mode = test_mode(3);
        assert_eq!(mode.sanitized_schema["additionalProperties"], json!(false));
        assert_eq!(
            mode.sanitized_schema["properties"]["verdict"]["enum"],
            json!(["supported", "refuted"])
        );
        assert!(mode.sanitized_schema["properties"]["missing_evidence"].is_object());
        // The new abstain flag is a flat boolean and stays in the closed schema.
        assert_eq!(
            mode.sanitized_schema["properties"]["needs_computation"]["type"],
            json!("boolean")
        );
        assert_eq!(mode.sanitized_schema["additionalProperties"], json!(false));
    }

    #[test]
    fn prompt_has_only_claim_and_evidence_slots() {
        assert_eq!(PROMPT_TEMPLATE.matches("<<").count(), 2);
        assert!(PROMPT_TEMPLATE.contains("<<claim>>") && PROMPT_TEMPLATE.contains("<<evidence>>"));
    }

    #[tokio::test]
    async fn empty_claim_is_rejected_before_any_read_or_model_call() {
        let mode = test_mode(3);
        let mut reader = MockSourceReader::new();
        reader.expect_check().times(0);
        reader.expect_read_checked().times(0);
        let mut client = MockModelClient::new();
        client.expect_complete().times(0);

        let err = run(
            &client,
            &reader,
            &mode,
            &params("  ", &["a.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, AppError::InvalidInput(_)));
    }

    /// 055 SC-001 at the tool: for each kind of rule, the call fails with
    /// nothing checked or read and no model call.
    #[tokio::test]
    async fn a_secret_named_file_fails_the_call_with_nothing_read_and_no_model_call() {
        let mode = test_mode(3);
        for secret in [
            ".env",
            ".env.local",
            "x.pem",
            "a.tfstate.b",
            "id_rsa.bak",
            ".ssh/k",
            ".git/config",
            ".config/gh/x",
        ] {
            let mut reader = MockSourceReader::new();
            reader.expect_check().times(0);
            reader.expect_read_checked().times(0);
            let mut client = MockModelClient::new();
            client.expect_complete().times(0);
            let err = run(
                &client,
                &reader,
                &mode,
                &params("c", &[secret]),
                limits(),
                50_000,
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string()
                    .contains(&format!("locator refused: {secret}")),
                "{secret}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn an_unresolvable_locator_aborts_before_any_model_call() {
        let mode = test_mode(3);
        let mut reader = MockSourceReader::new();
        reader.expect_check().returning(|path| {
            Err(CheckFailure::Other(AppError::InvalidInput(format!(
                "source not found: {path}"
            ))))
        });
        let mut client = MockModelClient::new();
        client.expect_complete().times(0);

        let err = run(
            &client,
            &reader,
            &mode,
            &params("c", &["gone.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("source not found: gone.rs"));
    }

    /// 028 / FR-012, FR-013: a lowered count runs that many passes and the
    /// reported count matches.
    ///
    /// 028 changed both the fan-out and the `aggregate` denominator here. The
    /// confidence is the agreement ratio over that denominator, so if the two
    /// drifted the number would be computed against a pass count that never
    /// ran — the precise failure the reported count exists to expose.
    #[tokio::test]
    async fn a_lowered_pass_count_runs_and_is_reported() {
        let mode = test_mode(3);
        let reader = ok_reader();
        let client = scripted_client(vec![gpass("supported", json!([]), json!([]), false)]);

        let narrowed = GroundedVerifyParams {
            passes: Some(1),
            ..params("c", &["a.rs"])
        };
        let out = run(&client, &reader, &mode, &narrowed, limits(), 50_000)
            .await
            .unwrap();
        assert_eq!(out.verdict.passes, 1, "the result reports what it ran");
        assert!(
            (out.verdict.confidence - 1.0).abs() < f64::EPSILON,
            "one agreeing pass over a denominator of one is full agreement,              not one third"
        );

        // Above the ceiling: rejected before any evidence is read.
        let client = scripted_client(vec![gpass("supported", json!([]), json!([]), false)]);
        let over = GroundedVerifyParams {
            passes: Some(9),
            ..params("c", &["a.rs"])
        };
        assert!(run(&client, &reader, &mode, &over, limits(), 50_000)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn verdict_manifest_and_completeness_are_assembled() {
        let mode = test_mode(3);
        let reader = ok_reader();
        let client = scripted_client(vec![
            gpass(
                "supported",
                json!([]),
                json!(["the caller's config"]),
                false,
            ),
            gpass("supported", json!([]), json!([]), false),
            gpass(
                "supported",
                json!([]),
                json!(["the caller's config"]),
                false,
            ),
        ]);

        let out = run(
            &client,
            &reader,
            &mode,
            &params("c", &["a.rs", "b.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap();
        assert_eq!(out.verdict.verdict, GroundedVerdictKind::Supported);
        assert!((out.verdict.confidence - 1.0).abs() < f64::EPSILON);
        assert!(out.verdict.reason.is_none());
        // Manifest mirrors the two locators.
        assert_eq!(out.verdict.manifest.len(), 2);
        assert_eq!(out.verdict.manifest[0].path, "a.rs");
        // Completeness is the dedup union across passes.
        assert_eq!(
            out.verdict.missing_evidence,
            vec!["the caller's config".to_string()]
        );
        assert_eq!(out.input_tokens, 300);
    }

    // ---- T008 (010): the abstain trigger and no-over-abstention ------------

    #[tokio::test]
    async fn majority_needs_computation_returns_inconclusive_routed_to_check() {
        let mode = test_mode(3);
        let reader = ok_reader();
        // 2 of 3 passes self-report the decisive fact is a computation.
        let client = scripted_client(vec![
            gpass("refuted", json!(["estimated ~850 lines"]), json!([]), true),
            gpass("refuted", json!(["estimated ~850 lines"]), json!([]), true),
            gpass("supported", json!([]), json!([]), false),
        ]);

        let out = run(
            &client,
            &reader,
            &mode,
            &params("c", &["a.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Inconclusive);
        let reason = out.reason.expect("inconclusive carries a reason");
        assert!(reason.contains("check"), "reason routes to check: {reason}");
    }

    #[tokio::test]
    async fn advisory_missing_evidence_alone_does_not_force_inconclusive() {
        // No over-abstention: a confident verdict that merely lists non-decisive
        // missing evidence (no pass set needs_computation) stays supported.
        let mode = test_mode(3);
        let reader = ok_reader();
        let client = scripted_client(vec![
            gpass(
                "supported",
                json!([]),
                json!(["the caller's config"]),
                false,
            ),
            gpass(
                "supported",
                json!([]),
                json!(["a downstream helper"]),
                false,
            ),
            gpass("supported", json!([]), json!([]), false),
        ]);

        let out = run(
            &client,
            &reader,
            &mode,
            &params("c", &["a.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert!(out.reason.is_none());
        // The advisory signal is still surfaced, just not as abstention.
        assert!(!out.missing_evidence.is_empty());
    }

    #[tokio::test]
    async fn a_single_needs_computation_among_three_is_not_a_majority() {
        // 1 of 3 is below the strict majority — the verdict stands.
        let mode = test_mode(3);
        let reader = ok_reader();
        let client = scripted_client(vec![
            gpass("refuted", json!(["the named error"]), json!([]), true),
            gpass("refuted", json!(["the named error"]), json!([]), false),
            gpass("refuted", json!(["the named error"]), json!([]), false),
        ]);

        let out = run(
            &client,
            &reader,
            &mode,
            &params("c", &["a.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Refuted);
        assert!(out.reason.is_none());
    }

    #[tokio::test]
    async fn a_single_needs_computation_among_two_is_not_a_majority() {
        // Exactly half is not a majority — the judged verdict stands.
        let client = scripted_client(vec![
            gpass("supported", json!([]), json!([]), true),
            gpass("supported", json!([]), json!([]), false),
        ]);

        let out = run(
            &client,
            &ok_reader(),
            &test_mode(2),
            &params("c", &["a.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.passes, 2);
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert!(out.reason.is_none());
    }

    #[test]
    fn grounded_verdict_kind_maps_from_pass_verdict() {
        assert_eq!(
            GroundedVerdictKind::from(VerdictKind::Supported),
            GroundedVerdictKind::Supported
        );
        assert_eq!(
            GroundedVerdictKind::from(VerdictKind::Refuted),
            GroundedVerdictKind::Refuted
        );
    }

    // ---- 011: compute-settle helpers ---------------------------------------

    /// A computable pass: needs_computation set, verdict supported + empty
    /// findings (M1), and the compute fields naming the property/operator/bound.
    fn gcompute(property: &str, op: &str, threshold: i64, literal: Option<&str>) -> Value {
        json!({
            "verdict": "supported",
            "findings": [],
            "missing_evidence": [],
            "not_checked": [],
            "needs_computation": true,
            "compute_property": property,
            "compute_match_literal": literal,
            "compute_operator": op,
            "compute_threshold": threshold,
        })
    }

    fn reader_returning(text: String) -> MockSourceReader {
        let mut mock = MockSourceReader::new();
        mock.expect_check().returning(|path| {
            Ok(Checked::new(
                path.to_string(),
                std::path::PathBuf::from(path),
            ))
        });
        mock.expect_read_checked().returning(move |_, _, _| {
            Ok(SourceContent {
                text: text.clone(),
                #[allow(clippy::cast_possible_truncation)]
                bytes: text.len() as u64,
            })
        });
        mock
    }

    // The pure counting / spec-validation tests live with the unit in
    // `grounded_compute`; the tests below exercise the wired path through `run`.

    // ---- T007: settle the in-class single-source claim ---------------------

    #[tokio::test]
    async fn computable_line_count_over_1000_settles_supported() {
        let mode = test_mode(3);
        let reader = reader_returning("x\n".repeat(1224)); // 1224 lines
        let client = scripted_client(vec![
            gcompute("lines", ">", 1000, None),
            gcompute("lines", ">", 1000, None),
            gpass("supported", json!([]), json!([]), false),
        ]);

        let out = run(
            &client,
            &reader,
            &mode,
            &params("c", &["server.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert_eq!(out.executed_form.as_deref(), Some("1224 > 1000"));
        assert_eq!(out.engine_result.as_deref(), Some("true"));
        assert_eq!(out.findings, vec!["counted 1224 lines".to_string()]);
        assert!((out.confidence - 1.0).abs() < f64::EPSILON);
        assert!(out.reason.is_none());
    }

    #[tokio::test]
    async fn computable_line_count_over_5000_settles_refuted() {
        let mode = test_mode(3);
        let reader = reader_returning("x\n".repeat(1224));
        let client = scripted_client(vec![
            gcompute("lines", ">", 5000, None),
            gcompute("lines", ">", 5000, None),
            gcompute("lines", ">", 5000, None),
        ]);

        let out = run(
            &client,
            &reader,
            &mode,
            &params("c", &["server.rs"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Refuted);
        assert_eq!(out.executed_form.as_deref(), Some("1224 > 5000"));
        assert_eq!(out.engine_result.as_deref(), Some("false"));
    }

    #[tokio::test]
    async fn computable_byte_and_match_specs_settle() {
        let mode = test_mode(1);
        // bytes: "abcde" = 5 bytes, > 3 → supported.
        let out = run(
            &scripted_client(vec![gcompute("bytes", ">", 3, None)]),
            &reader_returning("abcde".to_string()),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert_eq!(out.executed_form.as_deref(), Some("5 > 3"));

        // matches: "ababab" has 3 "ab", == 3 → supported.
        let out = run(
            &scripted_client(vec![gcompute("matches", "==", 3, Some("ab"))]),
            &reader_returning("ababab".to_string()),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert_eq!(out.executed_form.as_deref(), Some("3 == 3"));
    }

    #[tokio::test]
    async fn a_lone_computable_pass_is_accepted_not_dropped() {
        // M1: verdict=supported + empty findings + compute fields passes one_pass.
        let mode = test_mode(1);
        let out = run(
            &scripted_client(vec![gcompute("lines", ">", 0, None)]),
            &reader_returning("a\nb\n".to_string()),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert_eq!(out.executed_form.as_deref(), Some("2 > 0"));
    }

    // ---- T009: the abstain fallbacks (no over-reach) -----------------------

    #[tokio::test]
    async fn disagreeing_compute_specs_abstain() {
        let mode = test_mode(3);
        let client = scripted_client(vec![
            gcompute("lines", ">", 1000, None),
            gcompute("lines", ">", 2000, None),
            gcompute("bytes", "<", 50, None),
        ]);
        let out = run(
            &client,
            &reader_returning("x\n".repeat(1224)),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Inconclusive);
        assert!(out.executed_form.is_none());
    }

    #[tokio::test]
    async fn out_of_class_property_abstains() {
        let mode = test_mode(3);
        let client = scripted_client(vec![
            gcompute("functions", ">", 5, None),
            gcompute("functions", ">", 5, None),
            gpass("supported", json!([]), json!([]), false),
        ]);
        let out = run(
            &client,
            &reader_returning("x\n".repeat(10)),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Inconclusive);
        assert!(out.executed_form.is_none());
    }

    #[tokio::test]
    async fn multi_source_computable_abstains() {
        let mode = test_mode(3);
        let client = scripted_client(vec![
            gcompute("lines", ">", 1000, None),
            gcompute("lines", ">", 1000, None),
            gcompute("lines", ">", 1000, None),
        ]);
        // Two locators → two read units → not single-source → abstain.
        let out = run(
            &client,
            &reader_returning("x\n".repeat(1224)),
            &mode,
            &params("c", &["a", "b"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Inconclusive);
        assert!(out.executed_form.is_none());
    }

    #[tokio::test]
    async fn compound_claim_with_a_judgment_finding_abstains() {
        // M2: a computable spec but with a substantive judgment finding → compound.
        let mode = test_mode(3);
        let mut compound = gcompute("lines", ">", 1000, None);
        compound["findings"] = json!(["the module is also poorly structured"]);
        // findings non-empty + refuted-with-finding is fine; set verdict refuted so
        // one_pass accepts the finding, and needs_computation marks it computable.
        compound["verdict"] = json!("refuted");
        let client = scripted_client(vec![
            compound.clone(),
            compound,
            gpass("supported", json!([]), json!([]), false),
        ]);
        let out = run(
            &client,
            &reader_returning("x\n".repeat(1224)),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Inconclusive);
        assert!(out.executed_form.is_none());
    }

    #[tokio::test]
    async fn non_computable_judgment_path_has_no_executed_form() {
        let mode = test_mode(3);
        let client = scripted_client(vec![
            gpass("supported", json!([]), json!([]), false),
            gpass("supported", json!([]), json!([]), false),
            gpass("supported", json!([]), json!([]), false),
        ]);
        let out = run(
            &client,
            &reader_returning("x".to_string()),
            &mode,
            &params("c", &["f"]),
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert!(out.executed_form.is_none());
        assert!(out.engine_result.is_none());
    }
    // ---- 055: files a glob left out ----

    const LEFT_OUT_ONE: &str = "1 file(s) matching a glob were not read because their names \
                                mark them as likely secrets. The verdict covers only the files \
                                that were read.";
    const CLOSING: &str =
        " To have a countable claim settled, name the file to count by its exact path.";

    fn listing(read: &[&str], refused: &[&str]) -> Vec<(String, bool)> {
        read.iter()
            .map(|p| ((*p).to_string(), false))
            .chain(refused.iter().map(|p| ((*p).to_string(), true)))
            .collect()
    }

    /// A reader for one glob: its flagged listing, and `text` for every file.
    fn glob_reader(files: Vec<(String, bool)>, text: String) -> MockSourceReader {
        let mut mock = MockSourceReader::new();
        mock.expect_list_files().returning(move |_, _| {
            Ok(files
                .iter()
                .map(|(path, refused)| ListedFile {
                    path: path.clone(),
                    refused: *refused,
                })
                .collect())
        });
        mock.expect_check().returning(|path| {
            Ok(Checked::new(
                path.to_string(),
                std::path::PathBuf::from(path),
            ))
        });
        mock.expect_read_checked().returning(move |_, _, _| {
            Ok(SourceContent {
                text: text.clone(),
                bytes: text.len() as u64,
            })
        });
        mock.expect_root_display().return_const("R".to_string());
        mock
    }

    async fn glob_verdict(results: Vec<Value>, reader: MockSourceReader) -> GroundedVerdict {
        let params = GroundedVerifyParams {
            claim: "c".to_string(),
            locators: vec![SourceLocator {
                path: None,
                glob: Some("src/*.rs".to_string()),
                start_line: None,
                end_line: None,
            }],
            effort: None,
            passes: None,
        };
        run(
            &scripted_client(results),
            &reader,
            &test_mode(3),
            &params,
            limits(),
            50_000,
        )
        .await
        .unwrap()
        .verdict
    }

    fn judged(split: bool) -> Vec<Value> {
        let against = if split {
            gpass("refuted", json!(["the count is wrong"]), json!([]), false)
        } else {
            gpass("supported", json!([]), json!([]), false)
        };
        vec![
            gpass("supported", json!([]), json!([]), false),
            gpass("supported", json!([]), json!([]), false),
            against,
        ]
    }

    #[tokio::test]
    async fn a_left_out_file_is_listed_flagged_and_noted_with_confidence_unchanged() {
        for split in [false, true] {
            let reduced = glob_verdict(
                judged(split),
                glob_reader(
                    listing(&["src/a.rs"], &["src/k.rs"]),
                    "fn a() {}".to_string(),
                ),
            )
            .await;
            let whole = glob_verdict(
                judged(split),
                glob_reader(listing(&["src/a.rs"], &[]), "fn a() {}".to_string()),
            )
            .await;
            assert_eq!(reduced.refused, ["src/k.rs"]);
            assert_eq!(reduced.refused_count, 1);
            assert!(reduced.evidence_reduced);
            assert_eq!(reduced.evidence_note, LEFT_OUT_ONE);
            assert!(
                (reduced.confidence - whole.confidence).abs() < f64::EPSILON,
                "split {split}"
            );
            // The agreement ratio itself, so a change made to both runs is caught.
            let expected = if split { 2.0 / 3.0 } else { 1.0 };
            assert!(
                (reduced.confidence - expected).abs() < 1e-9,
                "split {split}: {}",
                reduced.confidence
            );
        }
    }

    #[tokio::test]
    async fn with_nothing_left_out_the_additions_are_empty() {
        let out = glob_verdict(
            judged(false),
            glob_reader(listing(&["src/a.rs"], &[]), "fn a() {}".to_string()),
        )
        .await;
        assert!(out.refused.is_empty());
        assert_eq!(out.refused_count, 0);
        assert!(!out.evidence_reduced);
        assert_eq!(out.evidence_note, "");
    }

    #[tokio::test]
    async fn the_refused_list_holds_fifty_sorted_and_the_count_is_the_total() {
        let refused: Vec<String> = (0..60).rev().map(|i| format!("src/k{i:02}.rs")).collect();
        let refused: Vec<&str> = refused.iter().map(String::as_str).collect();
        let out = glob_verdict(
            judged(false),
            glob_reader(listing(&["src/a.rs"], &refused), "fn a() {}".to_string()),
        )
        .await;
        assert_eq!(out.refused.len(), 50);
        assert_eq!(out.refused[0], "src/k00.rs");
        assert_eq!(out.refused[49], "src/k49.rs");
        assert_eq!(out.refused_count, 60);
    }

    fn counted() -> Vec<Value> {
        vec![
            gcompute("lines", ">", 1000, None),
            gcompute("lines", ">", 1000, None),
            gpass("supported", json!([]), json!([]), false),
        ]
    }

    #[tokio::test]
    async fn a_countable_claim_is_not_settled_when_a_file_was_left_out() {
        let out = glob_verdict(
            counted(),
            glob_reader(listing(&["src/a.rs"], &["src/k.rs"]), "x\n".repeat(1224)),
        )
        .await;
        assert_eq!(out.verdict, GroundedVerdictKind::Inconclusive);
        assert!(out.executed_form.is_none());
        assert_eq!(out.evidence_note, format!("{LEFT_OUT_ONE}{CLOSING}"));
        // One instruction, not two: the reason says the same as the notice.
        assert_eq!(
            out.reason.as_deref(),
            Some(
                "files were left out as likely secrets — name the file to count by its exact path"
            )
        );
    }

    #[tokio::test]
    async fn the_same_countable_claim_with_nothing_left_out_settles_as_before() {
        let out = glob_verdict(
            counted(),
            glob_reader(listing(&["src/a.rs"], &[]), "x\n".repeat(1224)),
        )
        .await;
        assert_eq!(out.verdict, GroundedVerdictKind::Supported);
        assert_eq!(out.executed_form.as_deref(), Some("1224 > 1000"));
        assert_eq!(out.evidence_note, "");
    }

    #[tokio::test]
    async fn the_closing_sentence_appears_only_when_settling_would_have_worked() {
        // Outside the settled class.
        let out_of_class = glob_verdict(
            vec![
                gcompute("functions", ">", 5, None),
                gcompute("functions", ">", 5, None),
                gpass("supported", json!([]), json!([]), false),
            ],
            glob_reader(listing(&["src/a.rs"], &["src/k.rs"]), "x\n".repeat(10)),
        )
        .await;
        assert_eq!(out_of_class.evidence_note, LEFT_OUT_ONE);
        // Two files read: more than one source.
        let two_read = glob_verdict(
            counted(),
            glob_reader(
                listing(&["src/a.rs", "src/b.rs"], &["src/k.rs"]),
                "x\n".repeat(1224),
            ),
        )
        .await;
        assert_eq!(two_read.evidence_note, LEFT_OUT_ONE);
        // Compound: a computing pass also reports a judgment finding.
        let mut compound = gcompute("lines", ">", 1000, None);
        compound["findings"] = json!(["and the style is poor"]);
        let compound = glob_verdict(
            vec![
                compound,
                gcompute("lines", ">", 1000, None),
                gpass("supported", json!([]), json!([]), false),
            ],
            glob_reader(listing(&["src/a.rs"], &["src/k.rs"]), "x\n".repeat(1224)),
        )
        .await;
        assert_eq!(compound.evidence_note, LEFT_OUT_ONE);
    }

    /// 038: the contract file and the derived schemas must agree.
    ///
    /// `grounded_verify` shipped without a contract, so for four of fifteen tools the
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
            "../../specs/008-grounded-verify/contracts/grounded_verify.tool.json"
        ))
        .unwrap();

        let input = serde_json::to_value(schemars::schema_for!(GroundedVerifyParams)).unwrap();
        let props = |v: &Value| -> Vec<String> {
            v["properties"]
                .as_object()
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(
            props(&contract["inputSchema"]),
            props(&input),
            "grounded_verify input properties drifted from the contract"
        );
        assert_eq!(
            contract["inputSchema"]["required"], input["required"],
            "grounded_verify required inputs drifted"
        );
        crate::schema::assert_constraints_agree(
            &contract["inputSchema"],
            &input,
            "grounded_verify",
        );

        let output = serde_json::to_value(schemars::schema_for!(
            crate::server::outside::WithOutsideText<GroundedVerdict>
        ))
        .unwrap();
        assert_eq!(
            props(&contract["outputSchema"]),
            props(&output),
            "grounded_verify output properties drifted from the contract"
        );
        crate::schema::assert_constraints_agree(
            &contract["outputSchema"],
            &output,
            "grounded_verify output",
        );
    }
}

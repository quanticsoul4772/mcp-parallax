//! Runtime configuration, sourced entirely from the environment.

use crate::error::ConfigError;
use crate::routing::{DefaultVar, RoutingTable};

/// Default model when `ANTHROPIC_MODEL` is unset — the design corpus's stated
/// target (structured outputs GA).
pub const DEFAULT_MODEL: &str = "claude-opus-4-8";

/// Default OpenAI-compatible API base URL when `OPENAI_API_BASE` is unset.
///
/// `/v1`-suffixed by convention: OpenAI, Azure's OpenAI-compatible surface,
/// Ollama, vLLM and LM Studio all serve `/chat/completions` under it.
pub const DEFAULT_OPENAI_API_BASE: &str = "https://api.openai.com/v1";

/// Default embedding model when `VOYAGE_MODEL` is unset. The voyage-4 family
/// shares one embedding space, so switching within the family needs no
/// re-index.
pub const DEFAULT_VOYAGE_MODEL: &str = "voyage-4";

/// Default tracing filter when `LOG_LEVEL` is unset.
///
/// Named rather than written twice: `main.rs` installs the subscriber before
/// this module's `Config` exists, so it needs the same default independently.
/// Two literals would drift with every test still green — the defect 040 was
/// written to remove, between two code sites rather than code and a document.
pub const DEFAULT_LOG_LEVEL: &str = "info";

/// Server-side ceiling on recall result counts.
pub const MEMORY_RECALL_LIMIT_MAX: u8 = 20;

/// Default `EXA_MAX_AGE_HOURS`: one week (059 research.md D3).
pub const EXA_MAX_AGE_HOURS_DEFAULT: i32 = 168;

/// Server-side ceiling on research concurrency.
pub const RESEARCH_CONCURRENCY_MAX: u8 = 32;

/// Default Claude Code CLI to run on the `claude_cli` backend (060):
/// the command name, resolved on the operator's path. `CLAUDE_CLI_PATH`.
pub const DEFAULT_CLAUDE_CLI_PATH: &str = "claude";

/// Default model on the `claude_cli` backend (060 research.md D4).
/// `CLAUDE_CLI_MODEL`.
pub const DEFAULT_CLAUDE_CLI_MODEL: &str = "claude-sonnet-5-5";

/// Default cap on live Claude Code CLI processes, server-wide (060 D5).
/// `CLAUDE_CLI_CONCURRENCY`.
pub const DEFAULT_CLAUDE_CLI_CONCURRENCY: u8 = 4;

/// Upper bound for `CLAUDE_CLI_CONCURRENCY`.
pub const CLAUDE_CLI_CONCURRENCY_MAX: u8 = 32;

/// Default total assembled-evidence ceiling for grounded-verify, in bytes
/// (256 KiB). `GROUNDED_VERIFY_MAX_BYTES`.
pub const DEFAULT_GROUNDED_VERIFY_MAX_BYTES: usize = 262_144;

/// Default maximum locators accepted in one grounded-verify call.
/// `GROUNDED_VERIFY_MAX_LOCATORS`.
pub const DEFAULT_GROUNDED_VERIFY_MAX_LOCATORS: usize = 64;

/// Default listen address for `PARALLAX_TRANSPORT=http`. `PARALLAX_HTTP_BIND`.
pub const DEFAULT_HTTP_BIND: &str = "127.0.0.1:8787";

/// Shortest `PARALLAX_HTTP_TOKEN` accepted.
pub const HTTP_TOKEN_MIN_CHARS: usize = 32;

/// How clients reach the server (`PARALLAX_TRANSPORT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transport {
    /// MCP over stdin/stdout, one client per process.
    #[default]
    Stdio,
    /// MCP over Streamable HTTP at `/mcp` (docs/decisions/http-transport.md).
    Http,
}

impl Transport {
    /// Parse an operator-supplied value, case-insensitively.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "stdio" => Some(Self::Stdio),
            "http" => Some(Self::Http),
            _ => None,
        }
    }
}

/// The bearer token the HTTP transport requires. Its `Debug` form never shows
/// the value, so a logged `Config` cannot carry it.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpToken(String);

impl HttpToken {
    /// Wrap a token value.
    #[must_use]
    pub const fn new(value: String) -> Self {
        Self(value)
    }

    /// The token value, for the request check only.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for HttpToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HttpToken(<redacted>)")
    }
}

/// HTTP transport settings (docs/decisions/http-transport.md D2, D5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpSettings {
    /// `PARALLAX_TRANSPORT`, default `stdio`.
    pub transport: Transport,
    /// `PARALLAX_HTTP_BIND`, default [`DEFAULT_HTTP_BIND`]; loopback only.
    pub bind: std::net::SocketAddr,
    /// `PARALLAX_HTTP_TOKEN`; required when `transport` is `http`.
    pub token: Option<HttpToken>,
    /// `PARALLAX_HTTP_ALLOWED_HOSTS`: Host values allowed besides
    /// `localhost`, `127.0.0.1` and `::1`.
    pub allowed_hosts: Vec<String>,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            transport: Transport::Stdio,
            bind: std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 8787)),
            token: None,
            allowed_hosts: Vec::new(),
        }
    }
}

/// Validate the HTTP transport variables. A non-loopback bind, a missing token
/// under `http`, a token shorter than [`HTTP_TOKEN_MIN_CHARS`] or an empty
/// host entry is an error naming its variable.
fn http_settings(
    transport: &str,
    bind: &str,
    token: Option<String>,
    allowed_hosts: Option<&str>,
) -> Result<HttpSettings, ConfigError> {
    let transport =
        Transport::parse(transport).ok_or(ConfigError::Invalid("PARALLAX_TRANSPORT"))?;
    let bind: std::net::SocketAddr = bind
        .trim()
        .parse()
        .map_err(|_| ConfigError::Invalid("PARALLAX_HTTP_BIND"))?;
    // D2: reachable only through the local tunnel, never directly.
    if !bind.ip().is_loopback() {
        return Err(ConfigError::Invalid("PARALLAX_HTTP_BIND"));
    }
    // Trimmed: a token file written with a trailing newline must still match
    // the header value, which cannot carry one (review finding 1).
    let token = token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let token = match (transport, token) {
        (Transport::Http, None) => return Err(ConfigError::MissingRequired("PARALLAX_HTTP_TOKEN")),
        (_, Some(t)) if t.chars().count() < HTTP_TOKEN_MIN_CHARS => {
            return Err(ConfigError::Invalid("PARALLAX_HTTP_TOKEN"))
        }
        (_, t) => t.map(HttpToken::new),
    };
    let allowed_hosts = match allowed_hosts {
        None => Vec::new(),
        Some(raw) => {
            let hosts: Vec<String> = raw.split(',').map(|h| h.trim().to_string()).collect();
            // A URL or a path can never equal a Host header (review finding 6).
            if hosts
                .iter()
                .any(|h| h.is_empty() || h.contains("://") || h.contains('/'))
            {
                return Err(ConfigError::Invalid("PARALLAX_HTTP_ALLOWED_HOSTS"));
            }
            hosts
        }
    };
    Ok(HttpSettings {
        transport,
        bind,
        token,
        allowed_hosts,
    })
}

/// The pinned Jev model (064): a versioned id, never a moving alias, so
/// recorded answers and later thresholds stay comparable.
/// `PARALLAX_JEV_MODEL`.
pub const DEFAULT_JEV_MODEL: &str = "jev-1.14.0";

/// The reserved Jev mode namespace (064): `PARALLAX_JEV_MODE_<SITE>`.
const JEV_MODE_PREFIX: &str = "PARALLAX_JEV_MODE_";

/// The switch that sends a turn's user text to Jev (068 plan D6, D9); on unless set to `false`.
const SEND_USER_TEXT: &str = "PARALLAX_JEV_SEND_USER_TEXT";

/// 074 FR-001a: an explicit `off` stops 074's measuring; unset measures.
const MEASURE_074: &str = "PARALLAX_JEV_074_MEASURE";

/// 066 FR-010: the reserved namespace holds only `PARALLAX_JEV_MODEL`, the
/// `PARALLAX_JEV_MODE_<SITE>` switches and (068 plan D6) [`SEND_USER_TEXT`];
/// any other name is a mistake.
fn reject_unknown_jev_names(vars: &[(String, String)]) -> Result<(), ConfigError> {
    match vars.iter().find(|(name, _)| {
        name.starts_with("PARALLAX_JEV_")
            && name != "PARALLAX_JEV_MODEL"
            && name != SEND_USER_TEXT
            && name != MEASURE_074
            && !name.starts_with(JEV_MODE_PREFIX)
    }) {
        Some((name, _)) => Err(ConfigError::Jev(format!(
            "unknown variable `{name}` in the reserved `PARALLAX_JEV_*` namespace; the known names are PARALLAX_JEV_MODEL, {SEND_USER_TEXT}, {MEASURE_074} and PARALLAX_JEV_MODE_<SITE>"
        ))),
        None => Ok(()),
    }
}

/// The Jev sites' default modes (no feature is opt-in): with the key, every
/// site starts at the highest mode its code allows: `shadow`; `on` for the
/// injection site when the model has a pinned threshold; `on` for tool risk
/// (070); without the key, `off`. An explicit `PARALLAX_JEV_MODE_*` overrides.
fn default_modes(
    has_key: bool,
    model: &str,
) -> (
    crate::traits::classifier::JevMode,
    crate::traits::classifier::JevMode,
    crate::traits::classifier::JevMode,
) {
    use crate::traits::classifier::JevMode;
    if !has_key {
        return (JevMode::Off, JevMode::Off, JevMode::Off);
    }
    let injection = if crate::jev::policy::injection_threshold(model).is_some() {
        JevMode::On
    } else {
        JevMode::Shadow
    };
    (JevMode::Shadow, injection, JevMode::On)
}

/// [`SEND_USER_TEXT`]: `true` | `false`, true when unset (no feature is
/// opt-in); anything else is an error.
fn parse_send_user_text(value: Option<&str>) -> Result<bool, ConfigError> {
    match value {
        None | Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(other) => Err(ConfigError::Jev(format!(
            "`{SEND_USER_TEXT}` must be `true` or `false` (got `{other}`)"
        ))),
    }
}

/// [`MEASURE_074`]: `off`, or unset to measure; anything else is an error.
fn parse_measure_074(value: Option<&str>) -> Result<bool, ConfigError> {
    match value {
        None => Ok(true),
        Some("off") => Ok(false),
        Some(other) => Err(ConfigError::Jev(format!(
            "`{MEASURE_074}` may only be `off` (got `{other}`); leave it unset to measure"
        ))),
    }
}

/// Jev settings (064). Every site is off unless the operator sets its mode,
/// and a mode needs `TYPESAFE_API_KEY`; with the key, every site is on by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JevSettings {
    /// `TYPESAFE_API_KEY`; a blank value counts as unset. Never logged.
    pub api_key: Option<String>,
    /// `PARALLAX_JEV_MODEL`, default [`DEFAULT_JEV_MODEL`]. A
    /// `JEV_MODEL` variable is never read.
    pub model: String,
    /// `PARALLAX_JEV_MODE_TURN_REVIEW`: `resolve` gives `shadow` with the key
    /// and `off` without; `Config::from_env` then makes it `on` when a threshold
    /// entry and an order-check entry match the Jev and review models (071).
    pub turn_review: crate::traits::classifier::JevMode,
    /// `PARALLAX_JEV_MODE_RESEARCH_CLAIMS`: `resolve` gives `shadow` with the key
    /// and `off` without; `Config::from_env` then makes it `on` when a threshold
    /// entry and an order-check entry match the four-part key (073).
    pub research_claims: crate::traits::classifier::JevMode,
    /// `PARALLAX_JEV_MODE_RESEARCH_INJECTION`, default `on` with the key and a pinned threshold (else `shadow`), `off` without; the only site
    /// that accepts `on`, and only with a pinned threshold (065).
    pub research_injection: crate::traits::classifier::JevMode,
    /// `PARALLAX_JEV_MODE_TOOL_RISK`, default `on` with the key, `off` without; `off`, `shadow` or `on` (067; `on` 070).
    pub tool_risk: crate::traits::classifier::JevMode,
    /// `PARALLAX_JEV_MODE_TURN_SIGNALS`, default `shadow` with the key, `off` without; `off` or `shadow` (068).
    pub turn_signals: crate::traits::classifier::JevMode,
    /// `PARALLAX_JEV_SEND_USER_TEXT` (`true` | `false`), true unless set:
    /// the only path by which a turn's user text reaches Jev (068 plan D9).
    pub send_user_text: bool,
    /// `PARALLAX_JEV_074_MEASURE`: `resolve` gives true unless it is `off`;
    /// false stops 074's label passes and version 2 question (FR-001a).
    pub measure_074: bool,
}

impl JevSettings {
    /// The configured mode of one site.
    #[must_use]
    pub const fn mode(
        &self,
        site: crate::traits::classifier::JevSite,
    ) -> crate::traits::classifier::JevMode {
        use crate::traits::classifier::JevSite;
        match site {
            JevSite::TurnReview => self.turn_review,
            JevSite::ResearchClaims => self.research_claims,
            JevSite::ResearchInjection => self.research_injection,
            JevSite::ToolRisk => self.tool_risk,
            JevSite::TurnSignals => self.turn_signals,
        }
    }

    /// Read the Jev settings from the process environment.
    ///
    /// # Errors
    ///
    /// As [`Self::resolve`].
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::resolve(std::env::vars())
    }

    /// Resolve from an arbitrary variable set — the testable form. Pure: no
    /// process environment, no I/O.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Jev`] naming the variable when a `PARALLAX_JEV_MODE_*`
    /// suffix is unknown, its value isn't `off`, `shadow` or `on`, `on` is
    /// set for a site other than `RESEARCH_INJECTION`, `TOOL_RISK` or
    /// `TURN_REVIEW`, `RESEARCH_INJECTION` is `on` for a model with no pinned
    /// injection threshold, or a site is not `off` without a non-blank
    /// `TYPESAFE_API_KEY`. Turn review's entries are checked later, by
    /// [`resolve_turn_review`].
    pub fn resolve<I>(vars: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        use crate::traits::classifier::{JevMode, JevSite};

        let mut vars: Vec<(String, String)> = vars.into_iter().collect();
        // Deterministic error ordering, independent of environment order.
        vars.sort_by(|(a, _), (b, _)| a.cmp(b));
        let lookup = |name: &str| {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };

        let api_key = present_key(lookup("TYPESAFE_API_KEY"));
        // A blank value counts as unset, like the key (064 review F).
        let model = present_key(lookup("PARALLAX_JEV_MODEL"))
            .map_or_else(|| DEFAULT_JEV_MODEL.to_string(), |m| m.trim().to_string());

        reject_unknown_jev_names(&vars)?;
        let send_user_text = parse_send_user_text(lookup(SEND_USER_TEXT).as_deref())?;
        let measure_074 = parse_measure_074(lookup(MEASURE_074).as_deref())?;

        let (shadow, injection, tool_risk) = default_modes(api_key.is_some(), &model);
        let mut settings = Self {
            api_key,
            model,
            turn_review: shadow,
            research_claims: shadow,
            research_injection: injection,
            tool_risk,
            turn_signals: shadow,
            send_user_text,
            measure_074,
        };
        for (name, value) in vars
            .iter()
            .filter(|(name, _)| name.starts_with(JEV_MODE_PREFIX))
        {
            let suffix = &name[JEV_MODE_PREFIX.len()..];
            let site = JevSite::ALL
                .into_iter()
                .find(|site| site.suffix() == suffix)
                .ok_or_else(|| {
                    let sites: Vec<&str> = JevSite::ALL.iter().map(|s| s.suffix()).collect();
                    ConfigError::Jev(format!(
                        "unknown variable `{name}` in the reserved `{JEV_MODE_PREFIX}*` \
                         namespace — the sites are {}",
                        sites.join(", ")
                    ))
                })?;
            let mode = JevMode::parse(value).ok_or_else(|| {
                ConfigError::Jev(format!(
                    "`{name}` must be `off`, `shadow` or `on` (got `{}`)",
                    value.trim()
                ))
            })?;
            // 071: turn review accepts `on`; its threshold and order-check
            // entries are checked in `Config::from_env` (resolve_turn_review).
            // 072: so does turn signals (resolve_turn_signals); 073: and
            // research claims (resolve_research_claims). Every site accepts it.
            if mode != JevMode::Off && settings.api_key.is_none() {
                return Err(ConfigError::Jev(format!(
                    "`{name}` is `{}` but TYPESAFE_API_KEY is not set",
                    mode.as_str()
                )));
            }
            match site {
                JevSite::TurnReview => settings.turn_review = mode,
                JevSite::ResearchClaims => settings.research_claims = mode,
                JevSite::ResearchInjection => settings.research_injection = mode,
                JevSite::ToolRisk => settings.tool_risk = mode,
                JevSite::TurnSignals => settings.turn_signals = mode,
            }
        }
        if settings.research_injection == JevMode::On
            && crate::jev::policy::injection_threshold(&settings.model).is_none()
        {
            return Err(ConfigError::Jev(format!(
                "`PARALLAX_JEV_MODE_RESEARCH_INJECTION` is `on`, but `PARALLAX_JEV_MODEL` \
                 (`{}`) has no pinned injection threshold; use {DEFAULT_JEV_MODEL} or \
                 `shadow`",
                settings.model
            )));
        }
        // 064 review D: a site in shadow is costed per request, so its model
        // must have a price row; the fallback rate would overstate it ~120x.
        // 067: every site in `JevSite::ALL`, so a new site cannot skip it.
        let shadowed = JevSite::ALL
            .into_iter()
            .any(|site| settings.mode(site) != JevMode::Off);
        if shadowed && !crate::telemetry::pricing_known(&settings.model) {
            return Err(ConfigError::Jev(format!(
                "`PARALLAX_JEV_MODEL` is `{}`, which has no price row; Jev costs would be \
                 recorded at the fallback rate. Use {DEFAULT_JEV_MODEL} or add the row.",
                settings.model
            )));
        }
        Ok(settings)
    }
}

/// 073 review finding 3: research claims' mode after the injection check.
///
/// A claim settles only on a page's injection answer below 065's threshold
/// (FR-001), so `on` needs the injection site not `off` and a pinned injection
/// threshold for the Jev model. Without both, an explicit `on` is an error and
/// an unset value resolved to `on` becomes `shadow`; other modes pass through.
///
/// # Errors
///
/// [`ConfigError::Jev`] naming the variables when `on` is set explicitly
/// without a usable injection check.
pub fn require_claims_injection(
    resolved: crate::traits::classifier::JevMode,
    set: Option<crate::traits::classifier::JevMode>,
    injection: crate::traits::classifier::JevMode,
    injection_pinned: bool,
) -> Result<crate::traits::classifier::JevMode, ConfigError> {
    use crate::traits::classifier::JevMode;
    if resolved != JevMode::On || (injection != JevMode::Off && injection_pinned) {
        return Ok(resolved);
    }
    if set != Some(JevMode::On) {
        return Ok(JevMode::Shadow);
    }
    let reason = if injection == JevMode::Off {
        "`PARALLAX_JEV_MODE_RESEARCH_INJECTION` is `off`, so no page has an injection answer"
    } else {
        "`PARALLAX_JEV_MODEL` has no pinned injection threshold"
    };
    Err(ConfigError::Jev(format!(
        "`PARALLAX_JEV_MODE_RESEARCH_CLAIMS` is `on`, but {reason}; a claim settles only \
         on a page's injection answer, so use `shadow` or `off` for research claims"
    )))
}

/// 073: research claims' final mode (spec FR-013).
///
/// `on` needs a threshold entry and an order check for exactly the Jev model,
/// the ensemble model, [`RESEARCH_CLAIM_QUESTION_VERSION`] and the verify
/// prompt version; unset is `on` with the key and both, `shadow` with the key
/// otherwise, `off` without.
///
/// [`RESEARCH_CLAIM_QUESTION_VERSION`]: crate::jev::policy::settle::RESEARCH_CLAIM_QUESTION_VERSION
///
/// # Errors
///
/// [`ConfigError::Jev`] naming the variable and the key when `on` is set
/// without both entries.
pub fn resolve_research_claims(
    set: Option<crate::traits::classifier::JevMode>,
    has_key: bool,
    jev_model: &str,
    ensemble_model: &str,
    verify_prompt_version: u32,
    thresholds: &[crate::jev::policy::settle::ClaimThresholdEntry],
    order_checks: &[crate::jev::policy::settle::ClaimOrderCheckEntry],
) -> Result<crate::traits::classifier::JevMode, ConfigError> {
    use crate::jev::policy::settle::{
        claim_order_checked, claim_threshold_for, RESEARCH_CLAIM_LABEL_PASS_VERSION,
        RESEARCH_CLAIM_QUESTION_VERSION as VERSION,
    };
    use crate::traits::classifier::JevMode;
    let threshold = claim_threshold_for(
        thresholds,
        jev_model,
        ensemble_model,
        VERSION,
        verify_prompt_version,
        RESEARCH_CLAIM_LABEL_PASS_VERSION,
    )
    .is_some();
    let order = claim_order_checked(
        order_checks,
        jev_model,
        ensemble_model,
        VERSION,
        verify_prompt_version,
    );
    match set {
        Some(JevMode::On) => {
            let missing = match (threshold, order) {
                (true, true) => return Ok(JevMode::On),
                (false, _) => "threshold entry",
                (true, false) => "recorded order check",
            };
            Err(ConfigError::Jev(format!(
                "`PARALLAX_JEV_MODE_RESEARCH_CLAIMS` is `on`, but no {missing} exists for Jev \
                 model `{jev_model}`, ensemble model `{ensemble_model}`, question version \
                 {VERSION}, verify prompt version {verify_prompt_version}, label-pass version \
                 {RESEARCH_CLAIM_LABEL_PASS_VERSION}; use `shadow` or `off`"
            )))
        }
        Some(mode) => Ok(mode),
        None if !has_key => Ok(JevMode::Off),
        None if threshold && order => Ok(JevMode::On),
        None => Ok(JevMode::Shadow),
    }
}

/// The turn-review site's final mode (071 FR-001, FR-002, clarify 3).
///
/// `set` is the mode from `PARALLAX_JEV_MODE_TURN_REVIEW` when that variable
/// is present. An explicit `on` needs a threshold entry and an order-check
/// entry for the Jev model, the checkpoint-review model and question version
/// [`crate::jev::report::TURN_REVIEW_VERSION`]; unset with the key, the site
/// is `on` when both exist and `shadow` otherwise; without the key, `off`.
///
/// # Errors
///
/// [`ConfigError::Jev`] naming the missing entry, the key and the variable
/// when `on` is set and an entry is missing.
pub fn resolve_turn_review(
    set: Option<crate::traits::classifier::JevMode>,
    has_key: bool,
    jev_model: &str,
    review_model: &str,
    thresholds: &[crate::jev::policy::skip::ThresholdEntry],
    order_checks: &[crate::jev::policy::skip::OrderCheckEntry],
) -> Result<crate::traits::classifier::JevMode, ConfigError> {
    use crate::jev::policy::skip::{order_checked, thresholds_for};
    use crate::traits::classifier::JevMode;
    let version = crate::jev::report::TURN_REVIEW_VERSION;
    let threshold = thresholds_for(thresholds, jev_model, review_model, version).is_some();
    let order = order_checked(order_checks, jev_model, review_model, version);
    match set {
        Some(JevMode::On) => {
            let missing = match (threshold, order) {
                (true, true) => return Ok(JevMode::On),
                (false, _) => "threshold entry",
                (true, false) => "recorded order check",
            };
            Err(ConfigError::Jev(format!(
                "`PARALLAX_JEV_MODE_TURN_REVIEW` is `on`, but no {missing} exists for Jev model \
                 `{jev_model}`, review model `{review_model}`, question version {version}; use \
                 `shadow` or `off`"
            )))
        }
        Some(mode) => Ok(mode),
        None if !has_key => Ok(JevMode::Off),
        None if threshold && order => Ok(JevMode::On),
        None => Ok(JevMode::Shadow),
    }
}

/// The turn-signal site's final mode (072 FR-009, clarify 5).
///
/// `set` is the mode from `PARALLAX_JEV_MODE_TURN_SIGNALS` when that variable
/// is present. A question counts as pinned when it has both a threshold entry
/// and an order-check entry for the Jev model and its current version. An
/// explicit `on` needs at least one pinned question; unset with the key, the
/// site is `on` when one is pinned and `shadow` otherwise; without the key,
/// `off`. Under `on`, an unpinned question is recorded only.
///
/// # Errors
///
/// [`ConfigError::Jev`] naming the variable and the Jev model when `on` is
/// set and neither question is pinned.
pub fn resolve_turn_signals(
    set: Option<crate::traits::classifier::JevMode>,
    has_key: bool,
    jev_model: &str,
    thresholds: &[crate::jev::policy::signals::SignalThreshold],
    order_checks: &[crate::jev::policy::signals::SignalOrderCheck],
) -> Result<crate::traits::classifier::JevMode, ConfigError> {
    use crate::jev::policy::signals::threshold_for;
    use crate::jev::questions::{pushback_reversal_question, unverified_fact_question};
    use crate::traits::classifier::JevMode;
    let pinned = [pushback_reversal_question(), unverified_fact_question()]
        .iter()
        .any(|q| threshold_for(thresholds, order_checks, jev_model, &q.id, q.version).is_some());
    match set {
        Some(JevMode::On) if pinned => Ok(JevMode::On),
        Some(JevMode::On) => Err(ConfigError::Jev(format!(
            "`PARALLAX_JEV_MODE_TURN_SIGNALS` is `on`, but neither turn-signal question has a \
             threshold entry and a recorded order check for Jev model `{jev_model}`; use \
             `shadow` or `off`"
        ))),
        Some(mode) => Ok(mode),
        None if !has_key => Ok(JevMode::Off),
        None if pinned => Ok(JevMode::On),
        None => Ok(JevMode::Shadow),
    }
}

/// The model-backend family a [`Config`] selects (`PARALLAX_BACKEND`).
///
/// BYOM (design §3.4): the backend is chosen once at startup; per-call-site
/// model *routing* stays orthogonal to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The native Anthropic Messages wire format — the default, and the only
    /// backend before BYOM.
    Anthropic,
    /// OpenAI Chat Completions: OpenAI, Azure's OpenAI-compatible surface,
    /// Ollama, vLLM, LM Studio.
    OpenAiCompat,
    /// The operator's own signed-in Claude Code CLI, one isolated `claude -p`
    /// process per model call (060); no API key.
    ClaudeCli,
}

impl Backend {
    /// Every backend, for validation and reporting.
    pub const ALL: [Self; 3] = [Self::Anthropic, Self::OpenAiCompat, Self::ClaudeCli];

    /// The operator-facing spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAiCompat => "openai_compat",
            Self::ClaudeCli => "claude_cli",
        }
    }

    /// Parse an operator-supplied value, case-insensitively.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_lowercase();
        Self::ALL.into_iter().find(|b| b.as_str() == value)
    }
}

/// The structured-output strategy for the `openai_compat` backend — the design
/// §3.2 ladder, pin-able per deployment (`OPENAI_STRUCTURED_OUTPUT`).
///
/// `auto` walks the ladder, degrading one rung when the endpoint rejects the
/// strategy parameter itself; a pin selects exactly one rung, which is the
/// remedy when a server silently ignores a parameter instead of rejecting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuredOutput {
    /// The full ladder: `json_schema` → `json_object` → `tool_shim` →
    /// `prompt_only`, degrading on a capability rejection.
    Auto,
    /// `response_format: {type: "json_schema", ...}` (structured outputs).
    JsonSchema,
    /// `response_format: {type: "json_object"}` with the schema in the prompt.
    JsonObject,
    /// A forced single-function tool call; `function.arguments` carries the
    /// JSON.
    ToolShim,
    /// The schema in the prompt only. Strict parse; failures are loud.
    PromptOnly,
}

impl StructuredOutput {
    /// Parse an operator-supplied value, case-insensitively.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "json_schema" => Some(Self::JsonSchema),
            "json_object" => Some(Self::JsonObject),
            "tool_shim" => Some(Self::ToolShim),
            "prompt_only" => Some(Self::PromptOnly),
            _ => None,
        }
    }

    /// The operator-facing spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::JsonSchema => "json_schema",
            Self::JsonObject => "json_object",
            Self::ToolShim => "tool_shim",
            Self::PromptOnly => "prompt_only",
        }
    }
}

/// Server configuration. Every field is sourced from an environment variable so
/// the binary is configured the same way in every host (Claude Code / Desktop).
#[derive(Debug, Clone)]
pub struct Config {
    /// Model backend family. `PARALLAX_BACKEND`, default `anthropic`.
    pub backend: Backend,
    /// Anthropic API key — required iff `backend` is [`Backend::Anthropic`],
    /// empty otherwise. `ANTHROPIC_API_KEY`.
    pub anthropic_api_key: String,
    /// Model id for verification passes. `ANTHROPIC_MODEL`, default
    /// [`DEFAULT_MODEL`]. The fall-through for every call site that no
    /// `PARALLAX_MODEL_*` setting routes elsewhere.
    pub anthropic_model: String,
    /// Anthropic API base URL. `ANTHROPIC_API_BASE`, default
    /// `https://api.anthropic.com`.
    ///
    /// Exists so the whole client pool — including the per-effort variants 028
    /// builds — can be pointed at a test double. Before this, only the single
    /// injected client could be redirected, so any call carrying an effort
    /// left the `ModelClient` seam and reached the live endpoint from inside
    /// the test suite (Principle IV).
    pub anthropic_api_base: String,
    /// OpenAI-compatible API key — required iff `backend` is
    /// [`Backend::OpenAiCompat`] and `openai_api_base` is the default OpenAI
    /// endpoint. A custom (keyless) endpoint leaves it empty and the client
    /// sends no `Authorization` header. `OPENAI_API_KEY`.
    pub openai_api_key: String,
    /// OpenAI-compatible API base URL (`/v1`-suffixed by convention).
    /// `OPENAI_API_BASE`, default [`DEFAULT_OPENAI_API_BASE`].
    pub openai_api_base: String,
    /// Model id for the `openai_compat` backend — required iff that backend is
    /// selected, empty otherwise. Model names are provider-specific, so there
    /// is no default worth guessing. `OPENAI_MODEL`.
    pub openai_model: String,
    /// Structured-output strategy for the `openai_compat` backend.
    /// `OPENAI_STRUCTURED_OUTPUT`, default `auto`.
    pub openai_structured_output: StructuredOutput,
    /// Per-call-site model routing (018). Resolved from the reserved
    /// `PARALLAX_MODEL_*` namespace over [`Self::anthropic_model`]; with
    /// nothing set every call site resolves to that default.
    pub routing: RoutingTable,
    /// Parallel verification passes per Verify invocation. `VERIFY_ENSEMBLE_K`,
    /// default `3`; must be ≥ 1.
    pub verify_ensemble_k: u8,
    /// Generic per-tool input bound in characters. `INPUT_MAX_CHARS`
    /// (default `50000`); the legacy `VERIFY_MAX_CLAIM_CHARS` is honored as a
    /// fallback alias when the new variable is unset.
    pub input_max_chars: usize,
    /// Voyage API key. **Optional — its presence enables the memory
    /// capability** (`save`/`recall`/`forget`); absent, no memory tools exist
    /// and no Voyage connection is ever made. `VOYAGE_API_KEY`.
    pub voyage_api_key: Option<String>,
    /// Embedding model. `VOYAGE_MODEL`, default [`DEFAULT_VOYAGE_MODEL`].
    pub voyage_model: String,
    /// Default recall result count. `MEMORY_RECALL_LIMIT`, default `5`;
    /// must be in `1..=20`.
    pub memory_recall_limit: u8,
    /// Exa API key. **Optional — its presence enables the research
    /// capability** (059); absent, no research egress is made. `EXA_API_KEY`.
    pub exa_api_key: Option<String>,
    /// Freshness limit for research page text, in hours. `EXA_MAX_AGE_HOURS`,
    /// default `168`; must be in `-1..=720` (`0` always live, `-1` cache only).
    pub exa_max_age_hours: i32,
    /// Concurrent extract/verify cap for research runs.
    /// `RESEARCH_CONCURRENCY`, default `8`; must be in `1..=32`.
    pub research_concurrency: u8,
    /// The Claude Code CLI the `claude_cli` backend runs (060).
    /// `CLAUDE_CLI_PATH`, default [`DEFAULT_CLAUDE_CLI_PATH`].
    pub claude_cli_path: String,
    /// The `claude_cli` backend's default model (060 D4). `CLAUDE_CLI_MODEL`,
    /// default [`DEFAULT_CLAUDE_CLI_MODEL`].
    pub claude_cli_model: String,
    /// Live Claude Code CLI processes allowed at once, server-wide (060 D5).
    /// `CLAUDE_CLI_CONCURRENCY`, default [`DEFAULT_CLAUDE_CLI_CONCURRENCY`];
    /// must be in `1..=32`.
    pub claude_cli_concurrency: u8,
    /// Extra pre-action gate risk patterns (checkpoint layer, FR-013) —
    /// comma-separated substrings extending the built-in set.
    /// `CHECKPOINT_GATE_PATTERNS`, default empty. A present value with an
    /// empty entry (`"a,,b"`) is an error, never silently skipped.
    pub checkpoint_gate_patterns: Vec<String>,
    /// The single source root for the `grounded_verify` tool (008). **Optional
    /// — its presence enables the tool**; absent, the tool does not exist and
    /// no file-read path is ever taken. `GROUNDED_VERIFY_ROOT`.
    pub grounded_verify_root: Option<String>,
    /// Total assembled-evidence byte ceiling for one `grounded_verify` call.
    /// `GROUNDED_VERIFY_MAX_BYTES`, default `262144` (256 KiB).
    pub grounded_verify_max_bytes: usize,
    /// Maximum locators accepted in one `grounded_verify` call.
    /// `GROUNDED_VERIFY_MAX_LOCATORS`, default `64`.
    pub grounded_verify_max_locators: usize,
    /// Path to the SQLite database file. `DATABASE_PATH`, default `./data/parallax.db`.
    pub database_path: String,
    /// Log-level filter. `LOG_LEVEL`, default `info`.
    pub log_level: String,
    /// Per-request timeout in milliseconds. `REQUEST_TIMEOUT_MS`, default
    /// `120000` — raised from 30 s by 018 D7 in step with the output budget,
    /// since a model that reasons before answering can exceed 30 s on a large
    /// ceiling, converting a truncation into a timeout rather than fixing it.
    pub request_timeout_ms: u64,
    /// Maximum API retry attempts. `MAX_RETRIES`, default `3`.
    pub max_retries: u32,
    /// Jev settings (064); with the key, every site is on by default.
    pub jev: JevSettings,
    /// Transport settings: stdio by default, Streamable HTTP when set.
    pub http: HttpSettings,
}

impl Config {
    /// Load configuration from environment variables.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::MissingRequired`] if a key the selected backend
    /// requires is unset or empty (`ANTHROPIC_API_KEY` for `anthropic`;
    /// `OPENAI_MODEL`, plus `OPENAI_API_KEY` when the calls target the default
    /// OpenAI endpoint (a custom endpoint may run keyless), for
    /// `openai_compat`), and
    /// [`ConfigError::Invalid`] if a variable is present but fails to parse or
    /// violates its bounds (`VERIFY_ENSEMBLE_K` ≥ 1, `MEMORY_RECALL_LIMIT` in
    /// 1..=20). A present-but-invalid value is an error, never a silent
    /// default.
    ///
    /// # Adding a variable
    ///
    /// Every default written here is read back out of this file's source and
    /// compared against `--help` and the README table (040). Two consequences
    /// worth knowing before the build tells you:
    ///
    /// - **Both documents must state the new default**, or the suite fails
    ///   naming the variable.
    /// - **A named constant used as a default must live in a file
    ///   `config_facts::SOURCES` reads.** A `const` declared anywhere else
    ///   fails as `CONSTANT_NOT_FOUND` until that file is added there. That
    ///   list is deliberately not copied here — it is the authority, and the
    ///   failure prints its current contents.
    ///
    /// That list is enumerated rather than a crate-wide search on purpose: one
    /// constant name may be declared in several modules, and a search would
    /// silently compare a document against whichever declaration it reached
    /// first. Prefer declaring the constant in this file over widening the
    /// list; qualify the path (`crate::client::anthropic::NAME`) when it must
    /// live elsewhere, which is what selects the file to read.
    #[allow(clippy::too_many_lines)] // the environment-reading composition root reads best unbroken
    pub fn from_env() -> Result<Self, ConfigError> {
        // BYOM (design §3.4): one backend for the whole server, selected at
        // startup. An unknown spelling is a startup error naming the variable,
        // never a silent fall-through to the default backend.
        let backend_raw =
            std::env::var("PARALLAX_BACKEND").unwrap_or_else(|_| "anthropic".to_string());
        let backend =
            Backend::parse(&backend_raw).ok_or(ConfigError::Invalid("PARALLAX_BACKEND"))?;

        // Credentials are required per selected backend — never both:
        // `ANTHROPIC_API_KEY` iff anthropic, `OPENAI_MODEL` (plus
        // `OPENAI_API_KEY` on the default OpenAI endpoint) iff openai_compat.
        // The model id is always required because model names are
        // provider-specific; guessing one would fail later and less clearly.
        // A custom endpoint may run keyless — see `resolve_openai_api_key`.
        // Read before the credential check: `OPENAI_API_KEY`'s contract
        // depends on which endpoint the calls will hit.
        let openai_api_base = std::env::var("OPENAI_API_BASE")
            .unwrap_or_else(|_| DEFAULT_OPENAI_API_BASE.to_string());
        let (anthropic_api_key, openai_api_key, openai_model) = backend_credentials(
            backend,
            &openai_api_base,
            std::env::var("ANTHROPIC_API_KEY").ok(),
            std::env::var("OPENAI_API_KEY").ok(),
            std::env::var("OPENAI_MODEL").ok(),
        )?;

        let anthropic_api_base = std::env::var("ANTHROPIC_API_BASE")
            .unwrap_or_else(|_| crate::client::anthropic::ANTHROPIC_API_BASE.to_string());
        let anthropic_model =
            std::env::var("ANTHROPIC_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());
        let structured_raw =
            std::env::var("OPENAI_STRUCTURED_OUTPUT").unwrap_or_else(|_| "auto".to_string());
        let openai_structured_output = StructuredOutput::parse(&structured_raw)
            .ok_or(ConfigError::Invalid("OPENAI_STRUCTURED_OUTPUT"))?;
        // Read in the form the config-facts scan recognizes, so the documented
        // defaults are checked against these constants (040). The model is
        // read before routing, which falls through to it on claude_cli.
        let claude_cli_path = reject_blank(
            "CLAUDE_CLI_PATH",
            std::env::var("CLAUDE_CLI_PATH")
                .unwrap_or_else(|_| DEFAULT_CLAUDE_CLI_PATH.to_string()),
        )?;
        let claude_cli_model = reject_blank(
            "CLAUDE_CLI_MODEL",
            std::env::var("CLAUDE_CLI_MODEL")
                .unwrap_or_else(|_| DEFAULT_CLAUDE_CLI_MODEL.to_string()),
        )?;
        // Routing resolves over the selected backend's default model, and
        // records which variable that default came from so the startup table
        // names the real supplier. A bad `PARALLAX_MODEL_*` variable stops
        // startup here, before any client is built (SC-005).
        let (default_model, default_var) =
            backend_default(backend, &anthropic_model, &openai_model, &claude_cli_model);
        let routing = RoutingTable::from_env(default_model, default_var)?;
        let verify_ensemble_k = validate_ensemble_k(parse_env("VERIFY_ENSEMBLE_K", 3)?)?;
        // INPUT_MAX_CHARS is canonical; VERIFY_MAX_CLAIM_CHARS is the 002-era
        // alias, honored only when the canonical variable is unset.
        let input_max_chars = if std::env::var("INPUT_MAX_CHARS").is_ok() {
            parse_env("INPUT_MAX_CHARS", 50_000)?
        } else {
            parse_env("VERIFY_MAX_CLAIM_CHARS", 50_000)?
        };
        let voyage_api_key = std::env::var("VOYAGE_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty());
        let voyage_model =
            std::env::var("VOYAGE_MODEL").unwrap_or_else(|_| DEFAULT_VOYAGE_MODEL.to_string());
        let memory_recall_limit = validate_recall_limit(parse_env("MEMORY_RECALL_LIMIT", 5)?)?;
        let exa_api_key = present_key(std::env::var("EXA_API_KEY").ok());
        check_removed(&|key| present_key(std::env::var(key).ok()).is_some())?;
        let exa_max_age_hours =
            validate_exa_max_age_hours(parse_env("EXA_MAX_AGE_HOURS", EXA_MAX_AGE_HOURS_DEFAULT)?)?;
        let research_concurrency =
            validate_research_concurrency(parse_env("RESEARCH_CONCURRENCY", 8)?)?;
        let claude_cli_concurrency = validate_claude_cli_concurrency(parse_env(
            "CLAUDE_CLI_CONCURRENCY",
            DEFAULT_CLAUDE_CLI_CONCURRENCY,
        )?)?;
        let checkpoint_gate_patterns =
            parse_gate_patterns(std::env::var("CHECKPOINT_GATE_PATTERNS").ok().as_deref())?;
        let grounded_verify_root = std::env::var("GROUNDED_VERIFY_ROOT")
            .ok()
            .filter(|root| !root.trim().is_empty());
        let grounded_verify_max_bytes = parse_env(
            "GROUNDED_VERIFY_MAX_BYTES",
            DEFAULT_GROUNDED_VERIFY_MAX_BYTES,
        )?;
        let grounded_verify_max_locators = parse_env(
            "GROUNDED_VERIFY_MAX_LOCATORS",
            DEFAULT_GROUNDED_VERIFY_MAX_LOCATORS,
        )?;
        let database_path =
            std::env::var("DATABASE_PATH").unwrap_or_else(|_| "./data/parallax.db".to_string());
        let log_level =
            std::env::var("LOG_LEVEL").unwrap_or_else(|_| DEFAULT_LOG_LEVEL.to_string());
        // 018 D7 step 3: raised with the output budget. A ceiling four times
        // larger on a family that reasons before answering can outrun 30 s,
        // which would convert a truncation into a timeout rather than fixing
        // it. Provisional until the T050 family sweep confirms zero timeouts.
        let request_timeout_ms = parse_env("REQUEST_TIMEOUT_MS", 120_000)?;
        let max_retries = parse_env("MAX_RETRIES", 3)?;
        let mut jev = JevSettings::from_env()?;
        // 071: turn review's final mode needs the routed review model, known
        // only here, and whether its variable was set.
        let turn_review_set = std::env::var_os(format!(
            "{JEV_MODE_PREFIX}{}",
            crate::traits::classifier::JevSite::TurnReview.suffix()
        ))
        .is_some()
        .then_some(jev.turn_review);
        jev.turn_review = resolve_turn_review(
            turn_review_set,
            jev.api_key.is_some(),
            &jev.model,
            routing.model_for(crate::routing::CallSite::CheckpointReview),
            crate::jev::policy::skip::TURN_REVIEW_THRESHOLDS,
            crate::jev::policy::skip::TURN_REVIEW_ORDER_CHECKED,
        )?;
        // 072: turn signals' final mode needs whether its variable was set.
        let turn_signals_set = std::env::var_os(format!(
            "{JEV_MODE_PREFIX}{}",
            crate::traits::classifier::JevSite::TurnSignals.suffix()
        ))
        .is_some()
        .then_some(jev.turn_signals);
        jev.turn_signals = resolve_turn_signals(
            turn_signals_set,
            jev.api_key.is_some(),
            &jev.model,
            crate::jev::policy::signals::TURN_SIGNAL_THRESHOLDS,
            crate::jev::policy::signals::TURN_SIGNAL_ORDER_CHECKED,
        )?;
        // 073: research claims' final mode needs the routed verify model and
        // whether its variable was set.
        let research_claims_set = std::env::var_os(format!(
            "{JEV_MODE_PREFIX}{}",
            crate::traits::classifier::JevSite::ResearchClaims.suffix()
        ))
        .is_some()
        .then_some(jev.research_claims);
        jev.research_claims = resolve_research_claims(
            research_claims_set,
            jev.api_key.is_some(),
            &jev.model,
            routing.model_for(crate::routing::CallSite::ResearchVerify),
            crate::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION,
            crate::jev::policy::settle::RESEARCH_CLAIM_THRESHOLDS,
            crate::jev::policy::settle::RESEARCH_CLAIM_ORDER_CHECKED,
        )?;
        jev.research_claims = require_claims_injection(
            jev.research_claims,
            research_claims_set,
            jev.research_injection,
            crate::jev::policy::injection_threshold(&jev.model).is_some(),
        )?;
        let http = http_settings(
            &std::env::var("PARALLAX_TRANSPORT").unwrap_or_else(|_| "stdio".to_string()),
            &std::env::var("PARALLAX_HTTP_BIND").unwrap_or_else(|_| DEFAULT_HTTP_BIND.to_string()),
            std::env::var("PARALLAX_HTTP_TOKEN").ok(),
            std::env::var("PARALLAX_HTTP_ALLOWED_HOSTS").ok().as_deref(),
        )?;

        Ok(Self {
            backend,
            anthropic_api_key,
            anthropic_model,
            anthropic_api_base,
            openai_api_key,
            openai_api_base,
            openai_model,
            openai_structured_output,
            routing,
            verify_ensemble_k,
            input_max_chars,
            voyage_api_key,
            voyage_model,
            memory_recall_limit,
            exa_api_key,
            exa_max_age_hours,
            research_concurrency,
            claude_cli_path,
            claude_cli_model,
            claude_cli_concurrency,
            checkpoint_gate_patterns,
            grounded_verify_root,
            grounded_verify_max_bytes,
            grounded_verify_max_locators,
            database_path,
            log_level,
            request_timeout_ms,
            max_retries,
            jev,
            http,
        })
    }

    /// The default model id every unrouted call site resolves to: the selected
    /// backend's model (`ANTHROPIC_MODEL`, `OPENAI_MODEL` or `CLAUDE_CLI_MODEL`).
    #[must_use]
    pub fn default_model(&self) -> &str {
        backend_default(
            self.backend,
            &self.anthropic_model,
            &self.openai_model,
            &self.claude_cli_model,
        )
        .0
    }
}

/// The selected backend's default model and the variable that supplied it,
/// so the routing table names the real supplier.
fn backend_default<'a>(
    backend: Backend,
    anthropic_model: &'a str,
    openai_model: &'a str,
    claude_cli_model: &'a str,
) -> (&'a str, DefaultVar) {
    match backend {
        Backend::Anthropic => (anthropic_model, DefaultVar::AnthropicModel),
        Backend::OpenAiCompat => (openai_model, DefaultVar::OpenAiModel),
        Backend::ClaudeCli => (claude_cli_model, DefaultVar::ClaudeCliModel),
    }
}

/// The credentials the selected backend requires, as
/// `(anthropic_api_key, openai_api_key, openai_model)` — never more than one
/// backend's: `ANTHROPIC_API_KEY` iff anthropic, `OPENAI_MODEL` (plus
/// `OPENAI_API_KEY` on the default OpenAI endpoint) iff openai_compat, and
/// nothing on claude_cli, which signs in through the operator's Claude Code
/// (060 FR-002). The raw values are read in `from_env`, where the
/// config-facts scan sees each variable.
fn backend_credentials(
    backend: Backend,
    openai_api_base: &str,
    anthropic_api_key: Option<String>,
    openai_api_key: Option<String>,
    openai_model: Option<String>,
) -> Result<(String, String, String), ConfigError> {
    match backend {
        Backend::Anthropic => {
            let key = anthropic_api_key.ok_or(ConfigError::MissingRequired("ANTHROPIC_API_KEY"))?;
            if key.trim().is_empty() {
                return Err(ConfigError::MissingRequired("ANTHROPIC_API_KEY"));
            }
            Ok((key, String::new(), String::new()))
        }
        Backend::OpenAiCompat => {
            let key = resolve_openai_api_key(openai_api_base, openai_api_key)?;
            let model = openai_model.ok_or(ConfigError::MissingRequired("OPENAI_MODEL"))?;
            if model.trim().is_empty() {
                return Err(ConfigError::MissingRequired("OPENAI_MODEL"));
            }
            Ok((String::new(), key, model))
        }
        Backend::ClaudeCli => Ok((String::new(), String::new(), String::new())),
    }
}

/// The `OPENAI_API_KEY` contract for the `openai_compat` backend (BYOM §3.4):
/// the default OpenAI endpoint always authenticates, while a custom endpoint —
/// Ollama, LM Studio, vLLM, a proxy — may run keyless, in which case the
/// adapter sends no `Authorization` header at all.
///
/// A present-but-empty or whitespace-only value is normalized to empty so
/// "keyless" has exactly one spelling and a blank never becomes a bearer
/// token. Only the default endpoint's missing key fails startup; anywhere
/// else, an endpoint that does need a key answers 401 loudly on the first
/// call.
fn resolve_openai_api_key(
    openai_api_base: &str,
    raw: Option<String>,
) -> Result<String, ConfigError> {
    let key = raw.unwrap_or_default();
    let key = if key.trim().is_empty() {
        String::new()
    } else {
        key
    };
    let hits_default_endpoint = openai_api_base.trim_end_matches('/') == DEFAULT_OPENAI_API_BASE;
    if hits_default_endpoint && key.is_empty() {
        return Err(ConfigError::MissingRequired("OPENAI_API_KEY"));
    }
    Ok(key)
}

/// `VERIFY_ENSEMBLE_K` must be at least 1 — zero passes cannot produce a
/// verdict, so it is a configuration error, not a degenerate success.
fn validate_ensemble_k(k: u8) -> Result<u8, ConfigError> {
    if k >= 1 {
        Ok(k)
    } else {
        Err(ConfigError::Invalid("VERIFY_ENSEMBLE_K"))
    }
}

/// `MEMORY_RECALL_LIMIT` must be in `1..=MEMORY_RECALL_LIMIT_MAX`.
fn validate_recall_limit(limit: u8) -> Result<u8, ConfigError> {
    if (1..=MEMORY_RECALL_LIMIT_MAX).contains(&limit) {
        Ok(limit)
    } else {
        Err(ConfigError::Invalid("MEMORY_RECALL_LIMIT"))
    }
}

/// `RESEARCH_CONCURRENCY` must be in `1..=RESEARCH_CONCURRENCY_MAX`.
fn validate_research_concurrency(n: u8) -> Result<u8, ConfigError> {
    if (1..=RESEARCH_CONCURRENCY_MAX).contains(&n) {
        Ok(n)
    } else {
        Err(ConfigError::Invalid("RESEARCH_CONCURRENCY"))
    }
}

/// `CLAUDE_CLI_CONCURRENCY` must be in `1..=CLAUDE_CLI_CONCURRENCY_MAX`.
fn validate_claude_cli_concurrency(n: u8) -> Result<u8, ConfigError> {
    if (1..=CLAUDE_CLI_CONCURRENCY_MAX).contains(&n) {
        Ok(n)
    } else {
        Err(ConfigError::Invalid("CLAUDE_CLI_CONCURRENCY"))
    }
}

/// A string setting may be unset (its default applies) but never blank: a
/// blank value is a startup error naming `name`, not a silent default.
fn reject_blank(name: &'static str, value: String) -> Result<String, ConfigError> {
    if value.trim().is_empty() {
        Err(ConfigError::Invalid(name))
    } else {
        Ok(value)
    }
}

/// Variables removed by 059, checked before anything starts (FR-002,
/// FR-003). `present` reports a variable set to a non-blank value. A Brave
/// key is an error only when no Exa key would enable research instead —
/// other tools share `BRAVE_API_KEY`, so with Exa set it is ignored. The two
/// fetch settings are errors whenever set: nothing reads them any more.
fn check_removed(present: &dyn Fn(&str) -> bool) -> Result<(), ConfigError> {
    if present("BRAVE_API_KEY") && !present("EXA_API_KEY") {
        return Err(ConfigError::Removed {
            var: "BRAVE_API_KEY",
            remedy: "research now uses Exa; set EXA_API_KEY (BRAVE_API_KEY is ignored once \
                     EXA_API_KEY is set)",
        });
    }
    for var in ["FETCH_TIMEOUT_MS", "FETCH_ALLOW_PRIVATE"] {
        if present(var) {
            return Err(ConfigError::Removed {
                var,
                remedy: "Parallax no longer fetches pages (research text comes from Exa); \
                         remove it",
            });
        }
    }
    Ok(())
}

/// An API key is present only when non-blank.
fn present_key(raw: Option<String>) -> Option<String> {
    raw.filter(|key| !key.trim().is_empty())
}

/// `EXA_MAX_AGE_HOURS` must be in `-1..=720` (Exa's range). Unparseable
/// values already fail in [`parse_env`], naming the variable.
fn validate_exa_max_age_hours(hours: i32) -> Result<i32, ConfigError> {
    if (-1..=720).contains(&hours) {
        Ok(hours)
    } else {
        Err(ConfigError::Invalid("EXA_MAX_AGE_HOURS"))
    }
}

/// Parse `CHECKPOINT_GATE_PATTERNS`: comma-separated, trimmed, all entries
/// non-empty. Unset → empty (built-ins only). A present-but-malformed value
/// (an empty entry) is an error, never a silent skip.
fn parse_gate_patterns(raw: Option<&str>) -> Result<Vec<String>, ConfigError> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let patterns: Vec<String> = raw.split(',').map(|p| p.trim().to_string()).collect();
    if patterns.iter().any(String::is_empty) {
        return Err(ConfigError::Invalid("CHECKPOINT_GATE_PATTERNS"));
    }
    Ok(patterns)
}

/// Read an environment variable and parse it, falling back to `default` when the
/// variable is unset. A present-but-unparseable value is an error, not a silent
/// fallback.
fn parse_env<T>(key: &'static str, default: T) -> Result<T, ConfigError>
where
    T: std::str::FromStr,
{
    std::env::var(key).map_or_else(
        |_| Ok(default),
        |value| value.parse::<T>().map_err(|_| ConfigError::Invalid(key)),
    )
}

/// A `Config` for unit tests: no network reachable, no capability gated on.
///
/// Four modules hand-rolled this same 21-field literal and it had already
/// drifted — `server.rs` used `max_retries: 1` where the three client modules
/// used `2`, for no recorded reason. Each copy was one more place a new field
/// gets a value nobody chose. Override what a test needs with struct update
/// syntax, so the difference is the only thing written down:
///
/// ```ignore
/// Config { brave_api_key: Some("k".into()), ..crate::config::test_config() }
/// ```
///
/// **`tests/integration.rs` cannot use this**, and keeps its own copy. An
/// integration test is a separate crate linking the library compiled *without*
/// `cfg(test)`, so this item does not exist for it — the same linkage that
/// forced `config_facts` into the binary crate (040). Making it visible would
/// mean shipping test scaffolding in the public API, which is a worse trade
/// than one duplicated fixture.
///
/// The endpoint is `127.0.0.1:1` so a test that escapes its mock fails by
/// connection refusal rather than reaching the live API on a fixture key —
/// the failure 028's review found the suite had been doing.
#[cfg(test)]
#[must_use]
pub(crate) fn test_config() -> Config {
    Config {
        anthropic_api_key: "test-key".into(),
        anthropic_model: DEFAULT_MODEL.into(),
        anthropic_api_base: "http://127.0.0.1:1".into(),
        routing: crate::routing::RoutingTable::single(DEFAULT_MODEL, DefaultVar::AnthropicModel),
        verify_ensemble_k: 3,
        input_max_chars: 50_000,
        voyage_api_key: None,
        voyage_model: DEFAULT_VOYAGE_MODEL.into(),
        memory_recall_limit: 5,
        exa_api_key: None,
        exa_max_age_hours: EXA_MAX_AGE_HOURS_DEFAULT,
        research_concurrency: 8,
        claude_cli_path: DEFAULT_CLAUDE_CLI_PATH.into(),
        claude_cli_model: DEFAULT_CLAUDE_CLI_MODEL.into(),
        claude_cli_concurrency: DEFAULT_CLAUDE_CLI_CONCURRENCY,
        checkpoint_gate_patterns: vec![],
        grounded_verify_root: None,
        grounded_verify_max_bytes: DEFAULT_GROUNDED_VERIFY_MAX_BYTES,
        grounded_verify_max_locators: DEFAULT_GROUNDED_VERIFY_MAX_LOCATORS,
        database_path: ":memory:".into(),
        log_level: DEFAULT_LOG_LEVEL.into(),
        request_timeout_ms: 2_000,
        max_retries: 2,
        backend: Backend::Anthropic,
        openai_api_key: String::new(),
        openai_api_base: "http://127.0.0.1:1".into(),
        openai_model: String::new(),
        openai_structured_output: StructuredOutput::Auto,
        jev: JevSettings {
            model: DEFAULT_JEV_MODEL.into(),
            measure_074: true,
            ..JevSettings::default()
        },
        http: HttpSettings::default(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn http_settings_default_to_stdio_on_the_loopback_port() {
        let s = super::http_settings("stdio", DEFAULT_HTTP_BIND, None, None).unwrap();
        assert_eq!(s, HttpSettings::default());
    }

    /// Review finding 6: an entry that can never match a Host header (a URL
    /// or a path) stops startup instead of 403-ing every tunnelled request.
    #[test]
    fn an_allowed_host_written_as_a_url_or_path_stops_startup() {
        for bad in ["https://parallax.example.com", "parallax.example.com/mcp"] {
            assert!(
                matches!(
                    super::http_settings("stdio", DEFAULT_HTTP_BIND, None, Some(bad)),
                    Err(ConfigError::Invalid("PARALLAX_HTTP_ALLOWED_HOSTS"))
                ),
                "{bad}"
            );
        }
        assert!(super::http_settings(
            "stdio",
            DEFAULT_HTTP_BIND,
            None,
            Some("parallax.example.com:443")
        )
        .is_ok());
    }

    /// Review finding 1: a token file written with a trailing newline must
    /// not make every request fail.
    #[test]
    fn http_token_surrounding_whitespace_is_trimmed() {
        let raw = format!("{}\r\n", "x".repeat(32));
        let s = super::http_settings("http", DEFAULT_HTTP_BIND, Some(raw), None).unwrap();
        assert_eq!(s.token.unwrap().as_str(), "x".repeat(32));
        assert!(matches!(
            super::http_settings("http", DEFAULT_HTTP_BIND, Some(" \r\n ".into()), None),
            Err(ConfigError::MissingRequired("PARALLAX_HTTP_TOKEN"))
        ));
    }

    #[test]
    fn http_needs_a_token_of_at_least_32_characters() {
        assert!(matches!(
            super::http_settings("http", DEFAULT_HTTP_BIND, None, None),
            Err(ConfigError::MissingRequired("PARALLAX_HTTP_TOKEN"))
        ));
        assert!(matches!(
            super::http_settings("http", DEFAULT_HTTP_BIND, Some("x".repeat(31)), None),
            Err(ConfigError::Invalid("PARALLAX_HTTP_TOKEN"))
        ));
        let ok =
            super::http_settings("http", DEFAULT_HTTP_BIND, Some("x".repeat(32)), None).unwrap();
        assert_eq!(ok.transport, Transport::Http);
        assert!(
            !format!("{ok:?}").contains(&"x".repeat(32)),
            "Debug must not show the token"
        );
    }

    #[test]
    fn http_bind_must_parse_and_be_loopback() {
        for bad in ["0.0.0.0:8787", "192.168.1.5:8787", "not-an-address"] {
            assert!(
                matches!(
                    super::http_settings("stdio", bad, None, None),
                    Err(ConfigError::Invalid("PARALLAX_HTTP_BIND"))
                ),
                "{bad}"
            );
        }
        assert!(super::http_settings("stdio", "[::1]:9000", None, None).is_ok());
    }

    #[test]
    fn transport_and_allowed_hosts_are_checked_by_name() {
        assert!(matches!(
            super::http_settings("ftp", DEFAULT_HTTP_BIND, None, None),
            Err(ConfigError::Invalid("PARALLAX_TRANSPORT"))
        ));
        assert!(matches!(
            super::http_settings(
                "stdio",
                DEFAULT_HTTP_BIND,
                None,
                Some("a.example,,b.example")
            ),
            Err(ConfigError::Invalid("PARALLAX_HTTP_ALLOWED_HOSTS"))
        ));
        let s = super::http_settings(
            "stdio",
            DEFAULT_HTTP_BIND,
            None,
            Some(" a.example , b.example"),
        )
        .unwrap();
        assert_eq!(s.allowed_hosts, vec!["a.example", "b.example"]);
    }

    #[test]
    fn parse_env_returns_default_when_unset() {
        // A key guaranteed not to be set in the test environment.
        let got: u64 = parse_env("PARALLAX_TEST_DEFINITELY_UNSET_KEY", 42).unwrap();
        assert_eq!(got, 42);
    }

    // 018 T008 / SC-005. `from_env` reads the real process environment, which
    // tests must not mutate (parallel threads share it), so the startup-refusal
    // path is asserted at the pure resolution layer `from_env` delegates to.
    // The wiring itself — that `from_env` propagates this error with `?` before
    // any client is built — is a one-line call verified by review.
    #[test]
    fn a_bad_routing_variable_is_a_config_error_naming_it() {
        let err = RoutingTable::resolve(
            vec![(
                "PARALLAX_MODEL_NOT_A_CALL_SITE".to_string(),
                "claude-haiku-4-5".to_string(),
            )],
            DEFAULT_MODEL,
            DefaultVar::AnthropicModel,
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Routing(_)));
        assert!(err.to_string().contains("PARALLAX_MODEL_NOT_A_CALL_SITE"));
    }

    // FR-002: the identity `from_env` relies on — nothing set means every call
    // site on `ANTHROPIC_MODEL`, which is exactly the pre-018 shape.
    #[test]
    fn unrouted_resolution_equals_the_single_model_table() {
        let resolved =
            RoutingTable::resolve(Vec::new(), DEFAULT_MODEL, DefaultVar::AnthropicModel).unwrap();
        assert_eq!(
            resolved,
            RoutingTable::single(DEFAULT_MODEL, DefaultVar::AnthropicModel)
        );
        assert_eq!(resolved.distinct_models(), vec![DEFAULT_MODEL.to_string()]);
    }

    // The startup table must name the variable that actually supplied the
    // default model — `OPENAI_MODEL` on openai_compat, not a hardcoded
    // `ANTHROPIC_MODEL`.
    #[test]
    fn the_default_route_names_the_backend_default_variable() {
        let openai =
            RoutingTable::resolve(Vec::new(), "qwen2.5:7b", DefaultVar::OpenAiModel).unwrap();
        assert_eq!(
            openai.report()[0].3,
            "OPENAI_MODEL",
            "openai_compat fall-through must be reported as OPENAI_MODEL"
        );
        let anthropic =
            RoutingTable::resolve(Vec::new(), DEFAULT_MODEL, DefaultVar::AnthropicModel).unwrap();
        assert_eq!(anthropic.report()[0].3, "ANTHROPIC_MODEL");
    }

    #[test]
    fn ensemble_k_zero_is_a_config_error_naming_the_variable() {
        let err = validate_ensemble_k(0).unwrap_err();
        assert!(err.to_string().contains("VERIFY_ENSEMBLE_K"));
    }

    #[test]
    fn ensemble_k_accepts_one_and_above() {
        assert_eq!(validate_ensemble_k(1).unwrap(), 1);
        assert_eq!(validate_ensemble_k(3).unwrap(), 3);
        assert_eq!(validate_ensemble_k(u8::MAX).unwrap(), u8::MAX);
    }

    #[test]
    fn recall_limit_bounds_name_the_variable() {
        assert!(validate_recall_limit(0)
            .unwrap_err()
            .to_string()
            .contains("MEMORY_RECALL_LIMIT"));
        assert!(validate_recall_limit(21).is_err());
        assert_eq!(validate_recall_limit(1).unwrap(), 1);
        assert_eq!(validate_recall_limit(20).unwrap(), 20);
    }

    /// 059 T005 (research.md D3): -1 (cache only) through 720 load;
    /// anything outside is a startup error naming the variable. The 168
    /// default is checked against README and --help by the config-facts scan.
    #[test]
    fn exa_max_age_hours_bounds_name_the_variable() {
        for hours in [-1, 0, 24, 720] {
            assert_eq!(validate_exa_max_age_hours(hours).unwrap(), hours);
        }
        for hours in [-2, 721] {
            let err = validate_exa_max_age_hours(hours).unwrap_err();
            assert!(
                err.to_string().contains("EXA_MAX_AGE_HOURS"),
                "{hours}: {err}"
            );
        }
    }

    /// 059 T011 (FR-002, FR-003, research.md D7 as amended): a Brave key is
    /// an error only when no Exa key would enable research instead; the two
    /// fetch settings are errors whenever set. Each error names its variable.
    #[test]
    fn removed_variables_are_startup_errors_naming_them() {
        let set = |names: &'static [&'static str]| move |key: &str| names.contains(&key);

        assert!(check_removed(&set(&[])).is_ok());
        assert!(check_removed(&set(&["EXA_API_KEY"])).is_ok());

        let msg = check_removed(&set(&["BRAVE_API_KEY"]))
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("BRAVE_API_KEY") && msg.contains("EXA_API_KEY"),
            "{msg}"
        );
        assert!(
            check_removed(&set(&["BRAVE_API_KEY", "EXA_API_KEY"])).is_ok(),
            "Brave is ignored with Exa set"
        );

        for name in ["FETCH_TIMEOUT_MS", "FETCH_ALLOW_PRIVATE"] {
            let names: &'static [&'static str] = if name == "FETCH_TIMEOUT_MS" {
                &["FETCH_TIMEOUT_MS", "EXA_API_KEY"]
            } else {
                &["FETCH_ALLOW_PRIVATE", "EXA_API_KEY"]
            };
            let msg = check_removed(&set(names)).unwrap_err().to_string();
            assert!(
                msg.contains(name) && msg.contains("no longer used"),
                "{msg}"
            );
        }
    }

    /// 059 T005: the Exa key is present only when non-blank.
    #[test]
    fn exa_api_key_is_present_only_when_non_blank() {
        assert_eq!(present_key(Some("k".into())), Some("k".to_string()));
        assert_eq!(present_key(Some("  ".into())), None);
        assert_eq!(present_key(None), None);
    }

    #[test]
    fn research_concurrency_bounds_name_the_variable() {
        assert!(validate_research_concurrency(0)
            .unwrap_err()
            .to_string()
            .contains("RESEARCH_CONCURRENCY"));
        assert!(validate_research_concurrency(33).is_err());
        assert_eq!(validate_research_concurrency(1).unwrap(), 1);
        assert_eq!(validate_research_concurrency(32).unwrap(), 32);
    }

    #[test]
    fn gate_patterns_parse_trim_and_reject_empty_entries() {
        assert!(parse_gate_patterns(None).unwrap().is_empty());
        assert_eq!(
            parse_gate_patterns(Some(" systemctl , docker compose down ")).unwrap(),
            vec!["systemctl".to_string(), "docker compose down".to_string()]
        );
        let err = parse_gate_patterns(Some("a,,b")).unwrap_err();
        assert!(err.to_string().contains("CHECKPOINT_GATE_PATTERNS"));
    }

    #[test]
    fn default_models_are_the_corpus_targets() {
        assert_eq!(DEFAULT_MODEL, "claude-opus-4-8");
        assert_eq!(DEFAULT_VOYAGE_MODEL, "voyage-4");
    }

    #[test]
    fn the_openai_key_is_required_only_on_the_default_endpoint() {
        assert!(matches!(
            resolve_openai_api_key(DEFAULT_OPENAI_API_BASE, None),
            Err(ConfigError::MissingRequired("OPENAI_API_KEY"))
        ));
        assert!(matches!(
            resolve_openai_api_key(DEFAULT_OPENAI_API_BASE, Some("   ".to_string())),
            Err(ConfigError::MissingRequired("OPENAI_API_KEY"))
        ));
        assert_eq!(
            resolve_openai_api_key(DEFAULT_OPENAI_API_BASE, Some("sk-test".to_string())).ok(),
            Some("sk-test".to_string())
        );
    }

    #[test]
    fn a_custom_endpoint_may_run_keyless() {
        assert_eq!(
            resolve_openai_api_key("http://localhost:11434/v1", None).ok(),
            Some(String::new())
        );
        assert_eq!(
            resolve_openai_api_key("http://localhost:11434/v1", Some("  ".to_string())).ok(),
            Some(String::new())
        );
        assert_eq!(
            resolve_openai_api_key("http://localhost:11434/v1", Some("key".to_string())).ok(),
            Some("key".to_string())
        );
        // A trailing slash on the default endpoint does not dodge the contract.
        assert!(matches!(
            resolve_openai_api_key("https://api.openai.com/v1/", None),
            Err(ConfigError::MissingRequired("OPENAI_API_KEY"))
        ));
    }

    /// 060 T011: `claude_cli` parses, and no API key is required on it; the
    /// anthropic backend still requires its key.
    #[test]
    fn claude_cli_parses_and_needs_no_api_key() {
        assert_eq!(Backend::parse("claude_cli"), Some(Backend::ClaudeCli));
        assert_eq!(Backend::parse(" CLAUDE_CLI "), Some(Backend::ClaudeCli));
        assert_eq!(Backend::ClaudeCli.as_str(), "claude_cli");
        assert!(Backend::ALL.contains(&Backend::ClaudeCli));
        assert_eq!(
            backend_credentials(
                Backend::ClaudeCli,
                DEFAULT_OPENAI_API_BASE,
                None,
                None,
                None
            )
            .unwrap(),
            (String::new(), String::new(), String::new())
        );
        assert!(matches!(
            backend_credentials(
                Backend::Anthropic,
                DEFAULT_OPENAI_API_BASE,
                None,
                None,
                None
            ),
            Err(ConfigError::MissingRequired("ANTHROPIC_API_KEY"))
        ));
    }

    /// 060 T011: on `claude_cli` the default model is `CLAUDE_CLI_MODEL`, and
    /// the routing table reports it as that variable.
    #[test]
    fn claude_cli_default_model_is_claude_cli_model() {
        let cfg = Config {
            backend: Backend::ClaudeCli,
            claude_cli_model: "claude-sonnet-5-5".into(),
            ..test_config()
        };
        assert_eq!(cfg.default_model(), "claude-sonnet-5-5");
        assert_eq!(
            backend_default(Backend::ClaudeCli, "a", "o", "c"),
            ("c", DefaultVar::ClaudeCliModel)
        );
        assert_eq!(
            backend_default(Backend::Anthropic, "a", "o", "c"),
            ("a", DefaultVar::AnthropicModel)
        );
        assert_eq!(
            backend_default(Backend::OpenAiCompat, "a", "o", "c"),
            ("o", DefaultVar::OpenAiModel)
        );
    }

    /// 060 T005: `CLAUDE_CLI_CONCURRENCY` loads in 1..=32; anything outside is
    /// a startup error naming the variable.
    #[test]
    fn claude_cli_concurrency_bounds_name_the_variable() {
        for n in [1, 4, 32] {
            assert_eq!(validate_claude_cli_concurrency(n).unwrap(), n);
        }
        for n in [0, 33] {
            let err = validate_claude_cli_concurrency(n).unwrap_err();
            assert!(
                err.to_string().contains("CLAUDE_CLI_CONCURRENCY"),
                "{n}: {err}"
            );
        }
    }

    /// 060 T005 (research.md D4, D5): the documented defaults.
    #[test]
    fn claude_cli_defaults_are_the_documented_values() {
        assert_eq!(DEFAULT_CLAUDE_CLI_PATH, "claude");
        assert_eq!(DEFAULT_CLAUDE_CLI_MODEL, "claude-sonnet-5-5");
        assert_eq!(DEFAULT_CLAUDE_CLI_CONCURRENCY, 4);
        let cfg = test_config();
        assert_eq!(cfg.claude_cli_path, DEFAULT_CLAUDE_CLI_PATH);
        assert_eq!(cfg.claude_cli_model, DEFAULT_CLAUDE_CLI_MODEL);
        assert_eq!(cfg.claude_cli_concurrency, DEFAULT_CLAUDE_CLI_CONCURRENCY);
    }

    /// 060 T005: a blank `CLAUDE_CLI_PATH` or `CLAUDE_CLI_MODEL` is a startup
    /// error naming it, never a silent fall-back to the default.
    #[test]
    fn a_blank_claude_cli_setting_is_an_error_naming_it() {
        for name in ["CLAUDE_CLI_PATH", "CLAUDE_CLI_MODEL"] {
            let err = reject_blank(name, "  ".into()).unwrap_err();
            assert!(err.to_string().contains(name), "{err}");
        }
        assert_eq!(
            reject_blank("CLAUDE_CLI_PATH", "C:/tools/claude.exe".into()).unwrap(),
            "C:/tools/claude.exe"
        );
    }

    #[test]
    fn grounded_verify_defaults_match_the_documented_values() {
        // The README/CLAUDE config tables and the spec cite these — keep them
        // in lockstep with the named constants `from_env` uses.
        assert_eq!(DEFAULT_GROUNDED_VERIFY_MAX_BYTES, 262_144);
        assert_eq!(DEFAULT_GROUNDED_VERIFY_MAX_LOCATORS, 64);
    }

    // 064 T003: Jev settings, resolved from a variable set like routing so
    // tests never touch the process environment.
    mod jev {
        use super::super::JevSettings;
        use crate::traits::classifier::JevMode;

        fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        }

        const KEY: (&str, &str) = ("TYPESAFE_API_KEY", "test-key");

        #[test]
        fn with_no_jev_variables_both_sites_are_off_without_the_key_and_shadow_with_it() {
            let s = JevSettings::resolve(vars(&[])).unwrap();
            assert_eq!(s.turn_review, JevMode::Off);
            assert_eq!(s.research_claims, JevMode::Off);
            let s = JevSettings::resolve(vars(&[KEY])).unwrap();
            assert_eq!(s.turn_review, JevMode::Shadow);
            assert_eq!(s.research_claims, JevMode::Shadow);
        }

        #[test]
        fn turn_review_shadow_with_a_key_is_shadow() {
            let s = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TURN_REVIEW", "shadow")]))
                .unwrap();
            assert_eq!(s.turn_review, JevMode::Shadow);
            assert_eq!(s.research_claims, JevMode::Shadow);
        }

        #[test]
        fn research_claims_shadow_with_a_key_is_shadow() {
            let s = JevSettings::resolve(vars(&[
                KEY,
                ("PARALLAX_JEV_MODE_RESEARCH_CLAIMS", "shadow"),
            ]))
            .unwrap();
            assert_eq!(s.research_claims, JevMode::Shadow);
            assert_eq!(s.turn_review, JevMode::Shadow);
        }

        #[test]
        fn an_unknown_mode_suffix_is_an_error_naming_it() {
            let err = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_FOO", "shadow")]))
                .unwrap_err();
            assert!(err.to_string().contains("PARALLAX_JEV_MODE_FOO"), "{err}");
        }

        #[test]
        fn a_bad_mode_value_is_an_error_naming_the_variable() {
            let err =
                JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TURN_REVIEW", "maybe")]))
                    .unwrap_err();
            assert!(
                err.to_string().contains("PARALLAX_JEV_MODE_TURN_REVIEW"),
                "{err}"
            );
        }

        #[test]
        fn no_jev_config_error_spans_lines() {
            // 071: TURN_REVIEW=on no longer errors here; its entry-check error
            // is checked for one line in the resolve_turn_review tests.
            let cases: [&[(&str, &str)]; 4] = [
                &[KEY, ("PARALLAX_JEV_MODE_NOPE", "shadow")],
                &[KEY, ("PARALLAX_JEV_MODE_TURN_REVIEW", "maybe")],
                &[("PARALLAX_JEV_MODE_RESEARCH_INJECTION", "shadow")],
                &[
                    KEY,
                    ("PARALLAX_JEV_MODE_RESEARCH_INJECTION", "on"),
                    ("PARALLAX_JEV_MODEL", "jev-1.13.0"),
                ],
            ];
            for case in cases {
                let err = JevSettings::resolve(vars(case)).unwrap_err().to_string();
                assert!(!err.contains('\n'), "{err:?}");
                assert!(!err.contains("  "), "{err:?}");
            }
        }

        #[test]
        fn the_injection_site_takes_off_shadow_and_on() {
            let default = JevSettings::resolve(vars(&[KEY])).unwrap();
            assert_eq!(default.research_injection, JevMode::On);
            for (value, mode) in [
                ("off", JevMode::Off),
                ("shadow", JevMode::Shadow),
                ("on", JevMode::On),
            ] {
                let s = JevSettings::resolve(vars(&[
                    KEY,
                    ("PARALLAX_JEV_MODE_RESEARCH_INJECTION", value),
                ]))
                .unwrap();
                assert_eq!(s.research_injection, mode);
            }
        }

        #[test]
        fn injection_on_without_a_pinned_threshold_names_both_variables() {
            let err = JevSettings::resolve(vars(&[
                KEY,
                ("PARALLAX_JEV_MODE_RESEARCH_INJECTION", "on"),
                ("PARALLAX_JEV_MODEL", "jev-1.13.0"),
            ]))
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("PARALLAX_JEV_MODE_RESEARCH_INJECTION"),
                "{err}"
            );
            assert!(err.contains("PARALLAX_JEV_MODEL"), "{err}");
        }

        #[test]
        fn injection_without_a_key_is_an_error_naming_the_variable() {
            for value in ["shadow", "on"] {
                let err =
                    JevSettings::resolve(vars(&[("PARALLAX_JEV_MODE_RESEARCH_INJECTION", value)]))
                        .unwrap_err();
                assert!(
                    err.to_string()
                        .contains("PARALLAX_JEV_MODE_RESEARCH_INJECTION"),
                    "{err}"
                );
            }
        }

        // 067 T002 (FR-010), defaults changed 2026-11-27 (no feature is
        // opt-in): with the key the tool-risk site is `shadow` by default,
        // `off` turns it off, `on` is accepted (070), it needs the key, rejects
        // other values, and its model needs a price row like every site.
        #[test]
        fn the_tool_risk_site_defaults_on_and_takes_off() {
            let default = JevSettings::resolve(vars(&[KEY])).unwrap();
            assert_eq!(default.tool_risk, JevMode::On);
            let s =
                JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TOOL_RISK", "off")])).unwrap();
            assert_eq!(s.tool_risk, JevMode::Off);
            let s = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TOOL_RISK", "shadow")]))
                .unwrap();
            assert_eq!(s.tool_risk, JevMode::Shadow);
        }

        // 070 T002 (FR-001): tool risk accepts `on`, which needs the key.
        #[test]
        fn tool_risk_accepts_on_and_needs_the_key() {
            let s =
                JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TOOL_RISK", "on")])).unwrap();
            assert_eq!(s.tool_risk, JevMode::On);
            let err = JevSettings::resolve(vars(&[("PARALLAX_JEV_MODE_TOOL_RISK", "on")]))
                .unwrap_err()
                .to_string();
            assert!(err.contains("PARALLAX_JEV_MODE_TOOL_RISK"), "{err}");
        }

        #[test]
        fn tool_risk_shadow_without_a_key_is_an_error_naming_the_variable() {
            let err = JevSettings::resolve(vars(&[("PARALLAX_JEV_MODE_TOOL_RISK", "shadow")]))
                .unwrap_err()
                .to_string();
            assert!(err.contains("PARALLAX_JEV_MODE_TOOL_RISK"), "{err}");
        }

        #[test]
        fn tool_risk_with_an_unknown_value_is_an_error_naming_the_variable() {
            let err = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TOOL_RISK", "maybe")]))
                .unwrap_err()
                .to_string();
            assert!(err.contains("PARALLAX_JEV_MODE_TOOL_RISK"), "{err}");
        }

        #[test]
        fn tool_risk_shadow_with_an_unpriced_model_is_an_error() {
            let err = JevSettings::resolve(vars(&[
                KEY,
                ("PARALLAX_JEV_MODE_TOOL_RISK", "shadow"),
                ("PARALLAX_JEV_MODEL", "jev-0.0.1"),
            ]))
            .unwrap_err()
            .to_string();
            assert!(err.contains("PARALLAX_JEV_MODEL"), "{err}");
        }

        // 068 T001 (FR-011, plan D6), defaults changed 2026-11-27 (no
        // feature is opt-in): with the key the turn-signal site is `shadow`
        // by default and `off` turns it off; it needs the key and rejects
        // other values; PARALLAX_JEV_SEND_USER_TEXT is `true` | `false`,
        // true unless set. 072: `on` is checked by `resolve_turn_signals`.
        #[test]
        fn the_turn_signals_site_defaults_on_and_takes_off() {
            let default = JevSettings::resolve(vars(&[KEY])).unwrap();
            assert_eq!(default.turn_signals, JevMode::Shadow);
            assert!(default.send_user_text);
            let s = JevSettings::resolve(vars(&[
                KEY,
                ("PARALLAX_JEV_MODE_TURN_SIGNALS", "off"),
                ("PARALLAX_JEV_SEND_USER_TEXT", "false"),
            ]))
            .unwrap();
            assert_eq!(s.turn_signals, JevMode::Off);
            assert!(!s.send_user_text);
        }

        // 072 T003: `on` with the key passes this step (its threshold and
        // order-check entries are checked by `resolve_turn_signals`); `on`
        // or `shadow` without the key, or an unknown value, is an error.
        #[test]
        fn turn_signals_on_without_key_or_unknown_value_is_an_error_naming_it() {
            let on = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TURN_SIGNALS", "on")]))
                .unwrap();
            assert_eq!(on.turn_signals, JevMode::On);
            for (vars_set, name) in [
                (
                    vec![("PARALLAX_JEV_MODE_TURN_SIGNALS", "on")],
                    "PARALLAX_JEV_MODE_TURN_SIGNALS",
                ),
                (
                    vec![("PARALLAX_JEV_MODE_TURN_SIGNALS", "shadow")],
                    "PARALLAX_JEV_MODE_TURN_SIGNALS",
                ),
                (
                    vec![KEY, ("PARALLAX_JEV_MODE_TURN_SIGNALS", "maybe")],
                    "PARALLAX_JEV_MODE_TURN_SIGNALS",
                ),
            ] {
                let err = JevSettings::resolve(vars(&vars_set))
                    .unwrap_err()
                    .to_string();
                assert!(err.contains(name), "{err}");
            }
        }

        #[test]
        fn send_user_text_takes_true_or_false_and_refuses_anything_else() {
            for (value, expected) in [("true", true), ("false", false)] {
                let s = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_SEND_USER_TEXT", value)]))
                    .unwrap();
                assert_eq!(s.send_user_text, expected, "{value}");
            }
            for value in ["yes", "1", "TRUE", ""] {
                let err =
                    JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_SEND_USER_TEXT", value)]))
                        .unwrap_err()
                        .to_string();
                assert!(
                    err.contains("PARALLAX_JEV_SEND_USER_TEXT"),
                    "{value}: {err}"
                );
            }
        }

        // 074 review finding 5: the unknown-variable error names every known
        // name on one line.
        #[test]
        fn an_unknown_jev_variable_error_names_every_known_name_on_one_line() {
            let err = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_NOPE", "x")]))
                .unwrap_err()
                .to_string();
            for name in [
                "PARALLAX_JEV_NOPE",
                "PARALLAX_JEV_MODEL",
                "PARALLAX_JEV_SEND_USER_TEXT",
                "PARALLAX_JEV_074_MEASURE",
                "PARALLAX_JEV_MODE_<SITE>",
            ] {
                assert!(err.contains(name), "{name}: {err}");
            }
            assert!(!err.contains('\n'), "{err:?}");
            assert!(!err.contains("  "), "{err:?}");
        }

        // 074 T004a (FR-001a): unset measures; an explicit `off` stops 074's
        // measuring; anything else is an error naming the variable.
        #[test]
        fn measure_074_is_on_unless_off_and_refuses_anything_else() {
            assert!(JevSettings::resolve(vars(&[KEY])).unwrap().measure_074);
            let s =
                JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_074_MEASURE", "off")])).unwrap();
            assert!(!s.measure_074);
            for value in ["on", "false", "OFF", ""] {
                let err = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_074_MEASURE", value)]))
                    .unwrap_err()
                    .to_string();
                assert!(err.contains("PARALLAX_JEV_074_MEASURE"), "{value}: {err}");
            }
        }

        // Owner's direction (2026-11-27): no feature is opt-in. With the key
        // set, every Jev site takes the highest mode its code allows and the
        // user text is sent; an explicit `off` or `false` turns one off.
        #[test]
        fn with_the_key_every_site_is_on_by_default_and_off_turns_one_off() {
            use crate::traits::classifier::JevMode;
            let s = JevSettings::resolve(vars(&[KEY])).unwrap();
            assert_eq!(s.turn_review, JevMode::Shadow);
            assert_eq!(s.research_claims, JevMode::Shadow);
            assert_eq!(s.research_injection, JevMode::On);
            assert_eq!(s.tool_risk, JevMode::On);
            assert_eq!(s.turn_signals, JevMode::Shadow);
            assert!(s.send_user_text);
            let off = JevSettings::resolve(vars(&[
                KEY,
                ("PARALLAX_JEV_MODE_TOOL_RISK", "off"),
                ("PARALLAX_JEV_SEND_USER_TEXT", "false"),
            ]))
            .unwrap();
            assert_eq!(off.tool_risk, JevMode::Off);
            assert!(!off.send_user_text);
            assert_eq!(off.turn_signals, JevMode::Shadow);
        }

        #[test]
        fn without_the_key_every_site_stays_off() {
            use crate::traits::classifier::JevMode;
            let s = JevSettings::resolve(vars(&[])).unwrap();
            for mode in [
                s.turn_review,
                s.research_claims,
                s.research_injection,
                s.tool_risk,
                s.turn_signals,
            ] {
                assert_eq!(mode, JevMode::Off);
            }
        }

        // 066 T024: a name in the reserved PARALLAX_JEV_* namespace that is
        // neither PARALLAX_JEV_MODEL nor PARALLAX_JEV_MODE_<SITE> is an error.
        // (068: PARALLAX_JEV_SEND_USER_TEXT is now a known name, plan D6.)
        #[test]
        fn a_jev_name_outside_the_known_set_is_an_error_naming_it() {
            for name in ["PARALLAX_JEV_THRESHOLD", "PARALLAX_JEV_SEND_TEXT"] {
                let err = JevSettings::resolve(vars(&[KEY, (name, "x")]))
                    .unwrap_err()
                    .to_string();
                assert!(err.contains(name), "{err}");
            }
            assert!(
                JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODEL", "jev-1.14.0")])).is_ok()
            );
        }

        // 071 T002 (FR-001): `resolve` accepts `on` for turn review; the entry
        // check runs later in `Config::from_env`.
        #[test]
        fn turn_review_on_resolves_to_on_before_the_entry_check() {
            let s = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_TURN_REVIEW", "on")]))
                .unwrap();
            assert_eq!(s.turn_review, crate::traits::classifier::JevMode::On);
        }

        mod turn_review_entries {
            use crate::config::resolve_turn_review;
            use crate::jev::policy::skip::{OrderCheckEntry, ThresholdEntry};
            use crate::traits::classifier::JevMode;

            const JEV: &str = "jev-1.14.0";
            const REVIEW: &str = "claude-sonnet-5-5";

            fn threshold() -> ThresholdEntry {
                ThresholdEntry {
                    jev_model: JEV,
                    big_model: REVIEW,
                    question_version: 2,
                    contradiction_no: 0.3,
                    capture_worthy_no: 0.3,
                }
            }

            fn order() -> OrderCheckEntry {
                OrderCheckEntry {
                    jev_model: JEV,
                    big_model: REVIEW,
                    question_version: 2,
                }
            }

            // 071 T002 (FR-001): explicit `on` with both entries is `on`.
            #[test]
            fn an_explicit_turn_review_on_with_matching_entries_is_on() {
                let mode = resolve_turn_review(
                    Some(JevMode::On),
                    true,
                    JEV,
                    REVIEW,
                    &[threshold()],
                    &[order()],
                );
                assert_eq!(mode.unwrap(), JevMode::On);
            }

            // 071 T002 (FR-001, scenario 5): the error names what is missing,
            // the key and the variable, on one line.
            #[test]
            fn an_explicit_turn_review_on_without_a_threshold_entry_names_it() {
                let err =
                    resolve_turn_review(Some(JevMode::On), true, JEV, REVIEW, &[], &[order()])
                        .unwrap_err()
                        .to_string();
                for needed in [
                    "threshold entry",
                    JEV,
                    REVIEW,
                    "version 2",
                    "PARALLAX_JEV_MODE_TURN_REVIEW",
                ] {
                    assert!(err.contains(needed), "{needed}: {err}");
                }
                assert!(!err.contains('\n'), "{err:?}");
            }

            #[test]
            fn an_explicit_turn_review_on_without_an_order_check_names_it() {
                let err =
                    resolve_turn_review(Some(JevMode::On), true, JEV, REVIEW, &[threshold()], &[])
                        .unwrap_err()
                        .to_string();
                for needed in [
                    "order check",
                    JEV,
                    REVIEW,
                    "version 2",
                    "PARALLAX_JEV_MODE_TURN_REVIEW",
                ] {
                    assert!(err.contains(needed), "{needed}: {err}");
                }
                assert!(!err.contains('\n'), "{err:?}");
            }

            // 071 T002 (FR-002, clarify 3): unset with the key is `on` only when
            // both entries match the configured models.
            #[test]
            fn unset_with_the_key_is_on_when_both_entries_match_and_shadow_otherwise() {
                let both = resolve_turn_review(None, true, JEV, REVIEW, &[threshold()], &[order()]);
                assert_eq!(both.unwrap(), JevMode::On);
                let threshold_only =
                    resolve_turn_review(None, true, JEV, REVIEW, &[threshold()], &[]);
                assert_eq!(threshold_only.unwrap(), JevMode::Shadow);
                let other_review = resolve_turn_review(
                    None,
                    true,
                    JEV,
                    "claude-opus-4-8",
                    &[threshold()],
                    &[order()],
                );
                assert_eq!(other_review.unwrap(), JevMode::Shadow);
            }

            #[test]
            fn unset_without_the_key_is_off() {
                let mode =
                    resolve_turn_review(None, false, JEV, REVIEW, &[threshold()], &[order()]);
                assert_eq!(mode.unwrap(), JevMode::Off);
            }

            #[test]
            fn an_explicit_shadow_or_off_is_kept() {
                for set in [JevMode::Shadow, JevMode::Off] {
                    for (thresholds, orders) in
                        [(vec![threshold()], vec![order()]), (vec![], vec![])]
                    {
                        let mode =
                            resolve_turn_review(Some(set), true, JEV, REVIEW, &thresholds, &orders);
                        assert_eq!(mode.unwrap(), set);
                    }
                }
            }
        }

        mod turn_signals_entries {
            use crate::config::resolve_turn_signals;
            use crate::jev::policy::signals::{SignalOrderCheck, SignalThreshold};
            use crate::traits::classifier::JevMode;

            const JEV: &str = "jev-1.14.0";

            fn threshold(question_id: &'static str) -> SignalThreshold {
                SignalThreshold {
                    jev_model: JEV,
                    question_id,
                    question_version: 1,
                    threshold: 0.85,
                }
            }

            fn order(question_id: &'static str) -> SignalOrderCheck {
                SignalOrderCheck {
                    jev_model: JEV,
                    question_id,
                    question_version: 1,
                }
            }

            // 072 T003 (FR-009, clarify 5): explicit `on` with one question
            // pinned (threshold and order check) is `on`.
            #[test]
            fn an_explicit_turn_signals_on_with_one_question_pinned_is_on() {
                let mode = resolve_turn_signals(
                    Some(JevMode::On),
                    true,
                    JEV,
                    &[threshold("unverified_fact")],
                    &[order("unverified_fact")],
                );
                assert_eq!(mode.unwrap(), JevMode::On);
            }

            // 072 T003 (FR-009): explicit `on` with neither question pinned is
            // a startup error naming the variable and the Jev model, on one
            // line; a threshold without its order check does not count.
            #[test]
            fn an_explicit_turn_signals_on_with_neither_question_pinned_names_it() {
                for (thresholds, orders) in [
                    (vec![], vec![]),
                    (vec![threshold("unverified_fact")], vec![]),
                    (
                        vec![threshold("unverified_fact")],
                        vec![order("pushback_reversal")],
                    ),
                ] {
                    let err =
                        resolve_turn_signals(Some(JevMode::On), true, JEV, &thresholds, &orders)
                            .unwrap_err()
                            .to_string();
                    for needed in ["PARALLAX_JEV_MODE_TURN_SIGNALS", JEV] {
                        assert!(err.contains(needed), "{needed}: {err}");
                    }
                    assert!(!err.contains('\n'), "{err:?}");
                }
            }

            // 072 T003 (FR-009): unset with the key is `on` when at least one
            // question is pinned for the model, `shadow` otherwise; without
            // the key, `off`.
            #[test]
            fn unset_is_on_with_a_pinned_question_shadow_without_and_off_without_the_key() {
                let pinned = resolve_turn_signals(
                    None,
                    true,
                    JEV,
                    &[threshold("pushback_reversal")],
                    &[order("pushback_reversal")],
                );
                assert_eq!(pinned.unwrap(), JevMode::On);
                let other_model = resolve_turn_signals(
                    None,
                    true,
                    "jev-1.15.0",
                    &[threshold("pushback_reversal")],
                    &[order("pushback_reversal")],
                );
                assert_eq!(other_model.unwrap(), JevMode::Shadow);
                assert_eq!(
                    resolve_turn_signals(None, true, JEV, &[], &[]).unwrap(),
                    JevMode::Shadow
                );
                assert_eq!(
                    resolve_turn_signals(
                        None,
                        false,
                        JEV,
                        &[threshold("pushback_reversal")],
                        &[order("pushback_reversal")]
                    )
                    .unwrap(),
                    JevMode::Off
                );
            }

            #[test]
            fn an_explicit_turn_signals_shadow_or_off_is_kept() {
                for set in [JevMode::Shadow, JevMode::Off] {
                    let mode = resolve_turn_signals(Some(set), true, JEV, &[], &[]);
                    assert_eq!(mode.unwrap(), set);
                }
            }
        }

        // 073 T023 (FR-013): `on` passes the first stage for research claims;
        // the pinned-entry check is resolve_research_claims's.
        #[test]
        fn research_claims_on_passes_the_first_stage() {
            let settings =
                JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODE_RESEARCH_CLAIMS", "on")]))
                    .unwrap();
            assert_eq!(settings.research_claims, JevMode::On);
        }

        mod research_claims_resolution {
            use super::*;
            use crate::config::resolve_research_claims;
            use crate::error::ConfigError;
            use crate::jev::policy::settle::{ClaimOrderCheckEntry, ClaimThresholdEntry};

            const JEV: &str = "jev-1.14.0";
            const ENSEMBLE: &str = "claude-opus-4-8";

            fn entry() -> ClaimThresholdEntry {
                ClaimThresholdEntry {
                    jev_model: JEV,
                    ensemble_model: ENSEMBLE,
                    question_version: 1,
                    verify_prompt_version: 1,
                    label_pass_version: 0,
                    supports_threshold: 0.9,
                    jev_settle_weight: 0.5,
                }
            }

            fn order() -> ClaimOrderCheckEntry {
                ClaimOrderCheckEntry {
                    jev_model: JEV,
                    ensemble_model: ENSEMBLE,
                    question_version: 1,
                    verify_prompt_version: 1,
                }
            }

            fn resolve(
                set: Option<JevMode>,
                has_key: bool,
                entries: &[ClaimThresholdEntry],
                orders: &[ClaimOrderCheckEntry],
            ) -> Result<JevMode, ConfigError> {
                resolve_research_claims(set, has_key, JEV, ENSEMBLE, 1, entries, orders)
            }

            // 073 T023 (FR-013): `on` with a matching entry and order check is `on`.
            #[test]
            fn on_with_a_matching_entry_and_order_check_is_on() {
                assert_eq!(
                    resolve(Some(JevMode::On), true, &[entry()], &[order()]).unwrap(),
                    JevMode::On
                );
            }

            // 073 T023 (FR-013, US5 scenario 1): `on` without an entry or an
            // order check is an error naming the variable, on one line.
            #[test]
            fn on_without_an_entry_or_order_check_names_the_variable() {
                for (entries, orders) in [(vec![], vec![order()]), (vec![entry()], vec![])] {
                    let err = resolve(Some(JevMode::On), true, &entries, &orders)
                        .unwrap_err()
                        .to_string();
                    assert!(err.contains("PARALLAX_JEV_MODE_RESEARCH_CLAIMS"), "{err}");
                    assert!(err.contains(JEV) && err.contains(ENSEMBLE), "{err}");
                    assert!(!err.contains('\n'), "{err:?}");
                }
            }

            // 073 T023 (FR-012, US2 scenario 3): an entry differing from the
            // configuration in any one key part counts as unpinned.
            #[test]
            fn an_entry_differing_in_any_key_part_counts_as_unpinned() {
                for other in [
                    ClaimThresholdEntry {
                        jev_model: "jev-1.15.0",
                        ..entry()
                    },
                    ClaimThresholdEntry {
                        ensemble_model: "claude-sonnet-5-5",
                        ..entry()
                    },
                    ClaimThresholdEntry {
                        question_version: 2,
                        ..entry()
                    },
                    ClaimThresholdEntry {
                        verify_prompt_version: 2,
                        ..entry()
                    },
                    // 074 T003 (D8): a 074 pin is not read under 073's labels.
                    ClaimThresholdEntry {
                        label_pass_version: 1,
                        ..entry()
                    },
                ] {
                    assert_eq!(
                        resolve(None, true, &[other], &[order()]).unwrap(),
                        JevMode::Shadow
                    );
                    assert!(resolve(Some(JevMode::On), true, &[other], &[order()]).is_err());
                }
            }

            // 073 T023 (FR-013): unset is `on` with the key and an entry,
            // `shadow` with the key, `off` without; explicit modes are kept.
            #[test]
            fn unset_resolves_by_key_and_entry_and_explicit_modes_are_kept() {
                assert_eq!(
                    resolve(None, true, &[entry()], &[order()]).unwrap(),
                    JevMode::On
                );
                assert_eq!(resolve(None, true, &[], &[]).unwrap(), JevMode::Shadow);
                assert_eq!(
                    resolve(None, false, &[entry()], &[order()]).unwrap(),
                    JevMode::Off
                );
                for mode in [JevMode::Off, JevMode::Shadow] {
                    assert_eq!(
                        resolve(Some(mode), true, &[entry()], &[order()]).unwrap(),
                        mode
                    );
                }
            }

            // 073 review finding 3 (FR-001, FR-013): explicit `on` fails startup
            // when no page can carry an injection answer, naming the variables.
            #[test]
            fn explicit_on_without_a_usable_injection_check_is_an_error() {
                use crate::config::require_claims_injection;
                let on = Some(JevMode::On);
                let off = require_claims_injection(JevMode::On, on, JevMode::Off, true)
                    .unwrap_err()
                    .to_string();
                assert!(off.contains("PARALLAX_JEV_MODE_RESEARCH_CLAIMS"), "{off}");
                assert!(
                    off.contains("PARALLAX_JEV_MODE_RESEARCH_INJECTION"),
                    "{off}"
                );
                assert!(!off.contains('\n'), "{off:?}");
                let unpinned = require_claims_injection(JevMode::On, on, JevMode::Shadow, false)
                    .unwrap_err()
                    .to_string();
                assert!(
                    unpinned.contains("PARALLAX_JEV_MODE_RESEARCH_CLAIMS"),
                    "{unpinned}"
                );
                assert!(unpinned.contains("PARALLAX_JEV_MODEL"), "{unpinned}");
                assert!(!unpinned.contains('\n'), "{unpinned:?}");
            }

            // 073 review finding 3: an unset value resolved to `on` falls back to
            // `shadow` without a usable injection check; with one it stays `on`;
            // other modes pass through.
            #[test]
            fn unset_on_without_a_usable_injection_check_is_shadow() {
                use crate::config::require_claims_injection;
                for (injection, pinned) in [(JevMode::Off, true), (JevMode::On, false)] {
                    assert_eq!(
                        require_claims_injection(JevMode::On, None, injection, pinned).unwrap(),
                        JevMode::Shadow
                    );
                }
                for injection in [JevMode::Shadow, JevMode::On] {
                    for set in [None, Some(JevMode::On)] {
                        assert_eq!(
                            require_claims_injection(JevMode::On, set, injection, true).unwrap(),
                            JevMode::On
                        );
                    }
                }
                for mode in [JevMode::Off, JevMode::Shadow] {
                    assert_eq!(
                        require_claims_injection(mode, Some(mode), JevMode::Off, false).unwrap(),
                        mode
                    );
                }
            }
        }

        #[test]
        fn a_mode_without_a_key_is_an_error_naming_the_mode_variable() {
            let err = JevSettings::resolve(vars(&[("PARALLAX_JEV_MODE_TURN_REVIEW", "shadow")]))
                .unwrap_err();
            assert!(
                err.to_string().contains("PARALLAX_JEV_MODE_TURN_REVIEW"),
                "{err}"
            );
        }

        #[test]
        fn a_blank_key_counts_as_no_key() {
            let s = JevSettings::resolve(vars(&[("TYPESAFE_API_KEY", "  ")])).unwrap();
            assert!(s.api_key.is_none());
            let err = JevSettings::resolve(vars(&[
                ("TYPESAFE_API_KEY", "  "),
                ("PARALLAX_JEV_MODE_TURN_REVIEW", "shadow"),
            ]))
            .unwrap_err();
            assert!(
                err.to_string().contains("PARALLAX_JEV_MODE_TURN_REVIEW"),
                "{err}"
            );
        }

        #[test]
        fn the_model_defaults_to_the_pinned_version_and_is_not_a_mode_suffix() {
            let default = JevSettings::resolve(vars(&[KEY])).unwrap();
            assert_eq!(default.model, "jev-1.14.0");
            // Without the key no site is on, so an unpriced model parses.
            let set = JevSettings::resolve(vars(&[("PARALLAX_JEV_MODEL", "jev-1.13.0")])).unwrap();
            assert_eq!(set.model, "jev-1.13.0");
        }

        // Defaults changed 2026-11-27: with the key every site is on by
        // default, so an unpriced model stops startup with no site variable.
        #[test]
        fn the_key_with_an_unpriced_model_stops_startup_with_no_site_variables() {
            let err = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODEL", "jev-1.13.0")]))
                .unwrap_err()
                .to_string();
            assert!(err.contains("PARALLAX_JEV_MODEL"), "{err}");
        }

        /// Review finding D: with a site in shadow, a model without a price
        /// row stops startup instead of being costed at the fallback rate.
        #[test]
        fn an_unpriced_model_with_a_site_on_stops_startup() {
            let err = JevSettings::resolve(vars(&[
                KEY,
                ("PARALLAX_JEV_MODEL", "jev-1.13.0"),
                ("PARALLAX_JEV_MODE_TURN_REVIEW", "shadow"),
            ]))
            .unwrap_err()
            .to_string();
            assert!(err.contains("PARALLAX_JEV_MODEL"), "{err}");
            assert!(err.contains("jev-1.13.0"), "{err}");
        }

        /// Review finding F: a blank model counts as unset.
        #[test]
        fn a_blank_model_counts_as_unset() {
            let s = JevSettings::resolve(vars(&[KEY, ("PARALLAX_JEV_MODEL", "  ")])).unwrap();
            assert_eq!(s.model, "jev-1.14.0");
        }

        #[test]
        fn a_jev_model_variable_is_ignored() {
            let s = JevSettings::resolve(vars(&[KEY, ("JEV_MODEL", "jev-latest")])).unwrap();
            assert_eq!(s.model, "jev-1.14.0");
        }
    }
}

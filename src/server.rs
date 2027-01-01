//! The rmcp server handler.
//!
//! The tool surface, the distinct error surface (FR-007), and the single exit
//! point where every invocation — success, failure, or abandonment — leaves
//! exactly one record (FR-010).

use crate::checkpoint::contract::{
    CheckpointActionParams, CheckpointBatchParams, CheckpointResult, CheckpointTurnParams,
};
use crate::checkpoint::review as checkpoint_review;
use crate::checkpoint::run::{self as checkpoint_run, CheckpointDeps};
use crate::client::pool::ClientPool;
use crate::client::{ExaClient, VoyageClient};
use crate::config::Config;
use crate::deterministic::check::{self as check_tool, CheckDeps};
use crate::deterministic::contract::{CheckParams, CheckResult};
use crate::deterministic::goal as deterministic_goal;
use crate::deterministic::translate as deterministic_translate;
use crate::error::{AppError, Outcome};
use crate::memory::consolidate as memory_consolidate;
use crate::memory::push::{self as memory_push, SurfaceParams, SurfaceResult};
use crate::memory::tools::{
    self as memory_tools, ForgetParams, ForgetResult, MemoryDeps, RecallParams, RecallResult,
    SaveParams, SaveResult,
};
use crate::modes::claim_form;
use crate::modes::decide::{self, DecideParams, DecideResult, DECIDE_ID};
use crate::modes::diverge::{self, DivergeParams, DivergeResult, DIVERGE_ID};
use crate::modes::elicit::{self, ElicitParams, ElicitResult, ELICIT_ID};
use crate::modes::grounded_verify::{
    self, GroundedDeps, GroundedVerdict, GroundedVerifyParams, GROUNDED_VERIFY_ID,
};
use crate::modes::same_point;
use crate::modes::unstick::{self, NextStep, UnstickParams, UNSTICK_ID};
use crate::modes::verify::{self, Verdict, VerifyParams, VERIFY_ID};
use crate::modes::ModeRegistry;
use crate::observability::CallerTrace;
use crate::research::contract::{ResearchParams, ResearchResult};
use crate::research::pipeline::{self, ResearchDeps};
use crate::research::Depth;
use crate::routing::{CallSite, RoutingTable};
use crate::telemetry::{ModelUsage, OutsideTextTotals};
use crate::traits::client::ModelClient;
use crate::traits::clock::TimeProvider;
use crate::traits::embedder::Embedder;
use crate::traits::search::SearchProvider;
use crate::traits::storage::Storage;
use crate::traits::trajectory::FsTrajectoryReader;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{ErrorData, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use std::sync::Arc;

mod record;

mod correctives;
pub mod outside;
mod texts;
use outside::WithOutsideText;
use record::{to_error_data, RecordGuard};

/// The per-invocation dimensions an [`InvocationRecord`] stamps beyond tokens
/// and outcome: the research tier (019) and the caller's two 028 overrides.
///
/// Bundled rather than passed as three more parameters — each feature that
/// records something new was extending the same argument list, and it had
/// grown past the point where a reader could tell which `None` meant what.
#[derive(Debug, Clone, Default)]
pub(super) struct RecordDims {
    /// Research rigor tier (019); `None` for every other tool.
    depth: Option<Depth>,
    /// The caller's effort override (028); `None` when configuration decided.
    effort: Option<crate::routing::Effort>,
    /// The caller's pass-count override (028); `None` when the configured
    /// count ran.
    passes: Option<u32>,
    /// The research run's Exa cost accumulator (059); `None` for other tools.
    search_cost: Option<Arc<crate::telemetry::SearchCost>>,
    /// The research run's page counts (061); `None` for other tools.
    pages: Option<Arc<crate::telemetry::PageCounts>>,
    /// The research run's non-model usage (061 review finding 3); `None`
    /// for other tools.
    non_model: Option<Arc<crate::telemetry::NonModelUsage>>,
    /// The research run's Jev rows (064); `None` for other tools and when
    /// the research site is off.
    jev: Option<Arc<crate::telemetry::JevShadow>>,
    /// The call's arguments, for `invocation_texts`; `None` for the tools
    /// that keep no text and under `PARALLAX_RECORD_CONTENT=off`.
    arguments: Option<serde_json::Value>,
}

impl RecordDims {
    /// Dimensions for a corrective: an effort override, no tier.
    const fn effort(effort: Option<crate::routing::Effort>) -> Self {
        Self {
            depth: None,
            effort,
            passes: None,
            search_cost: None,
            pages: None,
            non_model: None,
            jev: None,
            arguments: None,
        }
    }

    /// Dimensions for an ensemble corrective, which also records its count.
    const fn ensemble(effort: Option<crate::routing::Effort>, passes: Option<u32>) -> Self {
        Self {
            depth: None,
            effort,
            passes,
            search_cost: None,
            pages: None,
            non_model: None,
            jev: None,
            arguments: None,
        }
    }

    /// These dimensions, with the call's arguments to keep.
    fn with_arguments(mut self, arguments: Option<serde_json::Value>) -> Self {
        self.arguments = arguments;
        self
    }
}

/// The Parallax MCP server: the seams it composes plus the mode registry.
#[derive(Clone)]
pub struct Parallax {
    tool_router: ToolRouter<Self>,
    /// One client per distinct routed model (018). Replaces the single
    /// shared client; unrouted it holds exactly one entry.
    pool: Arc<ClientPool>,
    storage: Arc<dyn Storage>,
    clock: Arc<dyn TimeProvider>,
    registry: Arc<ModeRegistry>,
    /// Memory tool dependencies — `None` when the capability is disabled
    /// (no `VOYAGE_API_KEY`), in which case the tools are absent from the
    /// catalog too (FR-007).
    memory: Option<Arc<MemoryDeps>>,
    /// Research dependencies — `None` when the capability is disabled
    /// (no `BRAVE_API_KEY`); same catalog honesty.
    research: Option<Arc<ResearchDeps>>,
    /// Grounded-verify dependencies — `None` when the capability is disabled
    /// (no `GROUNDED_VERIFY_ROOT`); the tool is then absent from the catalog
    /// and no file-read path exists (008 FR-001).
    grounded: Option<Arc<GroundedDeps>>,
    /// Deterministic-check dependencies — always present (pure in-process
    /// engines need no gate; FR-010).
    deterministic: Arc<CheckDeps>,
    /// Checkpoint-layer dependencies — always present; the layer is off by
    /// default because nothing invokes the tools until the sensor plane
    /// (hooks) is installed (006 FR-007).
    checkpoint: Arc<CheckpointDeps>,
    /// Per-process session UUID (one stdio connection per process).
    session_id: String,
    /// The resolved routing table. Record attribution reads from here: a call
    /// site's record must name the model that actually served it, not the
    /// server-wide default (018 FR-007/FR-009).
    routing: RoutingTable,
    max_claim_chars: usize,
    /// 074 FR-001a: false under `PARALLAX_JEV_074_MEASURE=off`.
    measure_074: bool,
    /// False under `PARALLAX_RECORD_CONTENT=off`: no call text is kept.
    record_content: bool,
}

#[tool_router]
impl Parallax {
    /// Compose the server from its seams. Registers all modes — an illegal
    /// mode schema fails here, at boot, not on the first call. Builds the
    /// Voyage embedder iff `VOYAGE_API_KEY` is configured (FR-007);
    /// construction never touches the network.
    ///
    /// # Errors
    ///
    /// Propagates the registry's flat+closed schema assertion.
    pub fn new(
        client: Arc<dyn ModelClient>,
        storage: Arc<dyn Storage>,
        clock: Arc<dyn TimeProvider>,
        config: &Config,
        turn_review_reverted: bool,
    ) -> Result<Self, AppError> {
        // 061: one Voyage client serves both memory (embeddings) and
        // research (rerank); present exactly when VOYAGE_API_KEY is set.
        let voyage = match config.voyage_api_key {
            Some(_) => Some(Arc::new(VoyageClient::new(config)?)),
            None => None,
        };
        let embedder = voyage.clone().map(|v| v as Arc<dyn Embedder>);
        let reranker = voyage.map(|v| v as Arc<dyn crate::traits::rerank::Reranker>);
        let search: Option<Arc<dyn SearchProvider>> = match config.exa_api_key {
            Some(_) => Some(Arc::new(ExaClient::new(config)?)),
            None => None,
        };
        Self::with_all_capabilities(
            client,
            storage,
            clock,
            config,
            embedder,
            search,
            reranker,
            turn_review_reverted,
        )
    }

    /// Report the resolved routing table once, before serving (018 FR-005).
    ///
    /// Emitted to the diagnostic stream (stderr) — never stdout, which is the
    /// MCP JSON-RPC channel. Every call site is listed, including the ones that
    /// fell through to the default, because an operator confirming "did my
    /// route take effect" is exactly the person who needs the whole table.
    /// Adds no tool-catalog entry: the audience is the operator, not the
    /// calling model (FR-005a).
    fn log_routing_table(routing: &RoutingTable, distinct: usize, endpoint: &str) {
        // Rendered by `RoutingTable::report`, which is pure and directly
        // tested (018 T012) — this loop only puts it on the wire. `endpoint`
        // rides every line so a reader never has to infer destination from
        // variable names: `source=OPENAI_MODEL` says which setting supplied
        // the model, `endpoint=` says where the bytes actually go (a local
        // Ollama and the OpenAI cloud both live behind that variable).
        for (call_site, tier, model, source) in routing.report() {
            tracing::info!(call_site, tier, %model, %source, %endpoint, "routing resolved");
        }
        tracing::info!(
            call_sites = routing.routes().len(),
            distinct_models = distinct,
            // 028: the table states what *configuration* resolved to. A caller
            // may override the effort on any single invocation, so a level
            // printed here is the default, not a guarantee. Saying so at
            // startup is cheaper than an operator inferring it from a bill.
            effort_overridable_per_call = true,
            "routing table complete"
        );
    }

    /// The endpoint the active backend will actually call, for the startup
    /// table. Read from the same configuration the client was built against,
    /// so the table can never name a destination the client disagrees with.
    /// This is what makes a keyless local Ollama run self-describing: the
    /// line shows `endpoint=http://localhost:11434/v1` rather than leaving
    /// the operator to infer destination from a variable's spelling.
    fn resolved_endpoint(config: &Config) -> &str {
        match config.backend {
            crate::config::Backend::OpenAiCompat => &config.openai_api_base,
            crate::config::Backend::Anthropic => &config.anthropic_api_base,
            // The CLI is this backend's destination; the model calls it makes
            // go to Anthropic under the operator's own sign-in (060).
            crate::config::Backend::ClaudeCli => &config.claude_cli_path,
        }
    }

    /// The model a call site resolved to — the value its invocation record must
    /// carry, so cost is priced at the rate of the model that actually ran.
    fn attributed(&self, site: CallSite) -> String {
        self.routing.model_for(site).to_string()
    }

    /// [`Parallax::new`] with the embedder injected and research off (003-era
    /// test constructor, kept for the existing suites).
    ///
    /// # Errors
    ///
    /// Propagates the registry's flat+closed schema assertion.
    pub fn with_embedder(
        client: Arc<dyn ModelClient>,
        storage: Arc<dyn Storage>,
        clock: Arc<dyn TimeProvider>,
        config: &Config,
        embedder: Option<Arc<dyn Embedder>>,
        turn_review_reverted: bool,
    ) -> Result<Self, AppError> {
        Self::with_capabilities(
            client,
            storage,
            clock,
            config,
            embedder,
            None,
            turn_review_reverted,
        )
    }

    /// [`Parallax::new`] with every gated capability injected (tests pass
    /// mocks): memory is on iff `embedder` is `Some`, research iff `search`
    /// is `Some`.
    ///
    /// # Errors
    ///
    /// Propagates the registry's flat+closed schema assertion.
    pub fn with_capabilities(
        client: Arc<dyn ModelClient>,
        storage: Arc<dyn Storage>,
        clock: Arc<dyn TimeProvider>,
        config: &Config,
        embedder: Option<Arc<dyn Embedder>>,
        search: Option<Arc<dyn SearchProvider>>,
        turn_review_reverted: bool,
    ) -> Result<Self, AppError> {
        Self::with_all_capabilities(
            client,
            storage,
            clock,
            config,
            embedder,
            search,
            None,
            turn_review_reverted,
        )
    }

    /// [`Parallax::with_capabilities`] plus research's page reranker (061):
    /// research reranks its fetched pages iff `reranker` is `Some`.
    ///
    /// # Errors
    ///
    /// Propagates the registry's flat+closed schema assertion.
    #[allow(clippy::too_many_lines)] // linear capability-wiring composition root
    #[allow(clippy::too_many_arguments)] // composition root: one parameter per seam and startup fact
    pub fn with_all_capabilities(
        client: Arc<dyn ModelClient>,
        storage: Arc<dyn Storage>,
        clock: Arc<dyn TimeProvider>,
        config: &Config,
        embedder: Option<Arc<dyn Embedder>>,
        search: Option<Arc<dyn SearchProvider>>,
        reranker: Option<Arc<dyn crate::traits::rerank::Reranker>>,
        turn_review_reverted: bool,
    ) -> Result<Self, AppError> {
        let mut registry = ModeRegistry::new();
        verify::register(&mut registry, config.verify_ensemble_k)?;
        claim_form::register(&mut registry)?;
        same_point::register(&mut registry)?;
        unstick::register(&mut registry)?;
        diverge::register(&mut registry, config.diverge_ensemble_k)?;
        decide::register(&mut registry)?;
        elicit::register(&mut registry)?;
        // Research-internal modes register unconditionally — their flat+closed
        // assertion belongs at boot whether or not the capability is on.
        pipeline::register(&mut registry)?;
        deterministic_translate::register(&mut registry)?;
        deterministic_goal::register(&mut registry)?;
        checkpoint_review::register(&mut registry)?;
        memory_consolidate::register(&mut registry)?;
        // Grounded-verify's mode registers unconditionally (its flat+closed
        // assertion belongs at boot); the tool is gated below on the root.
        grounded_verify::register(&mut registry, config.verify_ensemble_k)?;

        let verify_mode = registry
            .get(VERIFY_ID)
            .ok_or_else(|| AppError::Client("verify mode not registered at boot".to_string()))?
            .clone();
        let consolidation_mode = registry
            .get(memory_consolidate::CONSOLIDATION_MODE_ID)
            .ok_or_else(|| {
                AppError::Client("consolidation mode not registered at boot".to_string())
            })?
            .clone();
        let mode = |id: &str| -> Result<crate::modes::CorrectiveMode, AppError> {
            registry
                .get(id)
                .cloned()
                .ok_or_else(|| AppError::Client(format!("mode {id} not registered at boot")))
        };

        // 018: one client per distinct routed model; each call site gets the
        // one it resolved to (FR-001, FR-004).
        //
        // The injected `client` is this constructor's seam — it serves the
        // **default** model, so with nothing routed every call site receives
        // exactly the `Arc` the server used before this feature, and every
        // existing test keeps talking to its mock (FR-002). Only a model an
        // operator actually routed to gets a client built here.
        // 028 T001: one transport for every entry. The cross product
        // multiplies clients, and a `reqwest::Client` each would multiply
        // connection pools with them — five extra per model in a default
        // deployment, up to 71 in a fully routed one.
        let http = reqwest::Client::new();
        let pool = Arc::new(ClientPool::from_factory(
            &config.routing,
            move |model, effort| {
                // 022: the injected client is reused only when the call site
                // is both on the default model AND at no explicit effort —
                // an effort setting changes the request body, so it needs its
                // own client rather than the pre-built one.
                if model == config.default_model() && effort.is_none() {
                    Arc::clone(&client)
                } else {
                    // BYOM (design §3.1): the backend is expressed once, in the
                    // client factory, so every routed entry — anthropic or
                    // openai_compat — arrives through the same seam and a
                    // backend switch stays a config change.
                    crate::client::build_model_client(config, &http, model, effort)
                }
            },
        ));
        Self::log_routing_table(
            &config.routing,
            pool.distinct(),
            Self::resolved_endpoint(config),
        );
        texts::log_recording(config.record_content, &config.database_path);
        // BYOM §3.4: reasoning effort is a documented no-op on the
        // openai_compat backend. Say so at startup when the operator routed
        // one — silently dropping a routing decision is how "same effort"
        // quietly stops meaning anything. Per-call effort gets the same notice
        // from the adapter on first use.
        if config.backend == crate::config::Backend::OpenAiCompat
            && CallSite::ALL
                .iter()
                .any(|site| config.routing.effort_for(*site).is_some())
        {
            tracing::warn!(
                "PARALLAX_EFFORT_* is set, but the openai_compat backend drops effort at \
                 the wire — reasoning-effort routing is a documented no-op on this backend"
            );
        }

        let session_id = uuid::Uuid::new_v4().to_string();
        // 064: one TypeSafe client for every Jev site, so its 4-request cap
        // holds per process; built only when some site is in shadow.
        // 071 re-review nit 1: a stored revert is a safety event, so its
        // turn-review line is a warning; the other lines stay info.
        let revert_review =
            turn_review_reverted.then(|| config.routing.model_for(CallSite::CheckpointReview));
        for line in crate::jev::startup::startup_lines(&config.jev, revert_review) {
            if revert_review.is_some() && line.starts_with("Jev shadow on for turn_review") {
                tracing::warn!("{line}");
            } else {
                tracing::info!("{line}");
            }
        }
        let typesafe: Option<Arc<dyn crate::traits::classifier::Classifier>> =
            if crate::jev::startup::wants_client(&config.jev) {
                Some(Arc::new(crate::client::typesafe::TypesafeClient::new(
                    &config.jev,
                )?))
            } else {
                None
            };
        // 071 T010a: the turn Jev is needed beside the review (shadow) and
        // before it (on, the skip path).
        let turn_jev = if config.jev.turn_review == crate::traits::classifier::JevMode::Off {
            None
        } else {
            typesafe.clone().map(|client| {
                crate::jev::shadow::TurnJev::new(
                    client,
                    config.jev.model.clone(),
                    session_id.clone(),
                )
            })
        };
        // 073: the claim Jev is needed beside verify (shadow) and before it (on).
        let claim_jev = if config.jev.research_claims == crate::traits::classifier::JevMode::Off {
            None
        } else {
            typesafe.clone().map(|client| {
                crate::jev::shadow::ClaimJev::new(
                    client,
                    config.jev.model.clone(),
                    session_id.clone(),
                )
            })
        };
        let injection_jev =
            if config.jev.research_injection == crate::traits::classifier::JevMode::Off {
                None
            } else {
                typesafe.clone().map(|client| {
                    crate::jev::shadow::InjectionJev::new(
                        client,
                        config.jev.model.clone(),
                        session_id.clone(),
                        config.jev.research_injection,
                    )
                })
            };
        // Grounded-verify is enabled iff a source root is configured. The
        // reader canonicalizes the root once here — a missing/invalid root is a
        // loud startup error (008 FR-001/FR-004).
        // A root that is refused as a secret folder or as too wide (055)
        // leaves grounded_verify out of the catalog, with the reason logged;
        // every other tool still starts. Any other root error stops startup.
        let grounded = match &config.grounded_verify_root {
            Some(root) => match crate::grounded::reader::SystemSourceReader::new(
                root,
                config.grounded_verify_max_bytes,
            ) {
                Ok(reader) => Some(Arc::new(GroundedDeps {
                    model_client: pool.for_site(CallSite::GroundedVerify),
                    reader: Arc::new(reader),
                    mode: mode(GROUNDED_VERIFY_ID)?,
                    repeats_mode: mode(same_point::SAME_POINT_ID)?,
                    limits: crate::grounded::AssemblyLimits {
                        max_bytes: config.grounded_verify_max_bytes,
                        max_locators: config.grounded_verify_max_locators,
                        platform: crate::grounded::HOST_PLATFORM,
                    },
                    max_claim_chars: config.input_max_chars,
                })),
                Err(AppError::Config(
                    refused @ (crate::error::ConfigError::SecretRoot { .. }
                    | crate::error::ConfigError::WideRoot { .. }),
                )) => {
                    tracing::warn!(reason = %refused, "grounded_verify left out of the catalog");
                    None
                }
                Err(other) => return Err(other),
            },
            None => None,
        };

        // 067: the tool-risk shadow; its label comes from the checkpoint
        // review's routed model, asked off the gate's response path.
        let tool_jev = if config.jev.tool_risk == crate::traits::classifier::JevMode::Off {
            None
        } else {
            typesafe.clone().map(|client| {
                Arc::new(crate::jev::shadow::ToolJev::new(
                    client,
                    config.jev.model.clone(),
                    session_id.clone(),
                    pool.for_site(CallSite::CheckpointReview),
                    config
                        .routing
                        .model_for(CallSite::CheckpointReview)
                        .to_string(),
                    config.jev.tool_risk,
                ))
            })
        };
        // 068: the turn-signal shadow; recommends name only correctives in
        // the catalog (FR-006), so it is told which are configured.
        let signals_jev = if config.jev.turn_signals == crate::traits::classifier::JevMode::Off {
            None
        } else {
            typesafe.clone().map(|client| {
                Arc::new(crate::jev::shadow::SignalsJev {
                    classifier: client,
                    redactor: crate::jev::redact::Redactor::from_env(),
                    model: config.jev.model.clone(),
                    server_session_id: session_id.clone(),
                    deadline: std::time::Duration::from_millis(
                        crate::client::typesafe::JEV_TURN_DEADLINE_MS,
                    ),
                    send_user_text: config.jev.send_user_text,
                    grounded_verify: grounded.is_some(),
                    research: search.is_some(),
                })
            })
        };
        let checkpoint = Arc::new(CheckpointDeps {
            reader: Arc::new(FsTrajectoryReader),
            storage: Arc::clone(&storage),
            clock: Arc::clone(&clock),
            model_client: pool.for_site(CallSite::CheckpointReview),
            review_mode: mode(checkpoint_review::REVIEW_MODE_ID)?,
            // The checkpoint layer keeps its own cost record, priced from this
            // field — it must name the routed review model, not the global
            // default, or a routed review is silently mispriced (T046).
            model: config
                .routing
                .model_for(CallSite::CheckpointReview)
                .to_string(),
            embedder: embedder.clone(),
            gate_extra_patterns: config.checkpoint_gate_patterns.clone(),
            jev: turn_jev,
            tool_jev,
            signals_jev,
            // 072: an `on` turn-signal site gets each question's pinned
            // threshold; config allows `on` only when one is pinned.
            signals_on: (config.jev.turn_signals == crate::traits::classifier::JevMode::On).then(
                || {
                    let pinned = |q: crate::traits::classifier::JevQuestion| {
                        crate::jev::policy::signals::threshold_for(
                            crate::jev::policy::signals::TURN_SIGNAL_THRESHOLDS,
                            crate::jev::policy::signals::TURN_SIGNAL_ORDER_CHECKED,
                            &config.jev.model,
                            &q.id,
                            q.version,
                        )
                    };
                    crate::jev::policy::signals::SignalDelivery {
                        pushback_reversal: pinned(
                            crate::jev::questions::pushback_reversal_question(),
                        ),
                        unverified_fact: pinned(crate::jev::questions::unverified_fact_question()),
                    }
                },
            ),
            // 071 T008: main.rs looked up a stored revert for the key.
            turn_review_reverted: Arc::new(std::sync::atomic::AtomicBool::new(
                turn_review_reverted,
            )),
            // 071: an `on` turn-review site looks up its pinned skip
            // thresholds; config allows `on` only when they exist.
            skip_thresholds: if config.jev.turn_review == crate::traits::classifier::JevMode::On {
                crate::jev::policy::skip::thresholds_for(
                    crate::jev::policy::skip::TURN_REVIEW_THRESHOLDS,
                    &config.jev.model,
                    config.routing.model_for(CallSite::CheckpointReview),
                    crate::jev::report::TURN_REVIEW_VERSION,
                )
            } else {
                None
            },
            fixed_eval_id: None,
        });

        let memory = embedder.map(|embedder| {
            Arc::new(MemoryDeps {
                embedder,
                storage: Arc::clone(&storage),
                clock: Arc::clone(&clock),
                model_client: pool.for_site(CallSite::Verify),
                verify_mode: verify_mode.clone(),
                consolidation_mode: consolidation_mode.clone(),
                input_max_chars: config.input_max_chars,
                default_recall_limit: config.memory_recall_limit,
            })
        });

        let research = match search {
            Some(search) => Some(Arc::new(ResearchDeps {
                reranker,
                scope_client: pool.for_site(CallSite::ResearchScope),
                extract_client: pool.for_site(CallSite::ResearchExtract),
                verify_client: pool.for_site(CallSite::ResearchVerify),
                label_verify_client: crate::client::label_verify_client(
                    config,
                    pool.for_site(CallSite::ResearchVerify),
                    config.routing.model_for(CallSite::ResearchVerify),
                    config.routing.effort_for(CallSite::ResearchVerify),
                ),
                synth_client: pool.for_site(CallSite::ResearchSynthesize),
                routing: config.routing.clone(),
                backend: config.backend,
                search,
                clock: Arc::clone(&clock),
                scope_mode: mode(pipeline::SCOPE_MODE_ID)?,
                extract_mode: mode(pipeline::EXTRACT_MODE_ID)?,
                merge_mode: mode(pipeline::MERGE_MODE_ID)?,
                synth_mode: mode(pipeline::SYNTH_MODE_ID)?,
                verify_mode: pipeline::research_verify_mode(&verify_mode),
                input_max_chars: config.input_max_chars,
                concurrency: usize::from(config.research_concurrency),
                max_age_hours: config.exa_max_age_hours,
                jev: claim_jev,
                // 073: the pinned entry and 065's injection threshold under `on`.
                claim_settle: claim_settle_for(
                    config,
                    crate::jev::policy::settle::RESEARCH_CLAIM_THRESHOLDS,
                ),
                jev_injection: injection_jev,
            })),
            None => None,
        };

        let deterministic = Arc::new(CheckDeps {
            model_client: pool.for_site(CallSite::CheckTranslate),
            translate_mode: mode(deterministic_translate::TRANSLATE_MODE_ID)?,
            goal_mode: mode(deterministic_goal::GOAL_MODE_ID)?,
            input_max_chars: config.input_max_chars,
        });

        // Catalog honesty (FR-007): a disabled capability is absent from the
        // catalog, not present-but-erroring.
        let mut tool_router = Self::tool_router();
        if memory.is_none() {
            for name in ["save", "recall", "forget", "surface"] {
                tool_router.remove_route(name);
            }
        }
        if research.is_none() {
            tool_router.remove_route("research");
        }
        if grounded.is_none() {
            tool_router.remove_route(GROUNDED_VERIFY_ID);
        }

        Ok(Self {
            tool_router,
            pool,
            storage,
            clock,
            registry: Arc::new(registry),
            memory,
            research,
            grounded,
            deterministic,
            checkpoint,
            session_id,
            routing: config.routing.clone(),
            max_claim_chars: config.input_max_chars,
            measure_074: config.jev.measure_074,
            record_content: config.record_content,
        })
    }

    /// The arguments to keep with this call's record, or `None` when call
    /// text is off.
    fn kept_arguments<P: serde::Serialize>(&self, params: &P) -> Option<serde_json::Value> {
        self.record_content
            .then(|| texts::arguments_json(params))
            .flatten()
    }

    /// The `verify` tool: k stance-blind passes, aggregated verdict.
    #[tool(
        name = "verify",
        description = "Independently verify a claim. Runs multiple parallel verification passes \
        that see only the claim and optional context - never the requester's stance or \
        conversation. Returns a structured verdict: supported or refuted, specific concrete \
        findings (every refutation names the exact error), and a confidence score derived from \
        cross-pass agreement. Findings that make one point in other words are listed once; \
        repeats_left_out holds the dropped ones, and repeats_skipped says why they were not \
        compared. Further model calls report claim_form (testable, absolute or \
        cannot_fail) for how the claim is worded; when caution is set, report it with the \
        verdict; claim_to_test, offered for a refuted absolute, is a proposal that is not \
        verified. Passes judge from the claim, the context and the model's own \
        training knowledge only, so for anything newer than that training (recent releases, \
        versions, current status) pass the evidence as context; without it a true recent fact \
        can be refuted with high confidence. Claim and context together are limited by \
        INPUT_MAX_CHARS. Use when an assertion matters and being confidently wrong is costly."
    )]
    pub async fn verify(
        &self,
        Parameters(params): Parameters<VerifyParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<Verdict>>, ErrorData> {
        // context.ct fires on an MCP cancellation notification and on service
        // shutdown (client disconnect ends the stdio service).
        self.verify_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `unstick` tool: one committed next step for a stuck caller.
    #[tool(
        name = "unstick",
        description = "Break a stuck loop by committing to one concrete next step. Call when you \
        have a goal, you have tried things, and you are producing plausible motion that goes \
        nowhere. Provide the goal, where you are blocked, and what you already tried; you get \
        back exactly one immediately actionable step with a rationale - never a menu of options, \
        never a plan. An external frame breaks the loop you cannot see from inside."
    )]
    pub async fn unstick(
        &self,
        Parameters(params): Parameters<UnstickParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<NextStep>>, ErrorData> {
        self.unstick_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `diverge` tool: k stance-blind passes under distinct generative
    /// lenses, returning a deduplicated set of distinct framings.
    #[tool(
        name = "diverge",
        description = "Break out of a single framing of a problem. Runs parallel stance-blind \
        passes, each attacking the problem from a distinct angle (invert the goal, change whose \
        problem it is, shift the time horizon, deny the load-bearing assumption, reframe the \
        problem class), and returns a deduplicated set of genuinely different framings - each a \
        one-line reframing plus what it changes, labeled with the angle that produced it. Pass \
        the ideas you already have in already_have and they are kept out of the answer. \
        common_framing is the obvious reframing the angles were told to move away from, shown \
        only without already_have. Each number a framing states comes with a phrase of your text that holds it, or is \
        marked unsourced. Use when you are anchored or tunnel-visioned and need real \
        alternatives, not a more confident version of the framing you already hold. To judge \
        whether a claim is true use verify; to commit to one next step use unstick."
    )]
    pub async fn diverge(
        &self,
        Parameters(params): Parameters<DivergeParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<DivergeResult>>, ErrorData> {
        self.diverge_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `decide` tool: one scored pass per option order; the server averages
    /// them, picks the top option and derives confidence from the score margin.
    #[tool(
        name = "decide",
        description = "Choose among two to ten options under tradeoffs, with the \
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
        unstick; for a computable comparison use check."
    )]
    pub async fn decide(
        &self,
        Parameters(params): Parameters<DecideParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<DecideResult>>, ErrorData> {
        self.decide_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `elicit` tool: surface the assumed objective and governing
    /// preferences before committing — the wrong-objective corrective.
    #[tool(
        name = "elicit",
        description = "Surface the objective you're about to pursue and the preferences that \
        should govern it, before you commit - the corrective for solving the assumed problem \
        instead of the user's real one. Returns the objective a surface reading would assume, the \
        governing preferences/constraints (each traced to its signal; revealed/stored ones \
        outrank merely stated ones), and the divergence points where the assumed objective likely \
        departs from the user's actual one - the questions worth resolving first. Inference, not \
        interrogation: with little signal it says so rather than inventing preferences. When \
        memory is configured it also consults your stored verified preferences. It surfaces only \
        - it does not block or modify anything (that is the checkpoint layer)."
    )]
    pub async fn elicit(
        &self,
        Parameters(params): Parameters<ElicitParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<ElicitResult>>, ErrorData> {
        self.elicit_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `save` tool: store one memory with derived trust.
    #[tool(
        name = "save",
        description = "Save a memory for future sessions: a skill (reusable approach that \
        worked), a lesson (what failed and why), or a fact (durable knowledge). Provide \
        provenance: where this came from and whether it is first-hand or from external content. \
        External memories are stored untrusted unless you request verification; verified or \
        first-hand memories rank higher at recall."
    )]
    pub async fn save(
        &self,
        Parameters(params): Parameters<SaveParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<SaveResult>, ErrorData> {
        self.save_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `recall` tool: semantically relevant memories for a query.
    #[tool(
        name = "recall",
        description = "Recall saved memories relevant to what you are working on. Describe what \
        you need in natural language; returns the most relevant skills, lessons, and facts from \
        prior sessions, ranked, each labeled with its provenance and trust standing. Call before \
        re-deriving something that may already be solved."
    )]
    pub async fn recall(
        &self,
        Parameters(params): Parameters<RecallParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<RecallResult>, ErrorData> {
        self.recall_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `forget` tool: permanently delete one memory by id.
    #[tool(
        name = "forget",
        description = "Permanently delete a saved memory by id. Use when a memory is wrong, \
        stale, or should not be retained. Deletion is irreversible; the memory will never \
        appear in recall again."
    )]
    pub async fn forget(
        &self,
        Parameters(params): Parameters<ForgetParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<ForgetResult>, ErrorData> {
        self.forget_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `surface` tool: prompt-time memory push (016).
    #[tool(
        name = "surface",
        description = "Prompt-time memory push: deterministically rank the stored memories against the turn's starting prompt and surface the few relevant trusted ones (verbatim content + memory id + trust standing) as clearly-labeled advisory context - the model applies or ignores them; nothing is an instruction. Trusted memories only; at most a small capped number above a conservative relevance floor; a memory is surfaced at most once per session. No model passes - selection is pure ranking over stored data under a hard 500ms budget; on timeout or any failure the turn proceeds with nothing surfaced (fail-open). In the catalog only when the memory capability is configured. Intended to be invoked by the harness's UserPromptSubmit hook (integrations/claude-code); calling it directly behaves identically."
    )]
    pub async fn surface(
        &self,
        Parameters(params): Parameters<SurfaceParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<SurfaceResult>, ErrorData> {
        self.surface_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    async fn surface_with_ct(
        &self,
        params: SurfaceParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<SurfaceResult>, ErrorData> {
        let deps = Arc::clone(self.memory_deps()?);
        // Attribution: the embed lookup is the only metered call on this path.
        let model = deps.embedder.model_id().to_string();
        self.run_recorded(
            "surface",
            model,
            RecordDims::default(),
            ct,
            caller.clone(),
            async { memory_push::run(&deps, &params, caller.as_ref()).await },
        )
        .await
    }

    /// The `research` tool: offloaded, cited, adversarially-verified answers.
    #[tool(
        name = "research",
        description = "Offload a research question; get back a short, cited, \
        adversarially-verified answer - not a pile of links. Runs scoped parallel searches, \
        reads each kept source's text, extracts claims, verifies every claim with independent \
        refute-biased \
        passes, leaving out claims every verifier found the sources did not establish (which \
        is not a finding that they are false), and surfacing split verdicts as contested, and \
        synthesizes a compact answer with inline citations, surfaced \
        disagreements, and stated gaps. Depth scales rigor; budget and deadline ceilings \
        synthesize early and say so. Every citation resolves to a source read during the run; \
        a source whose text was cut at the length cap is marked truncated. With the Jev \
        injection screen on, a source whose page text addresses an AI carries an advisory \
        warning (measured recall 0.86; 10 of 413 clean pages warned, 9 of them about prompt \
        injection); no warning does not mean the page is clean. With Jev claim settling on, a \
        claim every source supports may skip the verifier passes; its finding then says \
        settled_by jev and stays unverified, never confirmed."
    )]
    pub async fn research(
        &self,
        Parameters(params): Parameters<ResearchParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<ResearchResult>>, ErrorData> {
        self.research_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `grounded_verify` tool: verify against machine-assembled verbatim
    /// source (008). Gated on `GROUNDED_VERIFY_ROOT`.
    #[tool(
        name = "grounded_verify",
        description = "Verify a claim against verbatim source you name. You give a claim and a set \
        of source locators (file paths or file/line ranges within the configured root); the server \
        reads that exact text and runs independent stance-blind passes over it - you cannot \
        paraphrase or bias the evidence. Returns a verdict (supported/refuted), findings citing \
        the source, a confidence from cross-pass agreement, an evidence manifest of exactly what \
        was read, and a completeness signal naming any evidence you did not provide. Locators \
        resolve inside one configured source root: give a path relative to it or an absolute \
        path inside it (globs are always relative); an error names the root. Files whose names \
        mark them as secrets (for example .env, key files and credential files) are refused. An \
        exact path to one fails the call. A glob leaves them out, lists them under refused and \
        sets evidence_reduced; if every match is refused the call fails. A supported verdict \
        lists not_checked, what it did not establish: report it with the verdict. Findings that \
        make one point in other words are listed once; repeats_left_out holds the dropped ones, \
        and repeats_skipped says why they were not compared. Use when a claim \
        must be checked against source you should not be trusted to summarize."
    )]
    pub async fn grounded_verify(
        &self,
        Parameters(params): Parameters<GroundedVerifyParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<GroundedVerdict>>, ErrorData> {
        self.grounded_verify_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `check` tool: checkable claims settled by execution, not judgment.
    #[tool(
        name = "check",
        description = "Settle a checkable claim by execution, not judgment. The claim is translated into a small formal problem - an arithmetic comparison or a logic/constraint system - and a deterministic engine executes it: no judge to fool, no calibration, no sycophancy. Returns the verdict with the executed formal form and the engine's raw result so the check is auditable, plus a solver witness when one exists. A claim that bundles several statements is checked part by part: parts holds each part's own verdict, form and result, and the top-level verdict of a bundle is refuted if any part is refuted and not_checkable otherwise - never supported, because nothing can confirm the parts cover every statement of the claim; every_listed_part_held says whether every part the translator listed held as formalized, and each part's verdict is in parts. The executed comparison is in formal_form: an equality (==) was checked exactly, a tolerance form (<= a bound) only to within that bound. To find a best value rather than any value that fits, pass goal (for example 'smallest number of rounds' or 'largest damage per cost'): optimum then holds the best value, the assignment that reaches it, and whether the solver proved it is the best, found that the goal is unbounded, or could not prove it. Claims that cannot be formalized honestly (judgment, taste, open questions) return not_checkable with the reason - route those to verify instead."
    )]
    pub async fn check(
        &self,
        Parameters(params): Parameters<CheckParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<WithOutsideText<CheckResult>>, ErrorData> {
        self.check_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `checkpoint_action` tool: the harness-triggered pre-action gate.
    #[tool(
        name = "checkpoint_action",
        description = "Pre-action checkpoint: deterministically evaluate one pending, risk-matched action against verified stored constraints before it runs. Returns hold (escalate to the user, quoting the conflicting stored memory) or silence. Decides within a hard time budget and fails open - an error or timeout never blocks the action. Never modifies the action. Intended to be invoked by the harness's pre-action hook; calling it directly behaves identically."
    )]
    pub async fn checkpoint_action(
        &self,
        Parameters(params): Parameters<CheckpointActionParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<CheckpointResult>, ErrorData> {
        self.checkpoint_action_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `checkpoint_batch` tool: harness-triggered post-batch screening.
    #[tool(
        name = "checkpoint_batch",
        description = "Post-batch checkpoint: after a completed group of tool calls, deterministically screen the recent trajectory for loops (the same normalized action repeated) and repeated failures (the same action failing consecutively). Returns a flag naming the specific repeated action and count, or silence. Pure and local - no model call, no network. A delivered flag is cooldown-suppressed at subsequent checkpoints until resolved. Fails open. Intended to be invoked by the harness's post-batch hook; calling it directly behaves identically."
    )]
    pub async fn checkpoint_batch(
        &self,
        Parameters(params): Parameters<CheckpointBatchParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<CheckpointResult>, ErrorData> {
        self.checkpoint_batch_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    /// The `checkpoint_turn` tool: harness-triggered end-of-turn review.
    #[tool(
        name = "checkpoint_turn",
        description = "End-of-turn checkpoint: deterministically mine the turn's final message and recent trajectory for candidate contradictions (against earlier committed statements and verified stored decisions) and, when memory is configured, candidate preference violations (the turn vs recalled trusted stored preferences); only when candidates exist, one independent blind review pass classifies them - a single hop judges both. A confirmed contradiction returns a flag citing both conflicting statements; a confirmed preference violation returns a flag quoting the stored preference verbatim with its provenance (memory id + trust standing) so the model can revise or explicitly contest it; both together return one combined flag. Delivered as forced continuation - the turn does not end until the model addresses it (at most once per turn). Otherwise silence. Preference enforcement never holds and never rewrites; with memory unconfigured, behavior is identical to the contradiction-only tool. With memory configured the same pass also judges capture-worthiness: a turn that produced a demonstrably working approach or a diagnosed failure may propose one candidate memory, stored quarantined (untrusted, never surfaced by push, capped per session) and promotable only through explicit re-admission or verification - capture never affects the verdict and fails open. Verdict and wording are server-assembled; the review pass never decides or phrases the verdict. Fails open. Intended to be invoked by the harness's stop hook; calling it directly behaves identically."
    )]
    pub async fn checkpoint_turn(
        &self,
        Parameters(params): Parameters<CheckpointTurnParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<Json<CheckpointResult>, ErrorData> {
        self.checkpoint_turn_with_ct(params, context.ct, CallerTrace::from_meta(&context.meta))
            .await
    }

    async fn checkpoint_action_with_ct(
        &self,
        params: CheckpointActionParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<CheckpointResult>, ErrorData> {
        let deps = Arc::clone(&self.checkpoint);
        // Attribution: the embed lookup is the only metered call on this path.
        let model = deps.embedder.as_ref().map_or_else(
            || self.attributed(CallSite::CheckpointReview),
            |e| e.model_id().to_string(),
        );
        self.run_recorded(
            "checkpoint_action",
            model,
            RecordDims::default(),
            ct,
            caller.clone(),
            async { checkpoint_run::run_action(&deps, &params, caller.as_ref()).await },
        )
        .await
    }

    async fn checkpoint_batch_with_ct(
        &self,
        params: CheckpointBatchParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<CheckpointResult>, ErrorData> {
        let deps = Arc::clone(&self.checkpoint);
        self.run_recorded(
            "checkpoint_batch",
            self.attributed(CallSite::CheckpointReview),
            RecordDims::default(),
            ct,
            caller.clone(),
            async { checkpoint_run::run_batch(&deps, &params, caller.as_ref()).await },
        )
        .await
    }

    async fn checkpoint_turn_with_ct(
        &self,
        params: CheckpointTurnParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<CheckpointResult>, ErrorData> {
        let deps = Arc::clone(&self.checkpoint);
        self.run_recorded(
            "checkpoint_turn",
            self.attributed(CallSite::CheckpointReview),
            RecordDims::default(),
            ct,
            caller.clone(),
            async { checkpoint_run::run_turn(&deps, &params, caller.as_ref()).await },
        )
        .await
    }

    /// The per-process session id (one stdio connection per process) —
    /// telemetry's `service.instance.id` (007 D6).
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The memory deps, or the internal error for a tool that should not have
    /// been reachable — the catalog omits memory tools when disabled (FR-007),
    /// so a call without deps is a client ignoring the catalog.
    fn memory_deps(&self) -> Result<&Arc<MemoryDeps>, ErrorData> {
        self.memory.as_ref().ok_or_else(|| {
            ErrorData::internal_error(
                "memory capability is disabled (VOYAGE_API_KEY is not configured)".to_string(),
                None,
            )
        })
    }

    async fn save_with_ct(
        &self,
        params: SaveParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<SaveResult>, ErrorData> {
        let deps = Arc::clone(self.memory_deps()?);
        // Model attribution is known up front: a verifying save is dominated
        // by the verify ensemble's model; otherwise only the embedder runs.
        let model = if memory_tools::save_runs_verification(&params) {
            self.attributed(CallSite::Verify)
        } else {
            deps.embedder.model_id().to_string()
        };
        self.run_recorded(
            "save",
            model,
            RecordDims::default(),
            ct,
            caller.clone(),
            async { memory_tools::save(&deps, &params, caller.as_ref()).await },
        )
        .await
    }

    async fn recall_with_ct(
        &self,
        params: RecallParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<RecallResult>, ErrorData> {
        let deps = Arc::clone(self.memory_deps()?);
        let model = deps.embedder.model_id().to_string();
        self.run_recorded("recall", model, RecordDims::default(), ct, caller, async {
            memory_tools::recall(&deps, &params).await
        })
        .await
    }

    async fn check_with_ct(
        &self,
        params: CheckParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<WithOutsideText<CheckResult>>, ErrorData> {
        let effort = params.effort;
        let deps = Arc::clone(&self.deterministic);
        // Translation is the only metered call — anthropic-model attribution.
        self.run_reported(
            "check",
            self.attributed(CallSite::CheckTranslate),
            RecordDims::effort(effort).with_arguments(self.kept_arguments(&params)),
            ct,
            caller,
            async {
                let client = self
                    .pool
                    .for_site_with_effort(CallSite::CheckTranslate, effort);
                check_tool::run_with(&deps, &params, client.as_ref()).await
            },
        )
        .await
    }

    async fn research_with_ct(
        &self,
        params: ResearchParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<WithOutsideText<ResearchResult>>, ErrorData> {
        let deps = Arc::clone(self.research.as_ref().ok_or_else(|| {
            ErrorData::internal_error(
                "research capability is disabled (EXA_API_KEY is not configured)".to_string(),
                None,
            )
        })?);
        let constraints = params.constraints.clone().unwrap_or_default();
        // LLM calls dominate research cost; Exa bills per request, not per
        // token — attribute the record to the anthropic model (plan.md).
        // Research is the one tool whose call sites can differ, so it records
        // per-model usage rather than a single token pair (018 FR-007).
        // 019: stamp the rigor tier so the run's budget ceiling is recoverable
        // from the record. The default must match `settings`' — a request that
        // omits `depth` still ran under a tier.
        let depth = params.depth.unwrap_or(Depth::Standard);
        // 059 FR-010: one accumulator per run, read by the record guard on
        // every exit and added to by the pipeline on every Exa call.
        let search_cost = Arc::new(crate::telemetry::SearchCost::default());
        let pages = Arc::new(crate::telemetry::PageCounts::default());
        let non_model = Arc::new(crate::telemetry::NonModelUsage::default());
        // 064: the run's Jev rows, written by the record guard on every exit.
        let jev_rows = Arc::new(crate::telemetry::JevShadow::default());
        // 073 review nit 2a: the span's mode is `on` when either research
        // Jev site is on; claim_settle is present exactly when claims are on.
        jev_rows.set_mode(research_span_mode(
            deps.jev_injection.as_ref().map(|injection| injection.mode),
            deps.claim_settle.is_some(),
        ));
        let jev_dims =
            (deps.jev.is_some() || deps.jev_injection.is_some()).then(|| Arc::clone(&jev_rows));
        // 073: with research claims on, a stored drift revert stops settles
        // for this run (spec FR-014); read once per run, so a revert written
        // after the last run applies without a restart.
        let claims_key =
            deps.claim_settle
                .map(|settle| crate::storage::jev_claim_revert::ClaimRevertKey {
                    jev_model: settle.entry.jev_model.to_string(),
                    big_model: settle.entry.ensemble_model.to_string(),
                    question_version: settle.entry.question_version,
                    verify_prompt_version: settle.entry.verify_prompt_version,
                });
        if let Some(key) = &claims_key {
            self.mark_claims_revert(key, &jev_rows).await;
        }
        // 074 D4: in shadow with the key, the run measures until both 074
        // looks are recorded; read once per run.
        if crate::jev::claims_window::claims_measuring(
            self.storage.as_ref(),
            self.measure_074,
            deps.jev.as_ref().map(|jev| jev.model.as_str()),
            deps.claim_settle.is_some(),
            deps.routing.model_for(CallSite::ResearchVerify),
            crate::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION,
        )
        .await
        {
            jev_rows.set_claims_measuring();
        }
        // 028 FR-015: a caller may reduce concurrency, never raise it. Clamped
        // rather than rejected — see 028 research D3: the caller asked for the
        // research, and the concurrency was advice about running it, so a
        // request above the ceiling is one the server declines while still
        // doing the work. The effective value is what the run uses.
        let concurrency = crate::research::contract::effective_concurrency(
            constraints.concurrency,
            deps.concurrency,
        )
        .map_err(|e| to_error_data(&e))?;
        // 028 D3: a reduced value is otherwise invisible — the caller is not
        // told and the record has no column for it. Naming both numbers here
        // is what keeps the clamp inspectable, which is the condition the
        // corpus rule attaches to any value configuration can no longer
        // predict.
        if let Some(requested) = constraints.concurrency {
            if requested as usize != concurrency {
                tracing::info!(
                    requested,
                    effective = concurrency,
                    "research concurrency reduced to the configured ceiling"
                );
            }
        }
        let result = self
            .run_recorded_as(
                "research",
                self.attributed(CallSite::ResearchScope),
                // `research` exposes no effort argument (028 FR-011): its four
                // call sites are independently configured, so there is no single
                // override to record. Nor a pass count — its verification fan-out
                // is per claim, not a caller-set ensemble.
                RecordDims {
                    depth: Some(depth),
                    search_cost: Some(Arc::clone(&search_cost)),
                    pages: Some(Arc::clone(&pages)),
                    non_model: Some(Arc::clone(&non_model)),
                    jev: jev_dims,
                    arguments: self.kept_arguments(&params),
                    ..RecordDims::default()
                },
                ct,
                caller,
                async {
                    pipeline::run_at(
                        &deps,
                        &params,
                        concurrency,
                        &search_cost,
                        &pages,
                        &non_model,
                        &jev_rows,
                    )
                    .await
                },
                WithOutsideText::new,
            )
            .await;
        // 073: the run's rows are recorded; check the claims drift window
        // and, on a failure, store the revert and export its span.
        if let Some(key) = &claims_key {
            self.check_claims_drift(key, &jev_rows).await;
        }
        result
    }

    /// 073: with research claims on, a stored drift revert for `key` stops
    /// settles for this run (spec FR-014); a failed lookup does too.
    async fn mark_claims_revert(
        &self,
        key: &crate::storage::jev_claim_revert::ClaimRevertKey,
        jev_rows: &crate::telemetry::JevShadow,
    ) {
        match crate::jev::startup::claims_revert_holds(self.storage.as_ref(), key).await {
            Ok(true) => jev_rows.set_settle_reverted(),
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %e, "research-claims revert lookup failed; no claim settles this run");
                jev_rows.set_settle_reverted();
            }
        }
    }

    /// 073: after a run's rows are recorded, the claims drift check; a
    /// failure stores the revert and exports its span. A run that started
    /// under a held revert skips it: its claims took the shadow path, so the
    /// window is unchanged (review finding 4).
    async fn check_claims_drift(
        &self,
        key: &crate::storage::jev_claim_revert::ClaimRevertKey,
        jev_rows: &crate::telemetry::JevShadow,
    ) {
        if jev_rows.settle_reverted() {
            return;
        }
        // Re-review finding 2: another run may have stored a revert since this
        // run started; checking the same window again would store a second.
        match crate::jev::startup::claims_revert_holds(self.storage.as_ref(), key).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(error = %e, "research-claims revert lookup failed before the drift check");
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        match crate::jev::startup::evaluate_claims_drift(
            self.storage.as_ref(),
            key,
            &id,
            self.clock.now(),
        )
        .await
        {
            Ok(Some(revert)) => {
                tracing::warn!(
                    bound = revert.bound,
                    "research-claims drift check failed; settles stop until the key changes"
                );
                crate::observability::emit_research_claims_revert(&revert);
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "research-claims drift check failed to run"),
        }
    }

    async fn grounded_verify_with_ct(
        &self,
        params: GroundedVerifyParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<WithOutsideText<GroundedVerdict>>, ErrorData> {
        let effort = params.effort;
        let deps = Arc::clone(self.grounded.as_ref().ok_or_else(|| {
            ErrorData::internal_error(
                "grounded_verify capability is disabled (GROUNDED_VERIFY_ROOT is not configured)"
                    .to_string(),
                None,
            )
        })?);
        // The stance-blind passes dominate cost — attribute to the anthropic model.
        self.run_reported(
            GROUNDED_VERIFY_ID,
            self.attributed(CallSite::GroundedVerify),
            RecordDims::ensemble(effort, params.passes.map(u32::from))
                .with_arguments(self.kept_arguments(&params)),
            ct,
            caller,
            async {
                let client = self
                    .pool
                    .for_site_with_effort(CallSite::GroundedVerify, effort);
                deps.evaluate_with(&params, client.as_ref())
                    .await
                    .map(|run| (run.verdict, run.input_tokens, run.output_tokens))
            },
        )
        .await
    }

    async fn forget_with_ct(
        &self,
        params: ForgetParams,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
    ) -> Result<Json<ForgetResult>, ErrorData> {
        let deps = Arc::clone(self.memory_deps()?);
        // No provider call is involved; attribute to the embedder model the
        // capability is keyed on.
        let model = deps.embedder.model_id().to_string();
        self.run_recorded("forget", model, RecordDims::default(), ct, caller, async {
            memory_tools::forget(&deps, &params).await
        })
        .await
    }

    /// Record an invocation whose call sites all run on one model — eleven of
    /// the twelve, and every invocation when nothing is routed.
    async fn run_recorded<T, Fut>(
        &self,
        tool_id: &'static str,
        model: String,
        dims: RecordDims,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
        work: Fut,
    ) -> Result<Json<T>, ErrorData>
    where
        T: serde::Serialize,
        Fut: std::future::Future<Output = Result<(T, u64, u64), AppError>>,
    {
        let work = one_model(model.clone(), work);
        self.run_recorded_as(tool_id, model, dims, ct, caller, work, |value, _| value)
            .await
    }

    /// [`Self::run_recorded`] for a reasoning tool: its result also says what
    /// hooks on the computer added to its model calls.
    async fn run_reported<T, Fut>(
        &self,
        tool_id: &'static str,
        model: String,
        dims: RecordDims,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
        work: Fut,
    ) -> Result<Json<WithOutsideText<T>>, ErrorData>
    where
        T: serde::Serialize,
        Fut: std::future::Future<Output = Result<(T, u64, u64), AppError>>,
    {
        let work = one_model(model.clone(), work);
        self.run_recorded_as(tool_id, model, dims, ct, caller, work, WithOutsideText::new)
            .await
    }

    /// The shared per-invocation wrapper: single exit point where every path —
    /// success, each failure class, cancellation (ct select arm), abandonment
    /// (guard Drop backstop) — leaves exactly one record (FR-010).
    ///
    /// The invocation may span models (018 FR-007). `attributed` is the
    /// fallback model name for exits that carry no usage at all — a
    /// cancellation or a failure before any pass completed. `answer` makes the
    /// returned and kept result from the work's value and what hooks added to
    /// its model calls.
    #[allow(clippy::too_many_arguments)] // the record's dimensions plus the work and its answer
    async fn run_recorded_as<T, R, Fut>(
        &self,
        tool_id: &'static str,
        attributed: String,
        dims: RecordDims,
        ct: tokio_util::sync::CancellationToken,
        caller: Option<CallerTrace>,
        work: Fut,
        answer: fn(T, Option<OutsideTextTotals>) -> R,
    ) -> Result<Json<R>, ErrorData>
    where
        R: serde::Serialize,
        Fut: std::future::Future<Output = Result<(T, ModelUsage), AppError>>,
    {
        let billed_to = attributed.clone();
        let mut guard = RecordGuard::new(
            Arc::clone(&self.storage),
            Arc::clone(&self.clock),
            self.session_id.clone(),
            tool_id.to_string(),
            attributed,
            dims,
            caller,
        );

        // 060 D11: the invocation's work runs inside its cost meter, which the
        // claude_cli client records into.
        let work = crate::telemetry::CLI_COST.scope(guard.cli_cost(), work);
        tokio::select! {
            () = ct.cancelled() => {
                let error = to_error_data(&AppError::Cancelled);
                guard.failed(&error);
                guard.finish(&ModelUsage::default(), Outcome::Cancelled).await;
                Err(error)
            }
            result = work => {
                match result {
                    Ok((value, usage)) => {
                        let value = answer(value, guard.outside_text());
                        guard.answered(&value);
                        guard.finish(&usage, Outcome::Success).await;
                        Ok(Json(value))
                    }
                    Err(error) => {
                        // A failure can still have been billed: a truncation
                        // or a refusal is an HTTP 200 the provider charged
                        // for, and an ensemble below quorum was charged for
                        // every pass it did complete. The producer counts
                        // those tokens; this is where they get a model, which
                        // is sound because the eleven single-model tools run
                        // exactly one (020). A failure that genuinely cost
                        // nothing — a timeout, a transport error, invalid
                        // input — carries (0, 0) and still records empty.
                        let (input_tokens, output_tokens) = error.billed();
                        let usage = if input_tokens == 0 && output_tokens == 0 {
                            ModelUsage::default()
                        } else {
                            ModelUsage::single(&billed_to, input_tokens, output_tokens)
                        };
                        let outcome = error.outcome();
                        let error = to_error_data(&error);
                        guard.failed(&error);
                        guard.finish(&usage, outcome).await;
                        Err(error)
                    }
                }
            }
        }
    }
}

/// A single-model invocation's tokens as its usage, attributed to `model`.
async fn one_model<T>(
    model: String,
    work: impl std::future::Future<Output = Result<(T, u64, u64), AppError>>,
) -> Result<(T, ModelUsage), AppError> {
    work.await.map(|(value, input_tokens, output_tokens)| {
        (
            value,
            ModelUsage::single(&model, input_tokens, output_tokens),
        )
    })
}

// The router expression must be the instance field — the macro default
// (`Self::tool_router()`) would rebuild the full, ungated router per call and
// silently undo the capability gating done at construction.
//
// The allow is for the macro's generated dispatch methods: clippy 1.98's
// `unused_async_trait_impl` fires on code `tool_handler` emits, whose async
// shape is rmcp's contract, not ours to rewrite.
#[allow(clippy::unused_async_trait_impl)]
#[tool_handler(router = self.tool_router)]
impl ServerHandler for Parallax {
    fn get_info(&self) -> ServerConfig {
        let mut instructions = String::from(
            "Parallax: independent correctives for the calling model's blind spots. \
             Call `verify` when an assertion matters and being confidently wrong is costly. \
             Call `check` instead when the claim's truth is computable (arithmetic, \
             quantitative comparisons, logical/constraint consistency) - a deterministic \
             engine decides, not a judge. Call `unstick` when you are stuck or looping \
             and need to commit to one concrete next step.",
        );
        if self.memory.is_some() {
            instructions.push_str(
                " Call `recall` before re-deriving prior work, `save` to keep a skill, \
                 lesson, or fact for future sessions, and `forget` to delete a stored \
                 memory by id.",
            );
        }
        if self.research.is_some() {
            instructions.push_str(
                " Call `research` to offload a web research question to a separate \
                 budget and get back a short, cited, adversarially-verified answer.",
            );
        }
        if self.grounded.is_some() {
            instructions.push_str(
                " Call `grounded_verify` to verify a claim against verbatim source you name \
                 (file paths or line ranges) - the server reads the exact text, so you cannot \
                 paraphrase the evidence. Files whose names mark them as secrets are refused.",
            );
        }
        instructions.push_str(
            " The `checkpoint_*` tools are trajectory checkpoints triggered by the \
             harness's hooks when the checkpoint integration is installed - they are \
             not for routine self-invocation.",
        );
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(instructions)
    }
}

/// 073 review nit 2a: the research invocation span's Jev mode, the higher
/// of the injection site's (when configured) and the claims site's.
fn research_span_mode(
    injection: Option<crate::traits::classifier::JevMode>,
    claims_on: bool,
) -> crate::traits::classifier::JevMode {
    use crate::traits::classifier::JevMode;
    if claims_on || injection == Some(JevMode::On) {
        JevMode::On
    } else {
        JevMode::Shadow
    }
}

/// 073: the research-claims settle configuration under `on`: the entry in
/// `thresholds` matching the configured key and 065's injection threshold for
/// the Jev model; `None` otherwise.
fn claim_settle_for(
    config: &Config,
    thresholds: &[crate::jev::policy::settle::ClaimThresholdEntry],
) -> Option<crate::research::pipeline::ClaimSettle> {
    if config.jev.research_claims != crate::traits::classifier::JevMode::On {
        return None;
    }
    crate::jev::policy::settle::claim_threshold_for(
        thresholds,
        &config.jev.model,
        config.routing.model_for(CallSite::ResearchVerify),
        crate::jev::policy::settle::RESEARCH_CLAIM_QUESTION_VERSION,
        crate::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION,
        crate::jev::policy::settle::RESEARCH_CLAIM_LABEL_PASS_VERSION,
    )
    .zip(crate::jev::policy::injection_threshold(&config.jev.model))
    .map(
        |(entry, injection_threshold)| crate::research::pipeline::ClaimSettle {
            entry,
            injection_threshold,
        },
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::storage::SqliteStorage;
    use crate::traits::client::{Completion, MockModelClient};
    use crate::traits::clock::SystemClock;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn the_endpoint_resolved_for_the_table_follows_the_backend() {
        // Anthropic config: the table names the Anthropic base.
        let mut cfg = crate::config::test_config();
        cfg.anthropic_api_base = "https://api.anthropic.example".into();
        cfg.openai_api_base = "http://localhost:11434/v1".into();
        assert_eq!(
            Parallax::resolved_endpoint(&cfg),
            "https://api.anthropic.example"
        );

        // openai_compat config: the table names the OpenAI-compatible base
        // (which on a BYOM local setup is Ollama, not the OpenAI cloud).
        cfg.backend = crate::config::Backend::OpenAiCompat;
        assert_eq!(
            Parallax::resolved_endpoint(&cfg),
            "http://localhost:11434/v1"
        );
    }

    use crate::config::test_config;

    async fn server_with(client: MockModelClient) -> (Parallax, Arc<SqliteStorage>) {
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let server = Parallax::new(
            Arc::new(client),
            storage.clone(),
            Arc::new(SystemClock),
            &test_config(),
            false,
        )
        .unwrap();
        (server, storage)
    }

    // 071 T008 (clarify 5): a reverted construction starts turn review on the
    // shadow path; otherwise the flag starts false.
    #[tokio::test]
    async fn a_reverted_construction_starts_turn_review_on_the_shadow_path() {
        for reverted in [true, false] {
            let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
            let server = Parallax::new(
                Arc::new(MockModelClient::new()),
                storage,
                Arc::new(SystemClock),
                &test_config(),
                reverted,
            )
            .unwrap();
            let flag = server
                .checkpoint
                .turn_review_reverted
                .load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(flag, reverted);
        }
    }

    // 071 T010a (066 deferred list): with the key, the turn-review Jev client
    // is built when turn review is shadow or on, and not when it is off.
    #[tokio::test]
    async fn the_turn_review_jev_is_built_for_shadow_and_on_but_not_off() {
        use crate::traits::classifier::JevMode;
        for (mode, built) in [
            (JevMode::Shadow, true),
            (JevMode::On, true),
            (JevMode::Off, false),
        ] {
            let mut config = test_config();
            config.jev.api_key = Some("ts-test-key".into());
            config.jev.turn_review = mode;
            let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
            let server = Parallax::new(
                Arc::new(MockModelClient::new()),
                storage,
                Arc::new(SystemClock),
                &config,
                false,
            )
            .unwrap();
            assert_eq!(server.checkpoint.jev.is_some(), built, "{mode:?}");
        }
    }

    // 073 review finding 1: with the key and Exa, the research claim Jev is
    // built when research claims are shadow or on, and not when off.
    #[tokio::test]
    async fn the_claim_jev_is_built_for_shadow_and_on_but_not_off() {
        use crate::traits::classifier::JevMode;
        for (mode, built) in [
            (JevMode::Shadow, true),
            (JevMode::On, true),
            (JevMode::Off, false),
        ] {
            let mut config = test_config();
            config.jev.api_key = Some("ts-test-key".into());
            config.exa_api_key = Some("exa-test-key".into());
            config.jev.research_claims = mode;
            let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
            let server = Parallax::new(
                Arc::new(MockModelClient::new()),
                storage,
                Arc::new(SystemClock),
                &config,
                false,
            )
            .unwrap();
            let research = server
                .research
                .as_ref()
                .expect("research deps with an Exa key");
            assert_eq!(research.jev.is_some(), built, "{mode:?}");
        }
    }

    // 073 review finding 4: a run that started under a held revert skips the
    // post-run drift check, so a failing window stores no second revert; a run
    // without one stores the revert.
    #[tokio::test]
    async fn a_run_under_a_held_revert_stores_no_new_revert() {
        use crate::error::Outcome;
        use crate::storage::jev::{JevOutcome, JevRecord, StoredSkipDecision};
        use crate::storage::jev_claim_revert::ClaimRevertKey;
        use crate::telemetry::JevShadow;
        use crate::traits::classifier::{JevMode, JevSite};
        let at = chrono::Utc::now() - chrono::Duration::hours(1);
        let row = |i: i64, decision: StoredSkipDecision| JevRecord {
            id: format!("claim-{i:03}"),
            created_at: at + chrono::Duration::seconds(i),
            server_session_id: "server-1".into(),
            harness_session_id: None,
            site: JevSite::ResearchClaims,
            mode: JevMode::On,
            // The window counts rows asked at the key's question version.
            questions_json: serde_json::json!([{ "id": "relation_1", "version": 1 }]),
            model_requested: "jev-1.14.0".into(),
            model_answered: Some("jev-1.14.0".into()),
            outcome: JevOutcome::Call(Outcome::Success),
            error_class: None,
            request_id: None,
            latency_ms: Some(90),
            input_tokens: Some(300),
            cost_usd: None,
            eval_id: None,
            invocation_id: Some("run-1".into()),
            claim_key: Some(format!("claim {i}")),
            source_ids: Some(vec!["s1".into()]),
            label_json: Some(
                serde_json::json!({ "support": "refuted", "verify_prompt_version": 1 }),
            ),
            label_source: Some("claude-opus-4-8/research-verify".into()),
            label_cost_usd: None,
            cooldown_suppressed: None,
            skip_decision: Some(decision),
            state_json: None,
            state_hash: None,
            transcript_ref: None,
            redaction_count: 0,
            truncated: false,
            applied: false,
        };
        let key = ClaimRevertKey {
            jev_model: "jev-1.14.0".into(),
            big_model: "claude-opus-4-8".into(),
            question_version: 1,
            verify_prompt_version: 1,
        };
        for reverted in [true, false] {
            let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
            let mut rows: Vec<JevRecord> = (0..59)
                .map(|i| row(i, StoredSkipDecision::Answers))
                .collect();
            rows.push(row(59, StoredSkipDecision::Audit));
            storage.record_jev(&rows).await.unwrap();
            let server = Parallax::new(
                Arc::new(MockModelClient::new()),
                storage.clone(),
                Arc::new(SystemClock),
                &test_config(),
                false,
            )
            .unwrap();
            let jev_rows = JevShadow::default();
            if reverted {
                jev_rows.set_settle_reverted();
            }
            server.check_claims_drift(&key, &jev_rows).await;
            let stored = storage.claim_revert_for(&key).await.unwrap();
            assert_eq!(stored.is_some(), !reverted, "reverted: {reverted}");
        }
        // Re-review finding 2: a revert another run stored after this run
        // started is found before the drift check, so no second row is stored.
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let mut rows: Vec<JevRecord> = (0..59)
            .map(|i| row(i, StoredSkipDecision::Answers))
            .collect();
        rows.push(row(59, StoredSkipDecision::Audit));
        storage.record_jev(&rows).await.unwrap();
        let server = Parallax::new(
            Arc::new(MockModelClient::new()),
            storage.clone(),
            Arc::new(SystemClock),
            &test_config(),
            false,
        )
        .unwrap();
        storage
            .record_claim_revert(&crate::storage::jev_claim_revert::ClaimRevert {
                id: "revert-by-another-run".into(),
                created_at: at,
                key: key.clone(),
                caught: 59,
                audited_misses: 1,
                estimate: 0.86,
                bound: 0.78,
                target: 0.95,
            })
            .await
            .unwrap();
        server.check_claims_drift(&key, &JevShadow::default()).await;
        let stored = storage.claim_revert_for(&key).await.unwrap().unwrap();
        assert_eq!(stored.id, "revert-by-another-run");
    }

    // 073 review nit 2a: the research span's Jev mode is the higher of the
    // injection site's and the claims site's: `on` when either is on.
    #[test]
    fn the_research_span_mode_is_on_when_either_site_is_on() {
        use crate::traits::classifier::JevMode;
        for (injection, claims_on, mode) in [
            (None, false, JevMode::Shadow),
            (None, true, JevMode::On),
            (Some(JevMode::Shadow), false, JevMode::Shadow),
            (Some(JevMode::Shadow), true, JevMode::On),
            (Some(JevMode::On), false, JevMode::On),
            (Some(JevMode::On), true, JevMode::On),
        ] {
            assert_eq!(
                research_span_mode(injection, claims_on),
                mode,
                "{injection:?} {claims_on}"
            );
        }
    }

    // 073 review finding 1: the settle configuration comes from the matching
    // entry and 065's injection threshold when research claims are on, and is
    // absent in shadow or without a matching entry.
    #[test]
    fn the_settle_configuration_comes_from_the_matching_entry_when_on() {
        use crate::jev::policy::settle::ClaimThresholdEntry;
        use crate::traits::classifier::JevMode;
        let mut config = test_config();
        config.jev.model = "jev-1.14.0".into();
        config.jev.research_claims = JevMode::On;
        let ensemble: &'static str = Box::leak(
            config
                .routing
                .model_for(CallSite::ResearchVerify)
                .to_string()
                .into_boxed_str(),
        );
        let entry = ClaimThresholdEntry {
            jev_model: "jev-1.14.0",
            ensemble_model: ensemble,
            question_version: crate::jev::policy::settle::RESEARCH_CLAIM_QUESTION_VERSION,
            verify_prompt_version: crate::research::prompts::RESEARCH_VERIFY_PROMPT_VERSION,
            label_pass_version: crate::jev::policy::settle::RESEARCH_CLAIM_LABEL_PASS_VERSION,
            supports_threshold: 0.9,
            jev_settle_weight: 0.5,
        };
        let settle = claim_settle_for(&config, &[entry]).expect("a settle configuration");
        assert_eq!(settle.entry, entry);
        assert!((settle.injection_threshold - 0.35).abs() < f64::EPSILON);
        assert!(claim_settle_for(&config, &[]).is_none());
        // 074 T003 (D8): an entry pinned under another label-pass version is
        // not this configuration's entry.
        let other_labels = ClaimThresholdEntry {
            label_pass_version: 1,
            ..entry
        };
        assert!(claim_settle_for(&config, &[other_labels]).is_none());
        config.jev.research_claims = JevMode::Shadow;
        assert!(claim_settle_for(&config, &[entry]).is_none());
    }

    fn catalog(server: &Parallax) -> Vec<String> {
        let mut names: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn without_capability_keys_the_catalog_is_exactly_the_correctives() {
        let (server, _) = server_with(MockModelClient::new()).await;
        assert_eq!(
            catalog(&server),
            [
                "check",
                "checkpoint_action",
                "checkpoint_batch",
                "checkpoint_turn",
                "decide",
                "diverge",
                "elicit",
                "unstick",
                "verify"
            ]
        );
        assert!(server.memory.is_none());
        assert!(server.research.is_none());
        // The instructions don't advertise tools that aren't there.
        let info = server.get_info();
        let instructions = info.instructions.unwrap();
        assert!(!instructions.contains("recall"));
        assert!(!instructions.contains("research"));
    }

    /// Each pass count reaches only its own tools. `diverge` used to be
    /// registered with `verify`'s count.
    #[tokio::test]
    async fn verify_and_diverge_pass_counts_are_independent() {
        let mut config = test_config();
        config.verify_ensemble_k = 2;
        config.diverge_ensemble_k = 4;
        let server = Parallax::new(
            Arc::new(MockModelClient::new()),
            Arc::new(SqliteStorage::connect(":memory:").await.unwrap()),
            Arc::new(SystemClock),
            &config,
            false,
        )
        .unwrap();
        let k = |id| server.registry.get(id).unwrap().ensemble_k;
        assert_eq!(k(VERIFY_ID), 2);
        assert_eq!(k(grounded_verify::GROUNDED_VERIFY_ID), 2);
        assert_eq!(k(DIVERGE_ID), 4);
    }

    #[tokio::test]
    async fn with_a_search_provider_the_research_tool_joins_the_catalog() {
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let search = crate::traits::search::MockSearchProvider::new();
        let server = Parallax::with_capabilities(
            Arc::new(MockModelClient::new()),
            storage,
            Arc::new(SystemClock),
            &test_config(),
            None,
            Some(Arc::new(search)),
            false,
        )
        .unwrap();
        assert_eq!(
            catalog(&server),
            [
                "check",
                "checkpoint_action",
                "checkpoint_batch",
                "checkpoint_turn",
                "decide",
                "diverge",
                "elicit",
                "research",
                "unstick",
                "verify"
            ]
        );
        let info = server.get_info();
        assert!(info.instructions.unwrap().contains("research"));
    }

    /// 028 T011 / FR-006: an unrecognised effort is a **caller input error**
    /// and the accepted values are in the published schema.
    ///
    /// The first implementation took `Option<String>` and hand-parsed it,
    /// which rejected correctly but left the schema saying only "string" — and
    /// the consumer of this server is a model reading that schema. Typing the
    /// field moves the accepted set into the contract, so the caller is
    /// constrained rather than merely corrected, and serde's own error names
    /// the alternatives.
    #[test]
    fn the_effort_argument_publishes_its_accepted_values_and_rejects_others() {
        let schema = serde_json::to_value(schemars::schema_for!(VerifyParams)).unwrap();
        let effort = &schema["properties"]["effort"];
        let rendered = serde_json::to_string(effort).unwrap();
        for level in ["low", "medium", "high", "max", "xhigh"] {
            assert!(
                rendered.contains(level),
                "the schema must name `{level}`: {rendered}"
            );
        }

        // Every accepted level round-trips.
        for level in crate::routing::Effort::ALL {
            let parsed: VerifyParams =
                serde_json::from_value(json!({ "claim": "c", "effort": level.as_str() })).unwrap();
            assert_eq!(parsed.effort, Some(level));
        }

        // Omitting it is absent, not a default level.
        let parsed: VerifyParams = serde_json::from_value(json!({ "claim": "c" })).unwrap();
        assert_eq!(parsed.effort, None);

        // An unknown level is refused, and the error names the alternatives so
        // the caller can retry without consulting documentation.
        let err =
            serde_json::from_value::<VerifyParams>(json!({ "claim": "c", "effort": "aggressive" }))
                .unwrap_err()
                .to_string();
        assert!(err.contains("aggressive"), "{err}");
        assert!(err.contains("low") && err.contains("xhigh"), "{err}");
    }

    /// 028 T015 + T021 / FR-007, FR-007a: the record carries the caller's
    /// **override** and nothing else.
    ///
    /// A configured level must still record `None`. That looks like a gap and
    /// is the point: the column exists to explain spend configuration cannot
    /// predict, and a configured level is predictable — it is in the startup
    /// routing table. Writing it here would also be a lie for any invocation
    /// spanning several call sites at different configured levels, which is
    /// exactly what a research run is.
    #[tokio::test]
    async fn the_record_carries_the_override_and_never_the_configured_level() {
        async fn effort_recorded(
            configured: Vec<(String, String)>,
            supplied: Option<crate::routing::Effort>,
        ) -> Option<String> {
            let mut client = MockModelClient::new();
            client
                .expect_complete()
                .returning(|_, _| Err(AppError::Refusal("declined".into())));
            let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
            let mut config = test_config();
            config.routing = crate::routing::RoutingTable::resolve(
                configured,
                &config.anthropic_model,
                crate::routing::DefaultVar::AnthropicModel,
            )
            .unwrap();
            let server = Parallax::with_capabilities(
                Arc::new(client),
                storage.clone(),
                Arc::new(SystemClock),
                &config,
                None,
                None,
                false,
            )
            .unwrap();
            let _ = server
                .verify_with_ct(
                    VerifyParams {
                        claim: "a claim".into(),
                        context: None,
                        effort: supplied,
                        passes: None,
                    },
                    tokio_util::sync::CancellationToken::new(),
                    None,
                )
                .await;
            storage.list_invocations().await.unwrap()[0].effort.clone()
        }

        // A caller override is recorded.
        assert_eq!(
            effort_recorded(vec![], Some(crate::routing::Effort::Max)).await,
            Some("max".into())
        );

        // Nothing supplied, nothing configured: no override.
        assert_eq!(effort_recorded(vec![], None).await, None);

        // Configured but not overridden: still None. The configured level is
        // recoverable from the startup table; the record answers a different
        // question.
        let configured = vec![("PARALLAX_EFFORT_VERIFY".to_string(), "high".to_string())];
        assert_eq!(effort_recorded(configured.clone(), None).await, None);

        // Overriding a configured level records the override, not the config.
        assert_eq!(
            effort_recorded(configured, Some(crate::routing::Effort::Low)).await,
            Some("low".into()),
        );
    }

    /// 028 T009 / FR-001, SC-001: the level a caller supplies reaches the
    /// **request body**, through the whole server.
    ///
    /// This is the assertion the feature nearly shipped without, and the gap
    /// was structural: the pool's per-effort clients were built against the
    /// hard-coded production endpoint, so a test could not observe them — and
    /// a `--lib` run was in fact opening TLS connections to the live API.
    /// `Config::anthropic_api_base` closes that; without it the record-level
    /// tests below pass whether the override reached the wire or nothing at
    /// all.
    #[tokio::test]
    async fn a_caller_supplied_effort_reaches_the_request_body() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let mock = MockServer::start().await;
        let seen = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let recorder = Arc::clone(&seen);
        Mock::given(method("POST"))
            .respond_with(move |req: &Request| {
                if let Ok(body) = req.body_json::<serde_json::Value>() {
                    #[allow(clippy::unwrap_used)]
                    recorder.lock().unwrap().push(body);
                }
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "content": [{ "type": "text", "text": "{\"verdict\":\"supported\",\"findings\":[]}" }],
                    "stop_reason": "end_turn",
                    "usage": { "input_tokens": 10, "output_tokens": 5 }
                }))
            })
            .mount(&mock)
            .await;

        let mut config = test_config();
        config.anthropic_api_base = mock.uri();
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let injected = Arc::new(crate::client::AnthropicClient::with_base_url(
            &config,
            &mock.uri(),
        ));
        let server = Parallax::with_capabilities(
            injected,
            storage,
            Arc::new(SystemClock),
            &config,
            None,
            None,
            false,
        )
        .unwrap();

        server
            .verify_with_ct(
                VerifyParams {
                    claim: "a claim".into(),
                    context: None,
                    effort: Some(crate::routing::Effort::Max),
                    passes: Some(1),
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await
            .unwrap();

        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2, "one pass and the claim form call");
        for body in &bodies {
            assert_eq!(
                body["output_config"]["effort"], "max",
                "the caller's level must reach the wire: {body}"
            );
            // The constrained-output contract survives beside it.
            assert_eq!(body["output_config"]["format"]["type"], "json_schema");
        }
    }

    /// 028 T012 / FR-004: concurrent invocations at different efforts each
    /// carry their own level, with no leakage between them.
    ///
    /// The pool hands out a shared `Arc` per `(model, effort)` pair, so if the
    /// effort lived on the client rather than being selected per call, two
    /// simultaneous calls at different levels would collide. Run together on a
    /// multi-thread runtime rather than sequentially, because sequential calls
    /// cannot exhibit the failure.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_invocations_do_not_leak_effort_between_each_other() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let mock = MockServer::start().await;
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let recorder = Arc::clone(&seen);
        Mock::given(method("POST"))
            .respond_with(move |req: &Request| {
                if let Ok(body) = req.body_json::<serde_json::Value>() {
                    let level = body["output_config"]["effort"]
                        .as_str()
                        .unwrap_or("<none>")
                        .to_string();
                    #[allow(clippy::unwrap_used)]
                    recorder.lock().unwrap().push(level);
                }
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "content": [{ "type": "text", "text": "{\"verdict\":\"supported\",\"findings\":[]}" }],
                    "stop_reason": "end_turn",
                    "usage": { "input_tokens": 10, "output_tokens": 5 }
                }))
            })
            .mount(&mock)
            .await;

        let mut config = test_config();
        config.anthropic_api_base = mock.uri();
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let injected = Arc::new(crate::client::AnthropicClient::with_base_url(
            &config,
            &mock.uri(),
        ));
        let server = Arc::new(
            Parallax::with_capabilities(
                injected,
                storage,
                Arc::new(SystemClock),
                &config,
                None,
                None,
                false,
            )
            .unwrap(),
        );

        let call = |level: Option<crate::routing::Effort>| {
            let server = Arc::clone(&server);
            async move {
                server
                    .verify_with_ct(
                        VerifyParams {
                            claim: "a claim".into(),
                            context: None,
                            effort: level,
                            passes: Some(1),
                        },
                        tokio_util::sync::CancellationToken::new(),
                        None,
                    )
                    .await
            }
        };

        let (a, b, c) = tokio::join!(
            call(Some(crate::routing::Effort::Low)),
            call(Some(crate::routing::Effort::Max)),
            call(None),
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();

        let mut levels = seen.lock().unwrap().clone();
        levels.sort();
        // Each call sends one pass and the claim form call.
        assert_eq!(
            levels,
            ["<none>", "<none>", "low", "low", "max", "max"],
            "each concurrent call must carry its own level, and the one that              supplied none must carry none"
        );
    }

    /// 028 T010 / FR-004: a per-call effort affects exactly the invocation
    /// carrying it. The next call reverts, with no state carried between them.
    #[tokio::test]
    async fn a_per_call_effort_does_not_persist_to_the_next_call() {
        let mut client = MockModelClient::new();
        client
            .expect_complete()
            .returning(|_, _| Err(AppError::Refusal("declined".into())));
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let config = test_config();
        let server = Parallax::with_capabilities(
            Arc::new(client),
            storage.clone(),
            Arc::new(SystemClock),
            &config,
            None,
            None,
            false,
        )
        .unwrap();

        for supplied in [Some(crate::routing::Effort::XHigh), None] {
            let _ = server
                .verify_with_ct(
                    VerifyParams {
                        claim: "a claim".into(),
                        context: None,
                        effort: supplied,
                        passes: None,
                    },
                    tokio_util::sync::CancellationToken::new(),
                    None,
                )
                .await;
        }

        let records = storage.list_invocations().await.unwrap();
        let efforts: Vec<Option<String>> = records.iter().map(|r| r.effort.clone()).collect();
        assert!(
            efforts.contains(&Some("xhigh".to_string())) && efforts.contains(&None),
            "one call overridden, the next not: {efforts:?}"
        );
    }

    /// 018 regression: a routed call site's record must name the model that
    /// actually served it.
    ///
    /// This is the assertion the feature shipped without. `client::pool` proved
    /// the pool hands out the right *client*, and `telemetry` proved cost sums
    /// correctly *given* a `ModelUsage` — nothing connected the two, so every
    /// single-model tool recorded `config.anthropic_model` while the call went
    /// to the routed client. Cost was therefore computed at the wrong model's
    /// rate. Before the fix this test fails with
    /// `claude-opus-4-8 != claude-sonnet-5`.
    #[tokio::test]
    async fn a_routed_call_site_records_the_model_that_served_it() {
        let mut client = MockModelClient::new();
        client
            .expect_complete()
            .returning(|_, _| Err(AppError::Refusal("declined".into())));
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());

        // Route `verify` away from the default; leave everything else alone.
        let mut config = test_config();
        config.routing = crate::routing::RoutingTable::resolve(
            vec![(
                "PARALLAX_MODEL_VERIFY".to_string(),
                "claude-sonnet-5".to_string(),
            )],
            &config.anthropic_model,
            crate::routing::DefaultVar::AnthropicModel,
        )
        .unwrap();

        let server = Parallax::with_capabilities(
            Arc::new(client),
            storage.clone(),
            Arc::new(SystemClock),
            &config,
            None,
            None,
            false,
        )
        .unwrap();

        let _ = server
            .verify_with_ct(
                VerifyParams {
                    claim: "a claim".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await;

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].tool, "verify");
        assert_eq!(
            records[0].model, "claude-sonnet-5",
            "the record must name the routed model, not the server-wide default"
        );

        // An unrouted call site in the same server still reports the default,
        // so the fix is per-site and not a blanket rewrite.
        let _ = server
            .unstick_with_ct(
                UnstickParams {
                    goal: "ship it".into(),
                    blocked: "stuck".into(),
                    tried: None,
                    effort: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await;
        let records = storage.list_invocations().await.unwrap();
        let unstick = records.iter().find(|r| r.tool == "unstick").unwrap();
        assert_eq!(unstick.model, "claude-opus-4-8");
    }

    #[tokio::test]
    async fn research_records_one_invocation_attributed_to_the_anthropic_model() {
        // Scope fails with a refusal — the cheapest full path through
        // run_recorded; the record carries the class and the model.
        let mut client = MockModelClient::new();
        client
            .expect_complete()
            .returning(|_, _| Err(AppError::Refusal("declined".into())));
        let mut search = crate::traits::search::MockSearchProvider::new();
        search.expect_search().times(0);
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let server = Parallax::with_capabilities(
            Arc::new(client),
            storage.clone(),
            Arc::new(SystemClock),
            &test_config(),
            None,
            Some(Arc::new(search)),
            false,
        )
        .unwrap();

        let Err(err) = server
            .research_with_ct(
                ResearchParams {
                    question: "q?".into(),
                    depth: None,
                    focus: None,
                    constraints: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await
        else {
            panic!("expected the refusal to surface")
        };
        assert!(err.message.starts_with("[refusal]"), "{}", err.message);

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].tool, "research");
        assert_eq!(records[0].model, "claude-opus-4-8");
        assert_eq!(records[0].outcome, Outcome::Refusal);
    }

    #[tokio::test]
    async fn with_an_embedder_the_memory_tools_join_the_catalog() {
        let mut embedder = crate::traits::embedder::MockEmbedder::new();
        embedder
            .expect_model_id()
            .return_const("voyage-4".to_string());
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let server = Parallax::with_embedder(
            Arc::new(MockModelClient::new()),
            storage,
            Arc::new(SystemClock),
            &test_config(),
            Some(Arc::new(embedder)),
            false,
        )
        .unwrap();
        assert_eq!(
            catalog(&server),
            [
                "check",
                "checkpoint_action",
                "checkpoint_batch",
                "checkpoint_turn",
                "decide",
                "diverge",
                "elicit",
                "forget",
                "recall",
                "save",
                "surface",
                "unstick",
                "verify"
            ]
        );
        let info = server.get_info();
        assert!(info.instructions.unwrap().contains("recall"));
    }

    /// A memory-enabled server over a mock embedder, with a mock model client
    /// expecting exactly `ensemble_calls` completions (a verifying save runs
    /// the k = 3 ensemble).
    async fn memory_server(ensemble_calls: usize) -> (Parallax, Arc<SqliteStorage>) {
        let mut embedder = crate::traits::embedder::MockEmbedder::new();
        embedder
            .expect_model_id()
            .return_const("voyage-4".to_string());
        embedder.expect_embed_document().returning(|_| {
            Ok(crate::traits::embedder::Embedding {
                vector: vec![1.0, 0.0],
                input_tokens: 9,
            })
        });
        embedder.expect_embed_query().returning(|_| {
            Ok(crate::traits::embedder::Embedding {
                vector: vec![1.0, 0.0],
                input_tokens: 4,
            })
        });
        let mut client = MockModelClient::new();
        client
            .expect_complete()
            .times(ensemble_calls)
            .returning(|_, _| {
                Ok(Completion {
                    value: json!({ "verdict": "supported", "findings": [] }),
                    input_tokens: 100,
                    output_tokens: 10,
                    reported_cost_micros: None,
                })
            });
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let server = Parallax::with_embedder(
            Arc::new(client),
            storage.clone(),
            Arc::new(SystemClock),
            &test_config(),
            Some(Arc::new(embedder)),
            false,
        )
        .unwrap();
        (server, storage)
    }

    /// `forget` records against the embedder's model (split from the test
    /// below, which outgrew the line limit; `forget` needs its own save).
    #[tokio::test]
    async fn forget_records_with_the_attributed_model() {
        let (server, storage) = memory_server(0).await;
        let ct = tokio_util::sync::CancellationToken::new;
        let saved = server
            .save_with_ct(
                SaveParams {
                    content: "first-hand lesson".into(),
                    kind: crate::memory::Kind::Lesson,
                    origin: "this session".into(),
                    external: false,
                    tags: None,
                    verify: None,
                },
                ct(),
                None,
            )
            .await
            .unwrap();
        server
            .forget_with_ct(
                ForgetParams {
                    id: saved.0.id.clone(),
                },
                ct(),
                None,
            )
            .await
            .unwrap();

        let records = storage.list_invocations().await.unwrap();
        let forget: Vec<_> = records.iter().filter(|r| r.tool == "forget").collect();
        assert_eq!(forget.len(), 1);
        assert_eq!(forget[0].model, "voyage-4");
        assert!(records.iter().all(|r| r.outcome == Outcome::Success));
    }

    #[tokio::test]
    async fn memory_tools_record_with_the_attributed_model() {
        let (server, storage) = memory_server(3).await;
        let ct = tokio_util::sync::CancellationToken::new;

        // Plain save: only the embedder ran — attributed to the voyage model.
        server
            .save_with_ct(
                SaveParams {
                    content: "first-hand lesson".into(),
                    kind: crate::memory::Kind::Lesson,
                    origin: "this session".into(),
                    external: false,
                    tags: None,
                    verify: None,
                },
                ct(),
                None,
            )
            .await
            .unwrap();

        // Verifying save: the ensemble dominates — attributed to the
        // anthropic model.
        server
            .save_with_ct(
                SaveParams {
                    content: "external claim".into(),
                    kind: crate::memory::Kind::Fact,
                    origin: "the web".into(),
                    external: true,
                    tags: None,
                    verify: Some(true),
                },
                ct(),
                None,
            )
            .await
            .unwrap();

        let recalled = server
            .recall_with_ct(
                RecallParams {
                    query: "lesson".into(),
                    kind: None,
                    limit: None,
                },
                ct(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(recalled.0.memories.len(), 2);

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 3);
        let model_for = |tool: &str| -> Vec<&str> {
            records
                .iter()
                .filter(|r| r.tool == tool)
                .map(|r| r.model.as_str())
                .collect()
        };
        // Both saves recorded; the verifying one carries the anthropic model.
        let mut save_models = model_for("save");
        save_models.sort_unstable();
        assert_eq!(save_models, ["claude-opus-4-8", "voyage-4"]);
        assert_eq!(model_for("recall"), ["voyage-4"]);
        // Every record succeeded.
        assert!(records.iter().all(|r| r.outcome == Outcome::Success));
    }

    #[tokio::test]
    async fn every_error_class_yields_a_distinct_message() {
        // The full class → message table (T023): each rendered error names its
        // class via the outcome prefix, and prefixes are pairwise distinct.
        let errors = [
            AppError::Refusal("x".into()),
            AppError::Truncation("x".into()),
            AppError::Timeout {
                what: "request",
                ms: 1,
            },
            AppError::RetriesExhausted {
                attempts: 2,
                last: "x".into(),
            },
            AppError::InvalidInput("x".into()),
            AppError::ValidationFailure("x".into()),
            AppError::Cancelled,
        ];
        let messages: Vec<String> = errors
            .iter()
            .map(|e| to_error_data(e).message.to_string())
            .collect();
        for (error, message) in errors.iter().zip(&messages) {
            assert!(
                message.starts_with(&format!("[{}]", error.outcome().as_str())),
                "{message}"
            );
        }
        let unique: std::collections::HashSet<&String> = messages.iter().collect();
        assert_eq!(unique.len(), messages.len());
    }

    #[tokio::test]
    async fn success_leaves_exactly_one_success_record_with_usage() {
        // Three passes and the claim form call.
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(4).returning(|_, schema| {
            let value = if schema["properties"].get("claim_form").is_some() {
                json!({ "claim_form": "testable", "reason": "r" })
            } else {
                json!({ "verdict": "supported", "findings": [] })
            };
            Ok(Completion {
                value,
                input_tokens: 100,
                output_tokens: 10,
                reported_cost_micros: None,
            })
        });
        let (server, storage) = server_with(mock).await;

        let out = server
            .verify_with_ct(
                VerifyParams {
                    claim: "c".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(out.0.passes, 3);

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, Outcome::Success);
        assert_eq!(records[0].input_tokens, 400);
        assert_eq!(records[0].output_tokens, 40);
        assert!(records[0].cost_usd > 0.0);
    }

    #[tokio::test]
    async fn failure_leaves_exactly_one_record_with_its_class() {
        let mut mock = MockModelClient::new();
        mock.expect_complete()
            .returning(|_, _| Err(AppError::Refusal("declined".into())));
        let (server, storage) = server_with(mock).await;

        let Err(err) = server
            .verify_with_ct(
                VerifyParams {
                    claim: "c".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await
        else {
            panic!("expected a refusal error")
        };
        assert!(err.message.starts_with("[refusal]"), "{}", err.message);

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, Outcome::Refusal);
    }

    #[tokio::test]
    async fn invalid_input_records_without_any_model_call() {
        let mut mock = MockModelClient::new();
        mock.expect_complete().times(0);
        let (server, storage) = server_with(mock).await;

        let Err(err) = server
            .verify_with_ct(
                VerifyParams {
                    claim: "   ".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await
        else {
            panic!("expected an invalid_input error")
        };
        assert!(err.message.starts_with("[invalid_input]"));

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, Outcome::InvalidInput);
    }

    /// First 3 passes hang for a minute (the invocation the client abandons);
    /// every later pass succeeds immediately.
    struct HangThenSucceed {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl crate::traits::client::ModelClient for HangThenSucceed {
        async fn complete(
            &self,
            _prompt: &str,
            _schema: &serde_json::Value,
        ) -> Result<Completion, AppError> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n < 3 {
                tokio::time::sleep(Duration::from_mins(1)).await;
                return Err(AppError::Cancelled);
            }
            Ok(Completion {
                value: json!({ "verdict": "supported", "findings": [] }),
                input_tokens: 1,
                output_tokens: 1,
                reported_cost_micros: None,
            })
        }
    }

    #[tokio::test]
    async fn abandoned_invocation_records_cancelled_and_server_stays_healthy() {
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let server = Parallax::new(
            Arc::new(HangThenSucceed {
                calls: std::sync::atomic::AtomicUsize::new(0),
            }),
            storage.clone(),
            Arc::new(SystemClock),
            &test_config(),
            false,
        )
        .unwrap();

        // Cancel the request mid-flight (MCP cancellation / client disconnect,
        // edge case 4) — the select arm records `cancelled` deterministically.
        let ct = tokio_util::sync::CancellationToken::new();
        let cancel = ct.clone();
        let (cancelled, ()) = tokio::join!(
            server.verify_with_ct(
                VerifyParams {
                    claim: "c".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                ct,
                None
            ),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                cancel.cancel();
            }
        );
        let Err(err) = cancelled else {
            panic!("expected the cancelled error")
        };
        assert!(err.message.starts_with("[cancelled]"), "{}", err.message);

        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].outcome, Outcome::Cancelled);

        // The server remains healthy for the next invocation.
        let out = server
            .verify_with_ct(
                VerifyParams {
                    claim: "again".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                tokio_util::sync::CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(out.0.verdict, crate::modes::verify::VerdictKind::Supported);
        let records = storage.list_invocations().await.unwrap();
        assert_eq!(records.len(), 2);
    }

    /// 058 review R4: a traced call whose future is dropped mid-flight is
    /// published from `RecordGuard`'s `Drop`, not `finish()`; its cancelled
    /// span still belongs to the caller's trace.
    #[tokio::test]
    async fn a_dropped_traced_call_exports_its_cancelled_span_under_the_caller() {
        let (spans, _, guard) = crate::observability::test_exporters();
        let storage = Arc::new(SqliteStorage::connect(":memory:").await.unwrap());
        let server = Parallax::new(
            Arc::new(HangThenSucceed {
                calls: std::sync::atomic::AtomicUsize::new(0),
            }),
            storage,
            Arc::new(SystemClock),
            &test_config(),
            false,
        )
        .unwrap();
        let trace_id = "77777777777777777777777777777777";
        let mut meta = rmcp::model::MetaObject::new();
        meta.0.insert(
            "traceparent".into(),
            json!(format!("00-{trace_id}-00f067aa0ba902b7-01")),
        );
        let caller = CallerTrace::from_meta(&meta);
        assert!(caller.is_some(), "the traceparent parses");

        // The token is never cancelled: the timeout drops the future, so the
        // guard is dropped unfinished.
        let dropped = tokio::time::timeout(
            Duration::from_millis(50),
            server.verify_with_ct(
                VerifyParams {
                    claim: "dropped".into(),
                    context: None,
                    effort: None,
                    passes: None,
                },
                tokio_util::sync::CancellationToken::new(),
                caller,
            ),
        )
        .await;
        assert!(dropped.is_err(), "the call must still be in flight");
        guard.flush();

        let exported = spans.get_finished_spans().unwrap();
        let found = exported
            .iter()
            .find(|s| s.span_context.trace_id().to_string() == trace_id);
        assert!(
            found.is_some(),
            "the dropped call's span is in the caller's trace"
        );
        let span = found.unwrap();
        assert_eq!(span.name, "parallax.verify");
        assert_eq!(span.parent_span_id.to_string(), "00f067aa0ba902b7");
        assert!(span
            .attributes
            .iter()
            .any(|kv| kv.key.as_str() == "parallax.outcome" && kv.value.as_str() == "cancelled"));
    }
}

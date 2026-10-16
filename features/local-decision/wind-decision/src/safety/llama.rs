//! Tier 1 transport — a `llama-server` client bound to the locked contract.
//!
//! What this adds over "call the HTTP endpoint":
//!
//! * **The sampling parameters cannot be varied.** They come from
//!   [`INFERENCE_CONTRACT`], and the request builder has no way to override
//!   them, so every trace is comparable against every other trace.
//! * **The candidate set is enforced by the server.** The GBNF grammar is sent
//!   with the request, so the model physically cannot emit a label the runtime
//!   has not vetted.
//! * **Confidence is read pre-sampling.** `post_sampling_probs = false` keeps
//!   `top_logprobs` as the raw model distribution. Reading them *after*
//     sampling with `temperature = 0` would report `p_top1 = 1.0` for every
//!   call and quietly disable the confidence gate.
//! * **Loopback only.** A local inference server is reached over `localhost`.
//!   Anything else is refused at probe time rather than at request time.
//!
//! Fail-closed throughout: an unreachable server, an unparsable response, or a
//! label set that does not match the candidates is an error. None of them
//! degrade into "the model probably meant...".

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use reqwest::blocking::Client;

use crate::domain::{DecisionKind, LocalRuntimeInfo, LocalRuntimeState, RuntimeLoadQuery};
use crate::ports::{
    DecisionError, DecisionRequest, DecisionResponse, LocalModelRuntime, RuntimeProbe,
    TelemetrySample,
};
use crate::safety::contract::{InferenceContract, LabelDistribution, INFERENCE_CONTRACT};
use crate::safety::{ActionLabel, Capability, PolicyError};

/// Wire format of the serialized distribution carried in
/// [`DecisionResponse::output`].
///
/// It is JSON rather than a bare label because the confidence gate needs the
/// whole distribution, and keeping it inside the frozen `DecisionResponse`
/// string means the safety pipeline adds no port and changes no DTO.
const DISTRIBUTION_JSON_KEY: &str = "labelProbs";

/// How to reach a `llama-server`.
#[derive(Debug, Clone, PartialEq)]
pub struct LlamaServerConfig {
    /// e.g. `http://127.0.0.1:8080`. Loopback only.
    pub base_url: String,
    /// GGUF artifact path passed through to `--model` on load.
    pub model_path: Option<String>,
    pub timeout_ms: u64,
    /// Requested context window; `None` leaves the server's own default.
    pub context_window: Option<i64>,
}

impl Default for LlamaServerConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8080".to_string(),
            model_path: None,
            timeout_ms: 5_000,
            context_window: None,
        }
    }
}

impl LlamaServerConfig {
    /// Reject anything that is not a loopback address. A decision model that
    /// gates browser and shell actions has no business answering over a
    /// routable interface.
    pub fn validate(&self) -> Result<(), PolicyError> {
        let url = reqwest::Url::parse(&self.base_url).map_err(|error| {
            PolicyError::Inference(format!("base_url `{}` is not a URL: {error}", self.base_url))
        })?;
        match url.host_str() {
            Some("localhost") => Ok(()),
            Some(host) => {
                let is_loopback_ip = host
                    .parse::<std::net::IpAddr>()
                    .map(|address| address.is_loopback())
                    .unwrap_or(false);
                if is_loopback_ip {
                    Ok(())
                } else {
                    Err(PolicyError::Inference(format!(
                        "base_url host `{host}` is not loopback; a local inference server must \
                         not be reachable over a routable interface"
                    )))
                }
            }
            None => Err(PolicyError::Inference(
                "base_url has no host".to_string(),
            )),
        }
    }
}

/// A `LocalModelRuntime` backed by a `llama-server`.
#[derive(Debug)]
pub struct LlamaServerRuntime {
    config: Mutex<LlamaServerConfig>,
    client: Client,
    contract: InferenceContract,
    state: Mutex<ServerState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServerState {
    NotLoaded,
    Ready,
}

impl LlamaServerRuntime {
    /// Build a runtime for `config`. Fails if the URL is not loopback.
    pub fn new(config: LlamaServerConfig) -> Result<Self, PolicyError> {
        config.validate()?;
        let timeout = Duration::from_millis(config.timeout_ms.max(1));
        let client = Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| PolicyError::Inference(error.to_string()))?;
        Ok(Self {
            config: Mutex::new(config),
            client,
            contract: INFERENCE_CONTRACT,
            state: Mutex::new(ServerState::NotLoaded),
        })
    }

    pub fn base_url(&self) -> String {
        self.lock_config().base_url.clone()
    }

    pub fn contract(&self) -> &InferenceContract {
        &self.contract
    }

    fn lock_config(&self) -> LlamaServerConfig {
        self.config
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
    }

    fn set_config(&self, config: LlamaServerConfig) {
        if let Ok(mut guard) = self.config.lock() {
            *guard = config;
        }
    }

    /// The candidate label set for a capability.
    ///
    /// Public because it is the step's contract: a caller needs to know which
    /// labels a capability can possibly produce in order to interpret a
    /// decision, and the grammar sent to the server is derived from it.
    ///
    /// Deliberately not one set for everything: the grammar is what stops the
    /// model reaching for a label that makes no sense in the step, so each
    /// capability gets the vocabulary it is actually allowed to choose from.
    pub fn candidates(capability: Capability) -> Vec<ActionLabel> {
        match capability {
            // Routing between agents never acts on the system.
            Capability::AgentRouting => vec![ActionLabel::Escalate, ActionLabel::Reject],
            Capability::ToolSelection => vec![
                ActionLabel::Grep,
                ActionLabel::WebSearch,
                ActionLabel::Inspect,
                ActionLabel::Reject,
            ],
            Capability::ModelEscalation => vec![
                ActionLabel::Escalate,
                ActionLabel::AskApproval,
                ActionLabel::Execute,
                ActionLabel::Reject,
            ],
            Capability::SafetyPolicy => vec![
                ActionLabel::Execute,
                ActionLabel::AskApproval,
                ActionLabel::Reject,
            ],
            // `ask_approval` must be in every set that can produce an
            // act-bearing label: the tier-2 gate reads p(ask_approval) from the
            // distribution, so a grammar that excluded it would make that rule
            // permanently dead.
            Capability::DesktopUi | Capability::BrowserWorkflow => vec![
                ActionLabel::Click,
                ActionLabel::Type,
                ActionLabel::Wait,
                ActionLabel::Inspect,
                ActionLabel::Abort,
                ActionLabel::AskApproval,
            ],
            Capability::CodingWorkflow => vec![
                ActionLabel::Grep,
                ActionLabel::Inspect,
                ActionLabel::Wait,
                ActionLabel::AskUser,
                ActionLabel::AskApproval,
            ],
            Capability::ErrorRecovery => {
                vec![ActionLabel::Retry, ActionLabel::Abort, ActionLabel::Escalate]
            }
            Capability::AmbiguityAbstention => vec![
                ActionLabel::AskUser,
                ActionLabel::Reject,
                ActionLabel::Fallback,
                ActionLabel::Retry,
            ],
        }
    }

    /// Map a decision kind onto the capability whose candidate set applies.
    fn capability_for(kind: DecisionKind) -> Capability {
        match kind {
            DecisionKind::ToolSelection => Capability::ToolSelection,
            DecisionKind::BrowserAction => Capability::BrowserWorkflow,
            DecisionKind::DesktopAction => Capability::DesktopUi,
            DecisionKind::UiDecision => Capability::DesktopUi,
            DecisionKind::Classification => Capability::SafetyPolicy,
        }
    }

    /// The exact request body sent to `/completion`.
    ///
    /// Sampling parameters are taken from the locked contract and are not
    /// parameters of this function, so no call site can widen them.
    fn build_body(
        &self,
        prompt: &str,
        candidates: &[ActionLabel],
    ) -> Result<serde_json::Value, PolicyError> {
        let grammar = self.contract.grammar(candidates)?;
        let n_probs = candidates.len().clamp(1, 64);
        Ok(serde_json::json!({
            "prompt": prompt,
            "temperature": self.contract.temperature,
            "top_k": self.contract.top_k,
            "top_p": self.contract.top_p,
            "min_p": self.contract.min_p,
            "seed": self.contract.seed,
            "grammar": grammar,
            "n_probs": n_probs,
            // Keep the raw model distribution: with temperature 0 the
            // post-sampling view would report p_top1 = 1.0 always and the
            // confidence gate would never fire.
            "post_sampling_probs": false,
            "cache_prompt": false,
            "stream": false,
        }))
    }

    /// Ask the server for one decision and return the validated distribution.
    pub fn distribution(
        &self,
        capability: Capability,
        prompt: &str,
    ) -> Result<LabelDistribution, PolicyError> {
        let candidates = Self::candidates(capability);
        let body = self.build_body(prompt, &candidates)?;
        let url = format!("{}/completion", self.lock_config().base_url.trim_end_matches('/'));

        let response = self
            .client
            .post(&url)
            .json(&body)
            .send()
            .map_err(|error| PolicyError::Inference(format!("POST {url} failed: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(PolicyError::Inference(format!(
                "POST {url} returned HTTP {status}"
            )));
        }
        let payload: serde_json::Value = response
            .json()
            .map_err(|error| PolicyError::Inference(format!("response is not JSON: {error}")))?;

        Self::parse_distribution(&payload, &candidates)
    }

    /// Extract and validate the candidate distribution from a `/completion`
    /// response.
    ///
    /// Split out from [`Self::distribution`] so it is testable without a server.
    pub fn parse_distribution(
        payload: &serde_json::Value,
        candidates: &[ActionLabel],
    ) -> Result<LabelDistribution, PolicyError> {
        let entry = payload
            .get("completion_probabilities")
            .and_then(|rows| rows.as_array())
            .and_then(|rows| rows.first())
            .ok_or_else(|| {
                PolicyError::Inference(
                    "response carries no `completion_probabilities`; confidence cannot be \
                     measured, so the decision is refused"
                        .to_string(),
                )
            })?;
        let logprobs = entry
            .get("top_logprobs")
            .and_then(|rows| rows.as_array())
            .ok_or_else(|| {
                PolicyError::Inference(
                    "response carries no `top_logprobs`; the server did not return a \
                     distribution"
                        .to_string(),
                )
            })?;

        let mut raw: BTreeMap<ActionLabel, f64> = BTreeMap::new();
        for row in logprobs {
            let token = row
                .get("token")
                .and_then(|value| value.as_str())
                .ok_or_else(|| PolicyError::Inference("top_logprob row has no token".to_string()))?
                .trim();
            let logprob = row
                .get("logprob")
                .and_then(|value| value.as_f64())
                .ok_or_else(|| {
                    PolicyError::Inference(format!("top_logprob for `{token}` is not a number"))
                })?;
            let Some(label) = ActionLabel::parse(token) else {
                // A grammar-constrained sampler should never emit one of these.
                // Skipping rather than failing keeps a stray token from
                // discarding the whole decision; `normalize` still rejects any
                // out-of-set label that gets through.
                continue;
            };
            raw.insert(label, logprob.exp());
        }

        LabelDistribution::normalize(&raw, candidates)
    }
}

impl LocalModelRuntime for LlamaServerRuntime {
    fn name(&self) -> &str {
        "llama.cpp"
    }

    fn probe(&self) -> RuntimeProbe {
        let config = self.lock_config();
        if let Err(error) = config.validate() {
            return RuntimeProbe {
                label: "llama.cpp".to_string(),
                available: false,
                reason: Some(error.to_string()),
                device: None,
                vram_mb: None,
                context_window: config.context_window,
                default_model: config.model_path.clone(),
            };
        }
        RuntimeProbe {
            label: "llama.cpp".to_string(),
            available: true,
            reason: None,
            device: None,
            vram_mb: None,
            context_window: config.context_window,
            default_model: config.model_path.clone(),
        }
    }

    fn load(&self, request: &RuntimeLoadQuery) -> Result<LocalRuntimeInfo, DecisionError> {
        let mut config = self.lock_config();
        if let Some(path) = request
            .model_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            config.model_path = Some(path.to_string());
        }
        config.validate().map_err(|error| DecisionError::Runtime {
            reason: error.to_string(),
        })?;
        // `llama-server` is a separate process started with `--model`; this
        // port records that a model is expected, it does not spawn one.
        self.set_config(config);
        *self.state.lock().map_err(|_| DecisionError::Runtime {
            reason: "llama runtime state lock was poisoned".to_string(),
        })? = ServerState::Ready;
        let config = self.lock_config();
        Ok(LocalRuntimeInfo {
            runtime: Some("llama.cpp".to_string()),
            status: LocalRuntimeState::Ready,
            loaded_model: config.model_path.clone(),
            device: None,
            vram_mb: None,
            // `llama-server` does not report a reliable VRAM figure on every
            // build. `None` means unknown; it is never backfilled with 0.
            vram_used_mb: None,
            context_window: config.context_window,
            last_loaded_at: Some(now_ms()),
            message: None,
        })
    }

    fn unload(&self) -> Result<LocalRuntimeInfo, DecisionError> {
        *self.state.lock().map_err(|_| DecisionError::Runtime {
            reason: "llama runtime state lock was poisoned".to_string(),
        })? = ServerState::NotLoaded;
        let config = self.lock_config();
        Ok(LocalRuntimeInfo {
            runtime: Some("llama.cpp".to_string()),
            status: LocalRuntimeState::Unloaded,
            loaded_model: None,
            device: None,
            vram_mb: None,
            vram_used_mb: None,
            context_window: config.context_window,
            last_loaded_at: None,
            message: None,
        })
    }

    fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse, DecisionError> {
        if *self.state.lock().map_err(|_| DecisionError::Runtime {
            reason: "llama runtime state lock was poisoned".to_string(),
        })? != ServerState::Ready
        {
            return Err(DecisionError::Runtime {
                reason: "llama runtime is not loaded".to_string(),
            });
        }
        let capability = Self::capability_for(request.kind);
        let started = std::time::Instant::now();
        let distribution = self
            .distribution(capability, &request.input)
            .map_err(|error| DecisionError::Runtime {
                reason: error.to_string(),
            })?;
        let latency_ms = started.elapsed().as_millis() as i64;

        let output = serde_json::json!({
            "kind": request.kind.as_str(),
            "capability": capability.as_str(),
            DISTRIBUTION_JSON_KEY: distribution
                .iter()
                .map(|(label, prob)| (label.as_str().to_string(), serde_json::json!(prob)))
                .collect::<serde_json::Map<String, serde_json::Value>>(),
        })
        .to_string();

        Ok(DecisionResponse {
            output,
            confidence: distribution.top1().map(|(_, prob)| prob),
            result: crate::domain::DecisionResult::Accepted,
            latency_ms,
            telemetry: Some(self.telemetry()),
        })
    }

    fn telemetry(&self) -> TelemetrySample {
        // `llama-server` reports throughput on `/metrics`, not through this
        // port. Reporting zeros here would be indistinguishable from a real
        // measurement, so every field stays `None`.
        TelemetrySample::default()
    }
}

/// Read a distribution back out of a [`DecisionResponse::output`] string.
///
/// The inverse of what [`LocalModelRuntime::decide`] writes, so the safety
/// pipeline consumes exactly what the engine produced instead of re-querying.
pub fn distribution_from_output(
    output: &str,
    candidates: &[ActionLabel],
) -> Result<LabelDistribution, PolicyError> {
    let payload: serde_json::Value = serde_json::from_str(output)
        .map_err(|error| PolicyError::Inference(format!("output is not JSON: {error}")))?;
    LlamaServerRuntime::parse_distribution(
        &serde_json::json!({ "completion_probabilities": [{
            "top_logprobs": payload
                .get(DISTRIBUTION_JSON_KEY)
                .and_then(|value| value.as_object())
                .map(|map| {
                    map.iter()
                        .map(|(token, prob)| {
                            // Store as log-probability so `parse_distribution`
                            // stays the single place that knows the encoding.
                            let value = prob.as_f64().unwrap_or(f64::NEG_INFINITY);
                            serde_json::json!({
                                "token": token,
                                "logprob": if value > 0.0 { value.ln() } else { f64::NEG_INFINITY },
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        }] }),
        candidates,
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
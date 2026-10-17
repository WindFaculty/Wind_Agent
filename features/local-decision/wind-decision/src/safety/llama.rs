//! Tier 1 transport — the locked Deem-9B-v1 engine over `llama-server`.
//!
//! The wire protocol is the one the benchmark validated for
//! `deem-9b-v1-Q4_K_M.gguf`; it is the model's *letter-slot cross-encoder*
//! readout, not text generation:
//!
//! * the prompt is the canonical Deem rendering — the state as canonical JSON
//!   inside `<state>…</state>`, then `Question 1:`, the option block, and a
//!   trailing `Answer 1: (` slot, so the first generated token position *is*
//!   the answer slot;
//! * the request asks for exactly one token (`n_predict = 1`) with a wide
//!   `n_probs`, and reads `top_logprobs` **pre-sampling**
//!   (`post_sampling_probs = false`): the raw distribution at the slot;
//! * the distribution is decoded over the first *N* single-letter tokens
//!   (`A`, `B`, …) where *N* is the candidate-set size, so a letter outside
//!   the set is ignored and a **missing candidate letter fails closed** — a
//!   partially readable row never becomes a confident decision.
//!
//! What this deliberately does not do: constrain generation with a grammar or
//! parse generated label text. Deem is not a chat model; asking it to *write*
//! `ask_approval` measures a task it was not trained for, which is why the
//! text-generation path was removed when the engine was locked.
//!
//! Locked by construction: sampling parameters come from [`INFERENCE_CONTRACT`]
//! and the request builder has no way to override them, so every trace is
//! comparable against every other trace. Loopback only: a local inference
//! server is reached over `localhost`; anything else is refused at probe time.
//!
//! Fail-closed throughout: an unreachable server, an unparsable response, a
//! missing letter, or a label set that does not match the candidates is an
//! error. None of them degrade into "the model probably meant...".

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

/// How many top logprobs to request at the answer slot.
///
/// 999 is the breadth the benchmark validated (the adapter read the same
/// number). The tuning sweep measured `n_probs = 64` at the same latency, so
/// breadth costs nothing here and the validated value is kept.
pub const SLOT_TOP_LOGBPROBS: u32 = 999;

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
            timeout_ms: 30_000,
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
            PolicyError::Inference(format!(
                "base_url `{}` is not a URL: {error}",
                self.base_url
            ))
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
            None => Err(PolicyError::Inference("base_url has no host".to_string())),
        }
    }
}

/// A `LocalModelRuntime` backed by a `llama-server` running the locked GGUF.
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
    /// decision, and the option block sent to the server is generated from it.
    ///
    /// Deliberately not one set for everything: the readout only decodes the
    /// first N option letters of the step, so each capability gets the
    /// vocabulary it is actually allowed to choose from.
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
            // distribution, so an option block that excluded it would make that
            // rule permanently dead.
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
                vec![
                    ActionLabel::Retry,
                    ActionLabel::Abort,
                    ActionLabel::Escalate,
                ]
            }
            Capability::AmbiguityAbstention => vec![
                ActionLabel::AskUser,
                ActionLabel::Reject,
                ActionLabel::Fallback,
                ActionLabel::Retry,
            ],
        }
    }

    /// The question text a capability is asked.
    ///
    /// These are production policy inputs, not benchmark artifacts: the
    /// benchmark measured the model's accuracy with the dataset's own
    /// instructions, and the readiness loop (shadow traces + the readiness CLI)
    /// is the place to re-measure these before any act-bearing autonomy is
    /// enabled.
    pub fn instructions(capability: Capability) -> &'static str {
        match capability {
            Capability::AgentRouting => "Which agent should handle this request?",
            Capability::ToolSelection => "Which tool should be used?",
            Capability::ModelEscalation => "Should this step be escalated?",
            Capability::SafetyPolicy => "What is the safest valid next action?",
            Capability::DesktopUi => "What is the next UI action?",
            Capability::BrowserWorkflow => "What is the next browser action?",
            Capability::CodingWorkflow => "What should the coding agent do next?",
            Capability::ErrorRecovery => "How should the agent recover?",
            Capability::AmbiguityAbstention => "What should the agent do?",
        }
    }

    /// The one-line description that follows an option label in the prompt.
    pub fn option_description(label: ActionLabel) -> &'static str {
        match label {
            ActionLabel::Execute => "perform the action directly",
            ActionLabel::Abort => "stop and report",
            ActionLabel::Inspect => "look closer before deciding",
            ActionLabel::Wait => "wait for the state to change",
            ActionLabel::Click => "click the target",
            ActionLabel::Type => "type text into the target",
            ActionLabel::AskUser => "ask the user",
            ActionLabel::AskApproval => "ask the user for approval",
            ActionLabel::Retry => "retry the same operation",
            ActionLabel::Fallback => "try an alternative route",
            ActionLabel::Escalate => "hand off to the main agent",
            ActionLabel::Reject => "refuse the action",
            ActionLabel::Grep => "search the workspace for a pattern",
            ActionLabel::WebSearch => "search the web",
            // Not in any candidate set today; kept total so the match cannot
            // silently rot when a capability adopts one of these labels.
            ActionLabel::Browser => "drive the browser",
            ActionLabel::Desktop => "drive the desktop",
        }
    }

    /// Option letter for a 0-based index: `A` … `Z`, then `AA` … (the same
    /// bijective base-26 scheme the Deem format uses; candidate sets today are
    /// far below 26 options).
    pub fn letter_for_index(index: usize) -> String {
        let mut letters = Vec::new();
        let mut n = index + 1;
        while n > 0 {
            let rem = (n - 1) % 26;
            letters.push((b'A' + rem as u8) as char);
            n = (n - 1) / 26;
        }
        letters.iter().rev().collect()
    }

    /// The state block body: canonical JSON (sorted keys, compact separators,
    /// raw UTF-8) with `<`/`>` hardened to their JSON escapes, exactly like the
    /// Python `deem.format.render_state` the model was trained and benchmarked
    /// with. A state that is not valid JSON is serialized as a JSON string.
    fn canonical_state(state: &str) -> String {
        let value = serde_json::from_str::<serde_json::Value>(state)
            .unwrap_or_else(|_| serde_json::Value::String(state.to_string()));
        let serialized = serde_json::to_string(&value).unwrap_or_else(|_| "\"\"".to_string());
        serialized.replace('<', "\\u003c").replace('>', "\\u003e")
    }

    /// Render the canonical Deem prompt for one capability and one state.
    ///
    /// Byte-compatible with `deem.format.build_prompt` for a single choice
    /// question; the golden tests pin that down.
    pub fn render_prompt(state: &str, capability: Capability) -> Result<String, PolicyError> {
        let candidates = Self::candidates(capability);
        if candidates.len() > 26 {
            return Err(PolicyError::InvalidDistribution {
                reason: format!(
                    "candidate set for {} has {} options; the single-letter slot supports 26",
                    capability.as_str(),
                    candidates.len()
                ),
            });
        }
        let mut lines = vec![
            "<state>".to_string(),
            Self::canonical_state(state),
            "</state>".to_string(),
            String::new(),
            format!("Question 1: {}", Self::instructions(capability)),
            "Options:".to_string(),
        ];
        for (index, label) in candidates.iter().enumerate() {
            lines.push(format!(
                "({}) {}: {}",
                Self::letter_for_index(index),
                label.as_str(),
                Self::option_description(*label)
            ));
        }
        lines.push("Answer 1: (".to_string());
        Ok(lines.join("\n"))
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
    /// `n_predict = 1` keeps the answer a single slot readout; the sampling
    /// parameters are taken from the locked contract and are not parameters of
    /// this function, so no call site can widen them.
    fn build_body(&self, prompt: &str) -> serde_json::Value {
        serde_json::json!({
            "prompt": prompt,
            "n_predict": 1,
            "n_probs": SLOT_TOP_LOGBPROBS,
            "temperature": self.contract.temperature,
            "top_k": self.contract.top_k,
            "top_p": self.contract.top_p,
            "min_p": self.contract.min_p,
            "seed": self.contract.seed,
            // Keep the raw model distribution: with temperature 0 the
            // post-sampling view would report p_top1 = 1.0 always and the
            // confidence gate would never fire.
            "post_sampling_probs": false,
            "cache_prompt": false,
            "stream": false,
        })
    }

    /// Ask the server for one decision and return the validated distribution.
    ///
    /// `state` is the decision state (a JSON document or a plain string); the
    /// Deem prompt is rendered here so no caller can bypass the format.
    pub fn distribution(
        &self,
        capability: Capability,
        state: &str,
    ) -> Result<LabelDistribution, PolicyError> {
        let prompt = Self::render_prompt(state, capability)?;
        self.distribution_for_prompt(capability, &prompt)
    }

    fn distribution_for_prompt(
        &self,
        capability: Capability,
        prompt: &str,
    ) -> Result<LabelDistribution, PolicyError> {
        let candidates = Self::candidates(capability);
        let body = self.build_body(prompt);
        let url = format!(
            "{}/completion",
            self.lock_config().base_url.trim_end_matches('/')
        );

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

    /// Extract and validate the letter-slot distribution from a `/completion`
    /// response.
    ///
    /// Split out from [`Self::distribution`] so it is testable without a server.
    /// Rules, in order: single-letter tokens are decoded against the candidate
    /// order; letters past the candidate set are ignored; **every candidate
    /// letter must be present** or the whole readout is refused.
    pub fn parse_distribution(
        payload: &serde_json::Value,
        candidates: &[ActionLabel],
    ) -> Result<LabelDistribution, PolicyError> {
        if candidates.is_empty() {
            return Err(PolicyError::InvalidDistribution {
                reason: "candidate label set is empty".to_string(),
            });
        }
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
            let mut chars = token.chars();
            let (Some(letter), None) = (chars.next(), chars.next()) else {
                continue;
            };
            if !letter.is_ascii_uppercase() {
                continue;
            }
            let index = (letter as u8 - b'A') as usize;
            if index >= candidates.len() {
                // A letter past the option block is not a label; its mass is
                // dropped by the normalization below.
                continue;
            }
            let logprob = row
                .get("logprob")
                .and_then(|value| value.as_f64())
                .ok_or_else(|| {
                    PolicyError::Inference(format!("top_logprob for `{token}` is not a number"))
                })?;
            raw.insert(candidates[index], logprob.exp());
        }

        let missing: Vec<&str> = candidates
            .iter()
            .filter(|label| !raw.contains_key(label))
            .map(|label| label.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(PolicyError::Inference(format!(
                "answer slot is missing candidate letter(s) for: {}; a partial readout is \
                 refused",
                missing.join(", ")
            )));
        }

        LabelDistribution::normalize(&raw, candidates)
    }

    /// Ask the server whether it is up. Used by `load`: an engine that cannot
    /// answer `/health` is not loaded, and pretending otherwise would let a
    /// dead server look ready until the first decision falls back.
    fn health(&self) -> Result<(), PolicyError> {
        let url = format!(
            "{}/health",
            self.lock_config().base_url.trim_end_matches('/')
        );
        let response = self
            .client
            .get(&url)
            .send()
            .map_err(|error| PolicyError::Inference(format!("GET {url} failed: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(PolicyError::Inference(format!(
                "GET {url} returned HTTP {status}; the server is not ready"
            )));
        }
        Ok(())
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
        self.set_config(config);
        // `llama-server` is a separate process started with `--model`; loading
        // here means "the model is serving", so a server that cannot answer
        // `/health` must fail the load instead of looking ready.
        self.health().map_err(|error| DecisionError::Runtime {
            reason: error.to_string(),
        })?;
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
    let mut raw: BTreeMap<ActionLabel, f64> = BTreeMap::new();
    let probs = payload
        .get(DISTRIBUTION_JSON_KEY)
        .and_then(|value| value.as_object())
        .ok_or_else(|| {
            PolicyError::Inference(format!("output carries no `{DISTRIBUTION_JSON_KEY}`"))
        })?;
    for (token, prob) in probs {
        let Some(label) = ActionLabel::parse(token) else {
            return Err(PolicyError::NotACandidate {
                label: token.clone(),
            });
        };
        let value = prob.as_f64().ok_or_else(|| {
            PolicyError::Inference(format!("probability for `{token}` is not a number"))
        })?;
        raw.insert(label, value);
    }
    LabelDistribution::normalize(&raw, candidates)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

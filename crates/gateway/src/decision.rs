//! Structured decision client with three backends behind one trait
//! (DES-G4-027, ADR-G4-003):
//!
//! - Ollama `POST {base}/v1/systemone` (local, no credentials)
//! - OpenRouter `POST https://openrouter.ai/api/alpha/decisions` (`Authorization: Bearer`)
//! - Gemini `POST https://generativelanguage.googleapis.com/v1beta/decisions` (`x-goog-api-key`)
//!
//! Base URLs are fixed for production and overridable only via explicit test
//! constructors. Keys and prompts are never logged.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Client;
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};
use windagent_gateway_api::DecisionBackend;
use windagent_redaction::{redact_secrets, register_secret};
use windagent_types::ProviderId;

use crate::credentials::CredentialSource;
use crate::ollama::{OLLAMA_DEFAULT_BASE_URL, OLLAMA_KEEP_ALIVE};
use crate::providers::is_secure_base_url;

pub const OPENROUTER_DECISIONS_URL: &str = "https://openrouter.ai/api/alpha/decisions";
pub const OPENROUTER_DEFAULT_DECISION_MODEL: &str = "perplexity/pplx-decider-v1.3:free";
pub const GEMINI_DECISIONS_URL: &str = "https://generativelanguage.googleapis.com/v1beta/decisions";
pub const GEMINI_DEFAULT_DECISION_MODEL: &str = "gemini-decision-1";

const MAX_ERROR_BODY_CHARS: usize = 300;

/// One structured question sent to a decision backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionQuestion {
    Choice {
        instructions: String,
        criteria: BTreeMap<String, String>,
    },
    Noul {
        instructions: String,
        true_description: Option<String>,
        false_description: Option<String>,
    },
    Score {
        instructions: String,
        criteria: Option<Vec<String>>,
    },
}

/// Request sent to a [`DecisionClient`].
#[derive(Debug, Clone)]
pub struct DecisionRequest {
    pub state: String,
    pub questions: BTreeMap<String, DecisionQuestion>,
    /// Optional base64-encoded PNG images.
    pub images: Vec<String>,
    pub deadline: Duration,
}

/// Canonical parsed answer for one question key.
#[derive(Debug, Clone, PartialEq)]
pub enum DecisionAnswer {
    Choice {
        choice: String,
        confidence: Option<f64>,
        probabilities: Option<BTreeMap<String, f64>>,
    },
    Noul {
        noul: f64,
    },
    Score {
        score: f64,
    },
    NotAnswered {
        reason: String,
    },
}

/// Canonical response returned by any [`DecisionClient`] backend.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionResult {
    pub answers: BTreeMap<String, DecisionAnswer>,
    pub latency_ms: u64,
}

/// Errors produced by a decision backend. Never includes raw keys or prompts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionError {
    MissingKey { backend: DecisionBackend },
    InvalidRequest(String),
    DeadlineExceeded,
    Http { status: u16, body: String },
    Network(String),
    InvalidResponse(String),
}

impl std::fmt::Display for DecisionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingKey { backend } => {
                write!(
                    formatter,
                    "missing credential for decision backend {backend:?}"
                )
            }
            Self::InvalidRequest(message) => {
                write!(formatter, "invalid decision request: {message}")
            }
            Self::DeadlineExceeded => write!(formatter, "decision deadline exceeded"),
            Self::Http { status, body } => {
                write!(formatter, "decision backend returned HTTP {status}: {body}")
            }
            Self::Network(message) => write!(formatter, "decision network error: {message}"),
            Self::InvalidResponse(message) => {
                write!(formatter, "invalid decision response: {message}")
            }
        }
    }
}

impl std::error::Error for DecisionError {}

pub type DecisionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DecisionResult, DecisionError>> + Send + 'a>>;

/// Single trait shared by all three decision backends and test mocks.
pub trait DecisionClient: Send + Sync {
    fn backend(&self) -> DecisionBackend;
    fn model(&self) -> &str;
    fn decide<'a>(&'a self, request: &'a DecisionRequest) -> DecisionFuture<'a>;
}

/// HTTP-backed decision client supporting Ollama, OpenRouter, and Gemini.
pub struct HttpDecisionClient {
    backend: DecisionBackend,
    model: String,
    endpoint_url: String,
    credentials: Option<Arc<dyn CredentialSource>>,
    client: Client,
    strict_choices: bool,
}

impl HttpDecisionClient {
    /// Local Ollama `POST {base}/v1/systemone` client. Never reads credentials.
    pub fn ollama(model: impl Into<String>, base_url: Option<&str>) -> Result<Self, DecisionError> {
        let base = base_url
            .unwrap_or(OLLAMA_DEFAULT_BASE_URL)
            .trim_end_matches('/');
        let endpoint_url = format!("{base}/v1/systemone");
        Self::build(DecisionBackend::Ollama, model.into(), endpoint_url, None)
    }

    /// OpenRouter `POST https://openrouter.ai/api/alpha/decisions` client.
    pub fn openrouter(
        model: impl Into<String>,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<Self, DecisionError> {
        Self::build(
            DecisionBackend::Openrouter,
            model.into(),
            OPENROUTER_DECISIONS_URL.to_string(),
            Some(credentials),
        )
    }

    /// Test-only OpenRouter client targeting a mock HTTP server URL.
    pub fn openrouter_with_url_for_tests(
        model: impl Into<String>,
        endpoint_url: impl Into<String>,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<Self, DecisionError> {
        Self::build(
            DecisionBackend::Openrouter,
            model.into(),
            endpoint_url.into(),
            Some(credentials),
        )
    }

    /// Gemini `POST https://generativelanguage.googleapis.com/v1beta/decisions` client.
    pub fn gemini(
        model: impl Into<String>,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<Self, DecisionError> {
        Self::build(
            DecisionBackend::Gemini,
            model.into(),
            GEMINI_DECISIONS_URL.to_string(),
            Some(credentials),
        )
    }

    /// Test-only Gemini client targeting a mock HTTP server URL.
    pub fn gemini_with_url_for_tests(
        model: impl Into<String>,
        endpoint_url: impl Into<String>,
        credentials: Arc<dyn CredentialSource>,
    ) -> Result<Self, DecisionError> {
        Self::build(
            DecisionBackend::Gemini,
            model.into(),
            endpoint_url.into(),
            Some(credentials),
        )
    }

    fn build(
        backend: DecisionBackend,
        model: String,
        endpoint_url: String,
        credentials: Option<Arc<dyn CredentialSource>>,
    ) -> Result<Self, DecisionError> {
        if model.trim().is_empty() {
            return Err(DecisionError::InvalidRequest(
                "decision model id must not be empty".to_string(),
            ));
        }
        if !is_secure_base_url(&endpoint_url) {
            return Err(DecisionError::InvalidRequest(
                "decision endpoint URL must be HTTPS or loopback".to_string(),
            ));
        }
        let client = Client::builder()
            .redirect(Policy::none())
            .build()
            .map_err(|error| DecisionError::Network(error.to_string()))?;
        Ok(Self {
            backend,
            model,
            endpoint_url,
            credentials,
            client,
            strict_choices: false,
        })
    }

    /// Bộ phán xét chỉ chấp nhận nhãn chính xác, không suy diễn từ mô tả.
    pub(crate) fn strict_choices(mut self, local_client: &Client) -> Self {
        self.client = local_client.clone();
        self.strict_choices = true;
        self
    }

    async fn execute(&self, request: &DecisionRequest) -> Result<DecisionResult, DecisionError> {
        let body = match self.backend {
            DecisionBackend::Ollama => build_ollama_body(
                &self.model,
                &request.state,
                &request.questions,
                &request.images,
            ),
            DecisionBackend::Openrouter => build_openrouter_body(
                &self.model,
                &request.state,
                &request.questions,
                &request.images,
            ),
            DecisionBackend::Gemini => build_gemini_body(
                &self.model,
                &request.state,
                &request.questions,
                &request.images,
            )?,
        };

        let mut builder = self.client.post(&self.endpoint_url).json(&body);
        match self.backend {
            DecisionBackend::Ollama => {}
            DecisionBackend::Openrouter => {
                let key = self.read_key("openrouter")?;
                builder = builder.bearer_auth(key.as_str());
                drop(key);
            }
            DecisionBackend::Gemini => {
                let key = self.read_key("gemini")?;
                builder = builder.header("x-goog-api-key", key.as_str());
                drop(key);
            }
        }

        let started = Instant::now();
        let fut = async {
            let response = builder
                .send()
                .await
                .map_err(|error| DecisionError::Network(error.to_string()))?;
            let status = response.status().as_u16();
            let text = response
                .text()
                .await
                .map_err(|error| DecisionError::Network(error.to_string()))?;
            Ok::<(u16, String), DecisionError>((status, text))
        };

        let (status, text) = tokio::time::timeout(request.deadline, fut)
            .await
            .map_err(|_| DecisionError::DeadlineExceeded)??;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if !(200..300).contains(&status) {
            let (clean, _) = redact_secrets(text.trim());
            let truncated: String = clean.chars().take(MAX_ERROR_BODY_CHARS).collect();
            return Err(DecisionError::Http {
                status,
                body: truncated,
            });
        }

        let payload: Value = serde_json::from_str(&text)
            .map_err(|error| DecisionError::InvalidResponse(error.to_string()))?;
        if self.strict_choices {
            if payload.get("error").is_some() {
                return Err(DecisionError::InvalidResponse("Ollama báo lỗi".into()));
            }
            for (key, question) in &request.questions {
                if let DecisionQuestion::Choice { criteria, .. } = question {
                    let raw = &payload["answers"][key];
                    let label = raw.as_str().or_else(|| raw["choice"].as_str());
                    if raw.get("error").is_some()
                        || raw.get("probabilities").is_some_and(|values| {
                            values.as_object().is_none_or(|map| {
                                !map.contains_key("block")
                                    || map.values().any(|p| {
                                        !p.as_f64().is_some_and(|p| (0.0..=1.0).contains(&p))
                                    })
                            })
                        })
                        || raw.get("type").is_some_and(|kind| kind != "choice")
                        || label.is_none_or(|label| !criteria.contains_key(label))
                    {
                        return Err(DecisionError::InvalidResponse(
                            "Nhãn phán quyết không hợp lệ".into(),
                        ));
                    }
                }
            }
        }
        let answers = parse_answers(payload.get("answers"), &request.questions);
        Ok(DecisionResult {
            answers,
            latency_ms,
        })
    }

    fn read_key(&self, provider: &str) -> Result<zeroize::Zeroizing<String>, DecisionError> {
        let Some(source) = &self.credentials else {
            return Err(DecisionError::MissingKey {
                backend: self.backend,
            });
        };
        let key = source
            .read(&ProviderId::from(provider))
            .map_err(|_| DecisionError::MissingKey {
                backend: self.backend,
            })?
            .ok_or(DecisionError::MissingKey {
                backend: self.backend,
            })?;
        register_secret(key.as_str());
        Ok(key)
    }
}

impl DecisionClient for HttpDecisionClient {
    fn backend(&self) -> DecisionBackend {
        self.backend
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn decide<'a>(&'a self, request: &'a DecisionRequest) -> DecisionFuture<'a> {
        Box::pin(self.execute(request))
    }
}

/// Builds the Ollama `/v1/systemone` request JSON body.
#[must_use]
pub fn build_ollama_body(
    model: &str,
    state: &str,
    questions: &BTreeMap<String, DecisionQuestion>,
    images: &[String],
) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("state".into(), json!(state));
    body.insert("questions".into(), map_standard_questions(questions));
    body.insert("keep_alive".into(), json!(OLLAMA_KEEP_ALIVE));
    if !images.is_empty() {
        body.insert("images".into(), json!(images));
    }
    Value::Object(body)
}

/// Builds the OpenRouter `/api/alpha/decisions` request JSON body.
#[must_use]
pub fn build_openrouter_body(
    model: &str,
    state: &str,
    questions: &BTreeMap<String, DecisionQuestion>,
    images: &[String],
) -> Value {
    let wire_state = if images.is_empty() {
        json!(state)
    } else {
        let mut blocks = vec![json!({ "type": "text", "text": state })];
        for b64 in images {
            blocks.push(json!({
                "type": "image_url",
                "image_url": { "url": format!("data:image/png;base64,{b64}") },
            }));
        }
        Value::Array(blocks)
    };
    json!({
        "model": model,
        "state": wire_state,
        "questions": map_standard_questions(questions),
    })
}

/// Builds the Gemini `/v1beta/decisions` request JSON body.
///
/// Gemini uses `input` (not `state`), and choice questions always take
/// `criteria` as a 2..=255 `{key: description}` map (never `options` or
/// `choices`).
pub fn build_gemini_body(
    model: &str,
    state: &str,
    questions: &BTreeMap<String, DecisionQuestion>,
    images: &[String],
) -> Result<Value, DecisionError> {
    let wire_input = if images.is_empty() {
        json!(state)
    } else {
        let mut blocks = vec![json!({ "type": "text", "text": state })];
        for b64 in images {
            blocks.push(json!({
                "type": "image",
                "data": b64,
                "mime_type": "image/png",
            }));
        }
        Value::Array(blocks)
    };
    Ok(json!({
        "model": model,
        "input": wire_input,
        "questions": map_gemini_questions(questions)?,
    }))
}

fn map_standard_questions(questions: &BTreeMap<String, DecisionQuestion>) -> Value {
    let mut out = Map::new();
    for (key, question) in questions {
        let encoded = match question {
            DecisionQuestion::Choice {
                instructions,
                criteria,
            } => json!({
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria,
            }),
            DecisionQuestion::Noul {
                instructions,
                true_description,
                false_description,
            } => {
                let mut item = Map::new();
                item.insert("type".into(), json!("noul"));
                item.insert("instructions".into(), json!(instructions));
                if true_description.is_some() || false_description.is_some() {
                    item.insert(
                        "criteria".into(),
                        json!({
                            "true": true_description.as_deref().unwrap_or(""),
                            "false": false_description.as_deref().unwrap_or(""),
                        }),
                    );
                }
                Value::Object(item)
            }
            DecisionQuestion::Score {
                instructions,
                criteria,
            } => {
                let mut item = Map::new();
                item.insert("type".into(), json!("score"));
                item.insert("instructions".into(), json!(instructions));
                if let Some(criteria) = criteria {
                    item.insert("criteria".into(), json!(criteria));
                }
                Value::Object(item)
            }
        };
        out.insert(key.clone(), encoded);
    }
    Value::Object(out)
}

fn map_gemini_questions(
    questions: &BTreeMap<String, DecisionQuestion>,
) -> Result<Value, DecisionError> {
    let mut out = Map::new();
    for (key, question) in questions {
        let encoded = match question {
            DecisionQuestion::Choice {
                instructions,
                criteria,
            } => {
                if !(2..=255).contains(&criteria.len()) {
                    return Err(DecisionError::InvalidRequest(format!(
                        "choice question {key} has {} criteria; Gemini requires 2..=255",
                        criteria.len()
                    )));
                }
                json!({
                    "type": "choice",
                    "instructions": instructions,
                    "criteria": criteria,
                })
            }
            DecisionQuestion::Noul {
                instructions,
                true_description,
                false_description,
            } => {
                let mut item = Map::new();
                item.insert("type".into(), json!("noul"));
                item.insert("instructions".into(), json!(instructions));
                if true_description.is_some() || false_description.is_some() {
                    item.insert(
                        "criteria".into(),
                        json!({
                            "true_description": true_description.as_deref().unwrap_or(""),
                            "false_description": false_description.as_deref().unwrap_or(""),
                        }),
                    );
                }
                Value::Object(item)
            }
            DecisionQuestion::Score {
                instructions,
                criteria,
            } => {
                let mut item = Map::new();
                item.insert("type".into(), json!("score"));
                item.insert("instructions".into(), json!(instructions));
                if let Some(criteria) = criteria {
                    item.insert("criteria".into(), json!(criteria));
                }
                Value::Object(item)
            }
        };
        out.insert(key.clone(), encoded);
    }
    Ok(Value::Object(out))
}

/// Maps a wire choice label back to its canonical criteria key, tolerating
/// case differences and `key: description` / `key — description` / description text.
#[must_use]
pub fn map_choice(raw_choice: &str, criteria: &BTreeMap<String, String>) -> Option<String> {
    if criteria.contains_key(raw_choice) {
        return Some(raw_choice.to_string());
    }
    let trimmed = raw_choice.trim();
    if criteria.contains_key(trimmed) {
        return Some(trimmed.to_string());
    }
    for key in criteria.keys() {
        if trimmed.eq_ignore_ascii_case(key) {
            return Some(key.clone());
        }
    }
    let lowered = trimmed.to_lowercase();
    for (key, description) in criteria {
        let key_lower = key.to_lowercase();
        let desc_lower = description.trim().to_lowercase();
        if lowered == format!("{key_lower}: {desc_lower}")
            || lowered == format!("{key_lower} — {desc_lower}")
            || lowered == format!("{key_lower} - {desc_lower}")
            || lowered.starts_with(&format!("{key_lower}: "))
            || lowered.starts_with(&format!("{key_lower} — "))
            || lowered.starts_with(&format!("{key_lower} - "))
        {
            return Some(key.clone());
        }
    }
    for (key, description) in criteria {
        let desc = description.trim();
        if !desc.is_empty() && trimmed.eq_ignore_ascii_case(desc) {
            return Some(key.clone());
        }
    }
    None
}

fn map_probabilities(
    raw: Option<&Value>,
    criteria: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, f64>> {
    let map = raw?.as_object()?;
    let mut out = BTreeMap::new();
    for (key, value) in map {
        let Some(prob) = value.as_f64().filter(|prob| prob.is_finite()) else {
            continue;
        };
        if let Some(mapped) = map_choice(key, criteria) {
            out.insert(mapped, prob);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Parses every requested question key into a canonical [`DecisionAnswer`].
#[must_use]
pub fn parse_answers(
    raw: Option<&Value>,
    questions: &BTreeMap<String, DecisionQuestion>,
) -> BTreeMap<String, DecisionAnswer> {
    let source = raw.and_then(Value::as_object);
    let mut out = BTreeMap::new();
    for (key, question) in questions {
        let answer = parse_one_answer(source.and_then(|map| map.get(key)), question);
        out.insert(key.clone(), answer);
    }
    out
}

fn parse_one_answer(raw: Option<&Value>, question: &DecisionQuestion) -> DecisionAnswer {
    let Some(raw) = raw.filter(|value| !value.is_null()) else {
        return DecisionAnswer::NotAnswered {
            reason: "missing answer".to_string(),
        };
    };
    let expected_type = match question {
        DecisionQuestion::Choice { .. } => "choice",
        DecisionQuestion::Noul { .. } => "noul",
        DecisionQuestion::Score { .. } => "score",
    };
    if let Some(obj) = raw.as_object() {
        if obj
            .get("refusal")
            .is_some_and(|refusal| !refusal.is_null() && refusal != &Value::Bool(false))
        {
            return DecisionAnswer::NotAnswered {
                reason: "refusal".to_string(),
            };
        }
        if let Some(kind) = obj.get("type").and_then(Value::as_str)
            && kind != expected_type
        {
            return DecisionAnswer::NotAnswered {
                reason: format!("unexpected type {kind}"),
            };
        }
    }

    match question {
        DecisionQuestion::Choice { criteria, .. } => {
            let raw_choice = raw
                .as_str()
                .or_else(|| raw.get("choice").and_then(Value::as_str));
            let Some(raw_choice) = raw_choice else {
                return DecisionAnswer::NotAnswered {
                    reason: "unexpected choice answer".to_string(),
                };
            };
            let Some(choice) = map_choice(raw_choice, criteria) else {
                return DecisionAnswer::NotAnswered {
                    reason: format!("unknown choice {raw_choice}"),
                };
            };
            let probabilities = map_probabilities(raw.get("probabilities"), criteria);
            let confidence = raw
                .get("confidence")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
                .or_else(|| {
                    probabilities
                        .as_ref()
                        .and_then(|probs| probs.get(&choice).copied())
                });
            DecisionAnswer::Choice {
                choice,
                confidence,
                probabilities,
            }
        }
        DecisionQuestion::Noul { .. } => {
            let value = raw
                .as_f64()
                .or_else(|| raw.get("noul").and_then(Value::as_f64))
                .filter(|value| value.is_finite());
            match value {
                Some(noul) => DecisionAnswer::Noul { noul },
                None => DecisionAnswer::NotAnswered {
                    reason: "unexpected noul answer".to_string(),
                },
            }
        }
        DecisionQuestion::Score { .. } => {
            let value = raw
                .as_f64()
                .or_else(|| raw.get("score").and_then(Value::as_f64))
                .filter(|value| value.is_finite());
            match value {
                Some(score) => DecisionAnswer::Score { score },
                None => DecisionAnswer::NotAnswered {
                    reason: "unexpected score answer".to_string(),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tier_criteria() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("light".to_string(), "Simple Q&A or greeting".to_string()),
            ("standard".to_string(), "Regular coding task".to_string()),
            ("strong".to_string(), "Complex architecture".to_string()),
        ])
    }

    #[test]
    fn maps_exact_case_prefixed_and_description_choices() {
        let criteria = tier_criteria();
        assert_eq!(
            map_choice("standard", &criteria).as_deref(),
            Some("standard")
        );
        assert_eq!(map_choice("STRONG", &criteria).as_deref(), Some("strong"));
        assert_eq!(
            map_choice("light: Simple Q&A or greeting", &criteria).as_deref(),
            Some("light")
        );
        assert_eq!(
            map_choice("Standard — Regular coding task", &criteria).as_deref(),
            Some("standard")
        );
        assert_eq!(
            map_choice("Complex architecture", &criteria).as_deref(),
            Some("strong")
        );
        assert_eq!(map_choice("unknown", &criteria), None);
    }

    #[test]
    fn gemini_body_uses_input_and_criteria_map_never_options() {
        let questions = BTreeMap::from([(
            "tier".to_string(),
            DecisionQuestion::Choice {
                instructions: "Pick tier".to_string(),
                criteria: tier_criteria(),
            },
        )]);
        let body = build_gemini_body("gemini-decision-1", "hello", &questions, &[]).unwrap();
        assert_eq!(body["model"], "gemini-decision-1");
        assert_eq!(body["input"], "hello");
        assert!(body.get("state").is_none());
        assert!(body["questions"]["tier"]["criteria"].is_object());
        assert!(body["questions"]["tier"].get("options").is_none());
        assert!(body["questions"]["tier"].get("choices").is_none());
    }
}

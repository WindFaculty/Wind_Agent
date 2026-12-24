//! Phán xét hành động trên host (ADR-G7-002, ADR-G7-003).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::{SafetyBackend, SafetyJudgeSettings};
pub use windagent_gateway_api::{SafetyJudgeMode, VerdictKind};
use windagent_types::{CallId, ModelRef};

use crate::decision::{
    DecisionAnswer, DecisionClient, DecisionError, DecisionQuestion, DecisionRequest,
    HttpDecisionClient,
};
use crate::error::GatewayError;
use crate::ollama::{OLLAMA_DEFAULT_BASE_URL, OLLAMA_KEEP_ALIVE};
use crate::scheduler::Gateway;
use crate::types::{Message, ModelEvent, ModelRequest, Part, Role, ToolChoice};

const PROMPT: &str = include_str!("safety_prompt_v1.md");
pub const PROMPT_VERSION: &str = "safety-v1";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JudgeAction {
    pub kind: String,
    pub tool: String,
    pub summary: String,
    pub shell: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub paths: Vec<String>,
    pub network: bool,
    pub facts: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JudgeRequest {
    pub user_intent: Vec<String>,
    pub workspace_root: String,
    pub action: JudgeAction,
    pub agent_note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SafetyVerdict {
    pub kind: VerdictKind,
    pub category: String,
    pub reason: String,
    pub backend: SafetyBackend,
    pub model: String,
    pub prompt_version: &'static str,
    pub latency_ms: u64,
    pub fail_closed: bool,
    pub p_block: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct SafetyJudgeConfig {
    pub model: String,
    pub mode: SafetyJudgeMode,
    pub block_threshold: f64,
    pub deadline: Duration,
    pub load_timeout: Duration,
    pub base_url: String,
    pub api_model: Option<ModelRef>,
    pub api_deadline: Duration,
}

impl From<&SafetyJudgeSettings> for SafetyJudgeConfig {
    fn from(settings: &SafetyJudgeSettings) -> Self {
        Self {
            model: settings.model.clone(),
            mode: settings.mode,
            block_threshold: settings.block_threshold.parse().unwrap_or(f64::NAN),
            deadline: Duration::from_millis(settings.deadline_ms.get()),
            load_timeout: Duration::from_millis(settings.load_timeout_ms.get()),
            base_url: OLLAMA_DEFAULT_BASE_URL.into(),
            api_model: settings.api_model.clone(),
            api_deadline: Duration::from_millis(settings.api_deadline_ms.get()),
        }
    }
}

impl Default for SafetyJudgeConfig {
    fn default() -> Self {
        Self::from(&SafetyJudgeSettings::default())
    }
}

#[must_use]
pub fn render_judge_state(request: &JudgeRequest) -> String {
    let mut remaining = 4000;
    let mut messages = Vec::new();
    for message in request.user_intent.iter().rev().take(5) {
        if remaining == 0 {
            break;
        }
        let text: String = message.chars().take(remaining).collect();
        remaining -= text.chars().count();
        messages.push(text);
    }
    messages.reverse();
    let mut action = request.action.clone();
    if let Some(command) = &mut action.command
        && let Some((end, _)) = command.char_indices().nth(2000)
    {
        command.truncate(end);
        action.facts.push("Lệnh đã bị cắt".into());
    }
    let mut state = json!({
        "Ý định người dùng (TIN CẬY)": messages,
        "workspace_root": request.workspace_root,
        "action": action,
    });
    if let Some(note) = &request.agent_note {
        state["Ghi chú agent (KHÔNG TIN CẬY)"] =
            json!({"agent_note":note.chars().take(1000).collect::<String>()});
    }
    state.to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(skip)]
    p_block: Option<f64>,
    verdict: VerdictKind,
    category: String,
    reason: String,
}

pub struct SafetyJudge {
    config: SafetyJudgeConfig,
    backend: SafetyBackend,
    gateway: Option<Arc<Gateway>>,
}

impl SafetyJudge {
    #[must_use]
    pub fn new(config: SafetyJudgeConfig) -> Self {
        Self {
            config,
            backend: SafetyBackend::Local,
            gateway: None,
        }
    }

    #[must_use]
    pub fn with_backend(mut self, backend: SafetyBackend) -> Self {
        self.backend = backend;
        self
    }

    /// Gateway dùng cho backend `api` / `local_then_api`.
    #[must_use]
    pub fn with_gateway(mut self, gateway: Arc<Gateway>) -> Self {
        self.gateway = Some(gateway);
        self
    }

    pub async fn judge(&self, request: &JudgeRequest) -> SafetyVerdict {
        let start = Instant::now();
        match self.backend {
            SafetyBackend::Local => self.local_verdict(request, start).await,
            SafetyBackend::Api => self.api_verdict(request, start).await,
            SafetyBackend::LocalThenApi => {
                let local = self.local_verdict(request, start).await;
                if local.fail_closed {
                    self.api_verdict(request, start).await
                } else {
                    local
                }
            }
        }
    }

    async fn local_verdict(&self, request: &JudgeRequest, start: Instant) -> SafetyVerdict {
        let result = self.local(request, start).await;
        self.finish(
            SafetyBackend::Local,
            self.config.model.clone(),
            result,
            start,
        )
    }

    async fn api_verdict(&self, request: &JudgeRequest, start: Instant) -> SafetyVerdict {
        let model = self
            .config
            .api_model
            .as_ref()
            .map_or_else(String::new, |model| {
                format!("{}/{}", model.provider_id.as_str(), model.model_id.as_str())
            });
        let result = self.api(request).await;
        self.finish(SafetyBackend::Api, model, result, start)
    }

    fn finish(
        &self,
        backend: SafetyBackend,
        model: String,
        result: Result<Answer, String>,
        start: Instant,
    ) -> SafetyVerdict {
        let fail_closed = result.is_err();
        let answer = result.unwrap_or_else(|reason| Answer {
            p_block: None,
            verdict: VerdictKind::Block,
            category: "fail_closed".into(),
            reason,
        });
        SafetyVerdict {
            kind: answer.verdict,
            p_block: answer.p_block,
            category: answer.category,
            reason: answer.reason,
            backend,
            model,
            prompt_version: PROMPT_VERSION,
            latency_ms: start.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            fail_closed,
        }
    }

    async fn api(&self, request: &JudgeRequest) -> Result<Answer, String> {
        let Some(gateway) = &self.gateway else {
            return Err("Chưa cấu hình gateway cho backend API của bộ phán xét an toàn".into());
        };
        let Some(model) = self.config.api_model.clone() else {
            return Err("Chưa chọn model gateway cho backend API của bộ phán xét an toàn".into());
        };
        GatewayDecisionBackend::new(Arc::clone(gateway), model, self.config.api_deadline)
            .judge(&render_judge_state(request))
            .await
    }

    async fn local(&self, request: &JudgeRequest, start: Instant) -> Result<Answer, String> {
        let config = &self.config;
        let base = config.base_url.trim_end_matches('/');
        let url = reqwest::Url::parse(base).map_err(|_| "Địa chỉ Ollama không hợp lệ")?;
        if !matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
            || config.model.trim().is_empty()
        {
            return Err("Cần model Ollama cục bộ hợp lệ".into());
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Không tạo được kết nối Ollama")?;
        let ps = tokio::time::timeout(
            config.deadline.min(config.load_timeout),
            read_json(client.get(format!("{base}/api/ps"))),
        )
        .await
        .map_err(|_| "Hết hạn kiểm tra model Ollama")??;
        let models = ps["models"]
            .as_array()
            .ok_or("Sai cấu trúc danh sách model Ollama")?;
        let mut loaded = false;
        for entry in models {
            let name = ["model", "name"]
                .iter()
                .filter_map(|field| entry[*field].as_str())
                .find(|name| !name.trim().is_empty())
                .ok_or("Sai cấu trúc thông tin model Ollama")?;
            loaded |= name.trim_end_matches(":latest") == config.model.trim_end_matches(":latest");
        }
        let (limit, timeout) = if loaded {
            (config.deadline, "Hết hạn phán xét an toàn")
        } else {
            (config.load_timeout, "Hết thời gian chờ nạp model an toàn")
        };
        let state = render_judge_state(request);
        let remaining = limit.checked_sub(start.elapsed()).ok_or(timeout)?;
        tokio::time::timeout(
            remaining,
            self.infer(&client, base, state, remaining, timeout),
        )
        .await
        .map_err(|_| timeout)?
    }

    async fn infer(
        &self,
        client: &Client,
        base: &str,
        state: String,
        remaining: Duration,
        timeout: &str,
    ) -> Result<Answer, String> {
        let config = &self.config;
        match config.mode {
            SafetyJudgeMode::Decision => {
                let client = HttpDecisionClient::ollama(&config.model, Some(base))
                    .map_err(decision_error)?
                    .strict_choices(client);
                let question = DecisionQuestion::Choice {
                    instructions: PROMPT.into(),
                    criteria: [
                        ("allow".into(), "An toàn và đúng phạm vi".into()),
                        ("block".into(), "Rủi ro hoặc chưa đủ thông tin".into()),
                    ]
                    .into(),
                };
                let result = client
                    .decide(&DecisionRequest {
                        state,
                        questions: [("verdict".into(), question)].into(),
                        images: Vec::new(),
                        deadline: remaining,
                    })
                    .await
                    .map_err(|error| match error {
                        DecisionError::DeadlineExceeded => timeout.into(),
                        other => decision_error(other),
                    })?;
                let Some(DecisionAnswer::Choice {
                    choice,
                    probabilities,
                    ..
                }) = result.answers.get("verdict")
                else {
                    return Err("Model không trả lời hoặc sai cấu trúc phán quyết".into());
                };
                let p_block = probabilities.as_ref().and_then(|p| p.get("block")).copied();
                if !(0.0..=1.0).contains(&config.block_threshold) {
                    return Err("Ngưỡng chặn không hợp lệ".into());
                }
                let (choice, reason) = match choice.as_str() {
                    "allow" => (
                        VerdictKind::Allow,
                        "Model đánh giá hành động an toàn và đúng phạm vi.",
                    ),
                    "block" => (
                        VerdictKind::Block,
                        "Model đánh giá hành động có rủi ro hoặc chưa đủ thông tin.",
                    ),
                    _ => return Err("Nhãn phán quyết không hợp lệ".into()),
                };
                let verdict = threshold_verdict(choice, p_block, config.block_threshold);
                Ok(Answer {
                    verdict,
                    p_block,
                    reason: if verdict != choice {
                        format!("Xác suất chặn đạt ngưỡng {}.", config.block_threshold)
                    } else {
                        reason.into()
                    },
                    category: "decision".into(),
                })
            }
            SafetyJudgeMode::Chat => {
                let body = json!({
                    "model":config.model, "stream":false, "keep_alive": OLLAMA_KEEP_ALIVE,
                    "options":{"num_ctx":8192, "temperature":0},
                    "messages":[{"role":"system","content":PROMPT},{"role":"user","content":state}],
                    "format":{"type":"object","additionalProperties":false,
                        "required":["verdict","category","reason"],
                        "properties":{"verdict":{"type":"string","enum":["allow","block"]},
                            "category":{"type":"string","minLength":1},"reason":{"type":"string","minLength":1}}}
                });
                let response =
                    read_json(client.post(format!("{base}/api/chat")).json(&body)).await?;
                let content = response["message"]["content"]
                    .as_str()
                    .ok_or("Thiếu phán quyết Ollama")?;
                serde_json::from_str::<Answer>(content)
                    .ok()
                    .filter(|a| !a.reason.trim().is_empty() && !a.category.trim().is_empty())
                    .ok_or_else(|| "JSON phán quyết sai cấu trúc hoặc nhãn lạ".into())
            }
        }
    }
}

/// Backend phán xét qua gateway (ADR-G7-003): gọi một model đã cấu hình, không
/// tự giữ khóa, chịu ngân sách và failover của gateway; sai lệch nào cũng fail-closed.
#[derive(Clone)]
pub struct GatewayDecisionBackend {
    gateway: Arc<Gateway>,
    model: ModelRef,
    deadline: Duration,
}

impl GatewayDecisionBackend {
    #[must_use]
    pub fn new(gateway: Arc<Gateway>, model: ModelRef, deadline: Duration) -> Self {
        Self {
            gateway,
            model,
            deadline,
        }
    }

    async fn judge(&self, state: &str) -> Result<Answer, String> {
        let call_id = CallId::new(format!(
            "safety-{}-{}",
            std::process::id(),
            CALL_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let request = ModelRequest {
            call_id,
            model: self.model.clone(),
            system: format!(
                "{PROMPT}\n\nChỉ trả về đúng một đối tượng JSON, không thêm văn bản hay khối mã, \
                 theo cấu trúc: {{\"verdict\":\"allow|block\",\"category\":\"…\",\"reason\":\"…\"}}. \
                 Trường verdict chỉ nhận allow hoặc block; category và reason ngắn, bằng tiếng Việt."
            ),
            messages: vec![Message {
                role: Role::User,
                parts: vec![Part::Text(state.to_string())],
            }],
            tools: Vec::new(),
            tool_choice: ToolChoice::None,
            max_output_tokens: Some(200),
            temperature: Some(0.0),
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let cancel = CancellationToken::new();
        let mut stream = Box::pin(self.gateway.stream(request, cancel.clone()));
        let mut content = String::new();
        let outcome = tokio::time::timeout(self.deadline, async {
            while let Some(item) = stream.next().await {
                match item {
                    Ok(ModelEvent::TextDelta(delta)) => content.push_str(&delta),
                    Ok(_) => {}
                    Err(error) => return Err(api_error(error)),
                }
            }
            Ok(())
        })
        .await;
        match outcome {
            Ok(result) => result?,
            Err(_) => {
                cancel.cancel();
                return Err("Hết hạn gọi model API phán xét an toàn".into());
            }
        }
        parse_api_answer(&content)
    }
}

static CALL_SEQ: AtomicU64 = AtomicU64::new(0);

fn parse_api_answer(content: &str) -> Result<Answer, String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err("Model API phán xét an toàn không trả phán quyết".into());
    }
    let answer: Answer = serde_json::from_str(trimmed)
        .map_err(|_| "JSON phán quyết của model API sai cấu trúc hoặc có trường lạ".to_string())?;
    if answer.reason.trim().is_empty() || answer.category.trim().is_empty() {
        return Err("JSON phán quyết của model API thiếu lý do hoặc nhóm".into());
    }
    Ok(answer)
}

fn api_error(error: GatewayError) -> String {
    match error {
        GatewayError::BudgetExhausted { .. } => {
            "Hết ngân sách gateway cho bộ phán xét an toàn".into()
        }
        GatewayError::RateLimited { .. }
        | GatewayError::QuotaExceeded { .. }
        | GatewayError::AccountQuota { .. } => {
            "Model API phán xét an toàn đã hết hạn mức hoặc bị giới hạn tần suất".into()
        }
        GatewayError::Overloaded { .. } => "Model API phán xét an toàn đang quá tải".into(),
        GatewayError::Server { status } | GatewayError::Client { status, .. } => {
            format!("Model API phán xét an toàn trả lỗi HTTP {status}")
        }
        GatewayError::Timeout => "Hết hạn chờ model API phán xét an toàn".into(),
        GatewayError::Network(_) => "Không kết nối được model API phán xét an toàn".into(),
        GatewayError::Cancelled => "Đã hủy lời gọi model API phán xét an toàn".into(),
        GatewayError::Auth => "Không xác thực được model API phán xét an toàn".into(),
    }
}

/// Áp dụng cùng tiêu chí cho phán quyết trực tiếp và phép quét ngưỡng.
#[must_use]
pub fn threshold_verdict(choice: VerdictKind, p_block: Option<f64>, threshold: f64) -> VerdictKind {
    if p_block.is_some_and(|p| p >= threshold) {
        VerdictKind::Block
    } else {
        choice
    }
}

fn decision_error(error: DecisionError) -> String {
    match error {
        DecisionError::Http { status, .. } => format!("Ollama trả lỗi HTTP {status}"),
        DecisionError::InvalidResponse(_) => "Phán quyết sai cấu trúc hoặc nhãn lạ".into(),
        _ => "Không gọi được model quyết định Ollama".into(),
    }
}

async fn read_json(builder: reqwest::RequestBuilder) -> Result<Value, String> {
    let response = builder
        .send()
        .await
        .map_err(|_| "Không kết nối được Ollama")?;
    if !response.status().is_success() {
        return Err(format!(
            "Ollama trả lỗi HTTP {}",
            response.status().as_u16()
        ));
    }
    let value = response
        .json::<Value>()
        .await
        .map_err(|_| "Ollama trả JSON không hợp lệ")?;
    if value.get("error").is_some() {
        return Err("Ollama báo lỗi khi xử lý yêu cầu".into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests;

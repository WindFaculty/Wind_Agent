use crate::win32::{CancellationToken, CredentialStore};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
use windagent_protocol::{ErrorCode, RuntimeEvent, TokenUsage};
use windagent_redaction::redact_with_known;
use windagent_types::Profile;

#[derive(Debug, Clone, Copy)]
pub struct ModelBudget {
    pub max_tokens: u32,
    pub max_retries: u32,
    pub base_backoff_ms: u64,
}

impl Default for ModelBudget {
    fn default() -> Self {
        Self {
            max_tokens: 4096,
            max_retries: 2,
            base_backoff_ms: 25,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub task_id: String,
    pub turn_id: String,
    pub provider: String,
    pub prompt: String,
}

#[derive(Debug, Clone)]
pub struct StreamChunk {
    pub delta_text: String,
    pub tokens: u32,
}

#[derive(Debug)]
pub enum ProviderError {
    Transient(String),
    Fatal(ErrorCode, String),
    Cancelled,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait ModelProvider: Send + Sync {
    fn stream_completion<'a>(
        &'a self,
        request: &'a ModelRequest,
        credential: Option<&'a str>,
        cancel: CancellationToken,
        on_chunk: &'a mut (dyn FnMut(StreamChunk) + Send),
    ) -> BoxFuture<'a, Result<TokenUsage, ProviderError>>;
}

pub struct ModelGateway {
    profile: Profile,
    credentials: Arc<dyn CredentialStore>,
    provider: Arc<dyn ModelProvider>,
    budget: ModelBudget,
}

impl ModelGateway {
    pub fn new(
        profile: Profile,
        credentials: Arc<dyn CredentialStore>,
        provider: Arc<dyn ModelProvider>,
        budget: ModelBudget,
    ) -> Self {
        Self {
            profile,
            credentials,
            provider,
            budget,
        }
    }

    pub async fn execute_prompt(
        &self,
        request: &ModelRequest,
        cancel: CancellationToken,
        mut emit: impl FnMut(RuntimeEvent) + Send,
    ) -> Result<TokenUsage, ErrorCode> {
        if cancel.is_cancelled() {
            return Err(ErrorCode::ProbeDisconnected);
        }

        let secret = self
            .credentials
            .get_secret(self.profile, &request.provider)?;
        let known_secrets: Vec<&str> = secret.as_deref().into_iter().collect();

        let mut attempt = 0u32;
        loop {
            if cancel.is_cancelled() {
                return Err(ErrorCode::ProbeDisconnected);
            }

            let mut accumulated_tokens = 0u32;
            let mut chunk_index = 0u32;
            let mut budget_exceeded = false;
            let mut buffered_events = Vec::new();

            let mut on_chunk = |chunk: StreamChunk| {
                accumulated_tokens = accumulated_tokens.saturating_add(chunk.tokens);
                if accumulated_tokens > self.budget.max_tokens {
                    budget_exceeded = true;
                    return;
                }
                let (clean_text, _) = redact_with_known(&chunk.delta_text, &known_secrets);
                buffered_events.push(RuntimeEvent::ModelStreamChunk {
                    task_id: request.task_id.clone(),
                    turn_id: request.turn_id.clone(),
                    chunk_index,
                    delta_text: clean_text,
                    usage: None,
                    is_final: false,
                });
                chunk_index += 1;
            };

            let result = self
                .provider
                .stream_completion(request, secret.as_deref(), cancel.clone(), &mut on_chunk)
                .await;

            for evt in buffered_events {
                emit(evt);
            }

            if budget_exceeded {
                return Err(ErrorCode::BudgetExceeded);
            }

            match result {
                Ok(usage) => {
                    if usage.total_tokens > self.budget.max_tokens {
                        return Err(ErrorCode::BudgetExceeded);
                    }
                    emit(RuntimeEvent::ModelStreamChunk {
                        task_id: request.task_id.clone(),
                        turn_id: request.turn_id.clone(),
                        chunk_index,
                        delta_text: String::new(),
                        usage: Some(usage.clone()),
                        is_final: true,
                    });
                    return Ok(usage);
                }
                Err(ProviderError::Cancelled) => return Err(ErrorCode::ProbeDisconnected),
                Err(ProviderError::Fatal(code, _)) => return Err(code),
                Err(ProviderError::Transient(_)) => {
                    if attempt >= self.budget.max_retries {
                        return Err(ErrorCode::BudgetExceeded);
                    }
                    let delay_ms = self
                        .budget
                        .base_backoff_ms
                        .saturating_mul(1u64.checked_shl(attempt.min(10)).unwrap_or(1024));
                    attempt += 1;
                    tokio::select! {
                        () = cancel.cancelled() => return Err(ErrorCode::ProbeDisconnected),
                        () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                }
            }
        }
    }
}

pub struct LocalDeterministicProvider;

impl ModelProvider for LocalDeterministicProvider {
    fn stream_completion<'a>(
        &'a self,
        request: &'a ModelRequest,
        _credential: Option<&'a str>,
        cancel: CancellationToken,
        on_chunk: &'a mut (dyn FnMut(StreamChunk) + Send),
    ) -> BoxFuture<'a, Result<TokenUsage, ProviderError>> {
        Box::pin(async move {
            #[cfg(feature = "g2-test-directives")]
            if let Some(duration_ms) = parse_slow_ms(&request.prompt) {
                let step_ms = 25u64;
                let steps = (duration_ms / step_ms).max(1);
                for idx in 0..steps {
                    if cancel.is_cancelled() {
                        return Err(ProviderError::Cancelled);
                    }
                    on_chunk(StreamChunk {
                        delta_text: format!("step {}/{} ", idx + 1, steps),
                        tokens: 4,
                    });
                    tokio::select! {
                        () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                        () = tokio::time::sleep(Duration::from_millis(step_ms)) => {}
                    }
                }
                let completion = (steps as u32) * 4;
                return Ok(TokenUsage {
                    prompt_tokens: 12,
                    completion_tokens: completion,
                    total_tokens: 12 + completion,
                });
            }

            let summary = format!(
                "[local-deterministic] Goal accepted: {}",
                request.prompt.trim()
            );
            on_chunk(StreamChunk {
                delta_text: summary,
                tokens: 16,
            });
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            on_chunk(StreamChunk {
                delta_text: "\nCompleted via offline model adapter.".to_string(),
                tokens: 8,
            });
            Ok(TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 24,
                total_tokens: 34,
            })
        })
    }
}

#[cfg(feature = "g2-test-directives")]
fn parse_slow_ms(prompt: &str) -> Option<u64> {
    if let Some(idx) = prompt.find("[simulate:slow:") {
        let rest = &prompt[idx + "[simulate:slow:".len()..];
        if let Some(end) = rest.find(']')
            && let Ok(ms) = rest[..end].trim().parse::<u64>()
        {
            return Some(ms.clamp(25, 30_000));
        }
    }
    if prompt.contains("[simulate:slow]") {
        return Some(5_000);
    }
    None
}

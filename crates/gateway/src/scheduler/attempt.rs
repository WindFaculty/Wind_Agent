//! Má»™t láº§n thá»­ á»©ng viÃªn: vÃ²ng attempt theo protocol, retry vÃ  helper lá»—i protocol.

use super::candidates::*;
use super::health::*;
use super::usage::*;
use super::*;

impl Inner {
    /// One candidate's bounded attempts across the provider's supported
    /// protocols (learned/model-declared protocol first, then provider
    /// protocols; falls back on 404/405/501/unsupported before the first byte).
    /// The breaker is updated per attempt.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn attempts(
        &self,
        candidate: &Candidate,
        req: &ModelRequest,
        opencode_session: Option<&str>,
        context: &mut CallContext<'_>,
        mut probe: bool,
        fail_fast: bool,
        active_protocol: &mut Option<Protocol>,
    ) -> Result<(), GatewayError> {
        let resolved = &candidate.resolved;
        // The adapters send `request.model`; a failover or downgrade
        // candidate must be asked for its own model id, not the requested one.
        let rerouted;
        let req = if req.model == candidate.reference {
            req
        } else {
            let mut cloned = req.clone();
            cloned.model = candidate.reference.clone();
            rerouted = cloned;
            &rerouted
        };
        let client = self
            .client_for(&resolved.provider)
            .map_err(|error| self.release_probe_on_early_error(candidate, probe, error))?;
        let cancel = context.cancel;
        let protocols = self.protocol_order(candidate);
        let mut attempt_req = req.clone();
        attempt_req.model = candidate.reference.clone();
        let mut protocol_index = 0usize;
        let max_attempts = if probe || fail_fast {
            1
        } else {
            self.max_attempts
        };
        let timeouts = StreamTimeouts {
            first_byte: self.first_byte_timeout,
            idle: self.idle_timeout,
            legacy_split: !self.first_byte_configured,
        };
        let mut attempt = 0u32;
        loop {
            let current_protocol = protocols[protocol_index];
            *active_protocol = Some(current_protocol);
            let attempt_started_ms = unix_ms();
            attempt += 1;
            DiagnosticCounters::bump(&self.counters.attempts_total);
            let via_codex = resolved.provider.id.as_str() == CODEX_PROVIDER_ID;
            let key = if via_codex || resolved.provider.auth == AuthKind::None {
                Zeroizing::new(String::new())
            } else {
                self.credentials
                    .read(&resolved.provider.id)
                    .map_err(|error| self.release_probe_on_early_error(candidate, probe, error))?
                    .ok_or_else(|| {
                        self.release_probe_on_early_error(candidate, probe, GatewayError::Auth)
                    })?
            };
            register_secret(key.as_str());
            let mut emit = |event: ModelEvent| {
                if context.first_byte_ms.is_none() {
                    context.first_byte_ms = Some(elapsed_ms(context.started.elapsed()));
                }
                if context.rate_limit_sample.as_ref().is_none_or(|(p, m, _)| {
                    p != &candidate.reference.provider_id || m != &candidate.reference.model_id
                }) {
                    let sample_id = self.rate_limits.record_call_started(
                        &candidate.reference.provider_id,
                        &candidate.reference.model_id,
                        unix_ms(),
                    );
                    context.rate_limit_sample = Some((
                        candidate.reference.provider_id.clone(),
                        candidate.reference.model_id.clone(),
                        sample_id,
                    ));
                }
                if event_blocks_failover(&event) {
                    context.emitted_text_tool_or_finish = true;
                }
                context.usage.observe(&event);
                let _ = context.sender.send(Ok(event));
            };
            let result = match current_protocol {
                _ if via_codex => {
                    codex::stream(&self.codex_home, &attempt_req, timeouts, cancel, &mut emit).await
                }
                Protocol::OpenaiChat => {
                    adapters::openai_chat::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::OpenaiResponses => {
                    adapters::openai_responses::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::AnthropicMessages => {
                    adapters::anthropic_messages::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::GeminiGenerateContent => {
                    adapters::gemini_generate_content::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::GeminiLive => {
                    adapters::gemini_live::stream(
                        &resolved.provider,
                        &attempt_req,
                        key,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::GeminiDecisions => {
                    adapters::gemini_decisions::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::Ollama => {
                    let known = self.known_decision_models();
                    let mut ollama_provider = resolved.provider.clone();
                    if let Some(override_base) = &self.ollama_base_override
                        && resolved.provider.id.as_str() == OLLAMA_PROVIDER_ID
                    {
                        ollama_provider.base_url = override_base.clone();
                    }
                    let _ = ollama::unload_resident_decision_models(
                        &client,
                        ollama_provider.ollama_base_url(),
                        Some(resolved.model.model_id.as_str()),
                        &known,
                    )
                    .await;
                    let num_ctx = effective_num_ctx(
                        resolved.model.context_window,
                        candidate.owner_raised_context,
                    );
                    ollama::stream(
                        &client,
                        &ollama_provider,
                        &attempt_req,
                        num_ctx,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
            };
            match result {
                Ok(()) => {
                    if protocol_index > 0 {
                        self.remember_protocol(&candidate.reference, current_protocol);
                    }
                    self.record_success(&candidate.reference, probe, &self.routing());
                    return Ok(());
                }
                Err(error) => {
                    let error = normalize_ollama_error_for_protocol(current_protocol, error);
                    match &error {
                        GatewayError::RateLimited { retry_after } => {
                            self.rate_limits.record_429(
                                &candidate.reference.provider_id,
                                &candidate.reference.model_id,
                                *retry_after,
                                None,
                                unix_ms(),
                            );
                        }
                        GatewayError::QuotaExceeded {
                            retry_after,
                            detail,
                        } => {
                            self.rate_limits.record_429(
                                &candidate.reference.provider_id,
                                &candidate.reference.model_id,
                                *retry_after,
                                Some(detail),
                                unix_ms(),
                            );
                        }
                        _ => {}
                    }
                    let after_first_byte = context.first_byte_ms.is_some();
                    if error == GatewayError::Cancelled {
                        self.record_neutral(&candidate.reference, probe);
                        return Err(error);
                    }
                    if !after_first_byte
                        && protocol_index + 1 < protocols.len()
                        && is_protocol_unsupported_error(&error)
                        && !cancel.is_cancelled()
                    {
                        self.record_failed_attempt(
                            req,
                            context,
                            candidate,
                            current_protocol,
                            attempt_started_ms,
                            &error,
                        );
                        self.record_neutral(&candidate.reference, probe);
                        protocol_index += 1;
                        attempt = 0;
                        continue;
                    }
                    let counts = error.is_provider_failure()
                        && !is_ollama_loading_for_protocol(current_protocol, &error);
                    let opened = if counts {
                        self.record_failure(
                            &candidate.reference,
                            matches!(error, GatewayError::Timeout) && !after_first_byte,
                            probe,
                            &self.routing(),
                        )
                    } else {
                        self.record_neutral(&candidate.reference, probe);
                        false
                    };
                    if via_codex {
                        return Err(error);
                    }
                    let ollama_down = current_protocol == Protocol::Ollama
                        && matches!(&error, GatewayError::Network(message) if message.contains("Ollama chÆ°a cháº¡y"));
                    if let Some(budget) = self.retry_budget.filter(|_| !fail_fast) {
                        if !after_first_byte
                            && !ollama_down
                            && error.is_retryable_before_first_byte()
                            && !cancel.is_cancelled()
                        {
                            let delay = retry_delay_with_budget(
                                &error,
                                attempt,
                                self.retry_backoff_base,
                                self.retry_backoff_cap,
                            );
                            let min_wait = self
                                .breaker_open_remaining(&candidate.reference)
                                .map_or(delay, |cooldown| delay.max(cooldown));
                            if context.budget_started.elapsed().saturating_add(min_wait) > budget {
                                return Err(error);
                            }
                            self.record_failed_attempt(
                                req,
                                context,
                                candidate,
                                current_protocol,
                                attempt_started_ms,
                                &error,
                            );
                            DiagnosticCounters::bump(&self.counters.retries_total);
                            self.push_event(
                                "retry",
                                Some(&candidate.reference.provider_id),
                                Some(&candidate.reference.model_id),
                                error.retry_reason_vi(),
                            );
                            let _ = context.sender.send(Ok(ModelEvent::Retrying {
                                model: candidate.reference.clone(),
                                attempt: attempt.saturating_add(1),
                                max_attempts: None,
                                delay_ms: elapsed_ms(min_wait),
                                reason: error.retry_reason_vi(),
                            }));
                            if !delay.is_zero() {
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                                    () = tokio::time::sleep(delay) => {}
                                }
                            }
                            loop {
                                match self.acquire_breaker(&candidate.reference, &self.routing()) {
                                    Permit::Call => {
                                        probe = false;
                                        break;
                                    }
                                    Permit::Probe => {
                                        probe = true;
                                        break;
                                    }
                                    Permit::Open(cooldown) => {
                                        if context.budget_started.elapsed().saturating_add(cooldown)
                                            > budget
                                        {
                                            return Err(error);
                                        }
                                        tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                                            () = tokio::time::sleep(cooldown) => {}
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        return Err(error);
                    }
                    if !after_first_byte
                        && !opened
                        && !ollama_down
                        && attempt < max_attempts
                        && error.is_same_model_retryable()
                        && !cancel.is_cancelled()
                    {
                        let delay = retry_delay(&error, attempt);
                        self.record_failed_attempt(
                            req,
                            context,
                            candidate,
                            current_protocol,
                            attempt_started_ms,
                            &error,
                        );
                        DiagnosticCounters::bump(&self.counters.retries_total);
                        self.push_event(
                            "retry",
                            Some(&candidate.reference.provider_id),
                            Some(&candidate.reference.model_id),
                            error.retry_reason_vi(),
                        );
                        let _ = context.sender.send(Ok(ModelEvent::Retrying {
                            model: candidate.reference.clone(),
                            attempt: attempt.saturating_add(1),
                            max_attempts: Some(max_attempts),
                            delay_ms: elapsed_ms(delay),
                            reason: error.retry_reason_vi(),
                        }));
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                            () = tokio::time::sleep(delay) => {}
                        }
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }

    pub(super) fn record_failed_attempt(
        &self,
        req: &ModelRequest,
        context: &mut CallContext<'_>,
        candidate: &Candidate,
        protocol: Protocol,
        attempt_started_ms: u64,
        error: &GatewayError,
    ) {
        context.attempt_seq = context.attempt_seq.saturating_add(1);
        let attempt_call_id =
            CallId::from(format!("{}#a{}", req.call_id.as_str(), context.attempt_seq));
        self.usage.record_attempt(UsageRecord {
            call_id: attempt_call_id,
            source: context.meta.source,
            session_id: context.meta.session_id.clone(),
            turn_id: context.meta.turn_id.clone(),
            provider_id: candidate.reference.provider_id.clone(),
            model_id: candidate.reference.model_id.clone(),
            protocol: Some(protocol),
            started_ms: attempt_started_ms,
            first_byte_ms: context.first_byte_ms,
            ended_ms: unix_ms(),
            input_tokens: None,
            output_tokens: None,
            reasoning_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            error: Some(error.error_code()),
            error_detail: Some(error.detailed_message_vi()),
        });
    }

    pub(super) fn protocol_order(&self, candidate: &Candidate) -> Vec<Protocol> {
        if candidate
            .resolved
            .model
            .effective_protocol(&candidate.resolved.provider)
            == Protocol::GeminiDecisions
        {
            return vec![Protocol::GeminiDecisions];
        }
        let mut order = Vec::new();
        let key = (
            candidate.reference.provider_id.clone(),
            candidate.reference.model_id.clone(),
        );
        if let Some(learned) = self
            .learned_protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .copied()
        {
            order.push(learned);
        }
        if let Some(declared) = candidate.resolved.model.protocol
            && !order.contains(&declared)
        {
            order.push(declared);
        }
        for protocol in candidate.resolved.provider.supported_protocols() {
            if protocol == Protocol::GeminiDecisions {
                continue;
            }
            if protocol == Protocol::GeminiLive
                && candidate.resolved.provider.protocol != Protocol::GeminiLive
                && candidate.resolved.model.protocol != Some(Protocol::GeminiLive)
            {
                continue;
            }
            if !order.contains(&protocol) {
                order.push(protocol);
            }
        }
        order
    }

    pub(super) fn remember_protocol(&self, reference: &ModelRef, protocol: Protocol) {
        const MAX_LEARNED_PROTOCOLS: usize = 512;
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut learned = self
            .learned_protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if learned.len() >= MAX_LEARNED_PROTOCOLS && !learned.contains_key(&key) {
            // shortcut: không có timestamp nên loại một khóa bất kỳ khi đầy; nâng cấp nếu cần giữ protocol học gần đây.
            if let Some(evicted) = learned.keys().next().cloned() {
                learned.remove(&evicted);
            }
        }
        learned.insert(key, protocol);
    }
}

pub(super) fn is_ollama_loading_for_protocol(protocol: Protocol, error: &GatewayError) -> bool {
    protocol == Protocol::Ollama
        && matches!(
            error,
            GatewayError::Overloaded { .. } | GatewayError::Server { status: 500 }
        )
}

#[cfg(test)]
pub(super) fn is_ollama_loading(provider: &Provider, error: &GatewayError) -> bool {
    is_ollama_loading_for_protocol(provider.protocol, error)
}

/// Ollama answers 500 while loading a model; expose it as the overloaded class
/// so retry and UI copy match the design.
pub(super) fn normalize_ollama_error_for_protocol(
    protocol: Protocol,
    error: GatewayError,
) -> GatewayError {
    if protocol == Protocol::Ollama && matches!(error, GatewayError::Server { status: 500 }) {
        GatewayError::Overloaded { retry_after: None }
    } else {
        error
    }
}

/// Returns `true` when an upstream error indicates the tried protocol/endpoint
/// is not supported by this provider (so a multi-protocol provider should fall
/// back to its next enabled protocol).
pub(super) fn is_protocol_unsupported_error(error: &GatewayError) -> bool {
    match error {
        GatewayError::Client { status, body } => {
            if matches!(*status, 404 | 405 | 501) {
                return true;
            }
            if *status == 400 {
                let lower = body.to_ascii_lowercase();
                return lower.contains("unsupported")
                    || lower.contains("not supported")
                    || lower.contains("does not support")
                    || lower.contains("unknown endpoint")
                    || lower.contains("invalid endpoint")
                    || lower.contains("wrong endpoint")
                    || lower.contains("not available on this endpoint")
                    || lower.contains("unknown url")
                    || lower.contains("model not found")
                    || lower.contains("use the responses api")
                    || lower.contains("use /v1/responses")
                    || lower.contains("use /v1/messages")
                    || lower.contains("use /v1/chat/completions")
                    || lower.contains("only supported in v1/responses")
                    || lower.contains("not a chat model");
            }
            false
        }
        GatewayError::Server { status: 501 } => true,
        _ => false,
    }
}

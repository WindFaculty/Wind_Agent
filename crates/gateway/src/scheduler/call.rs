//! Vòng gọi của `Inner::call`: chọn ứng viên, xếp hàng pacing/in-flight và retry budget.

use super::candidates::*;
use super::health::*;
use super::usage::*;
use super::*;

impl Inner {
    pub(super) async fn run(
        &self,
        req: ModelRequest,
        meta: CallMeta,
        cancel: CancellationToken,
        sender: mpsc::UnboundedSender<Result<ModelEvent, GatewayError>>,
    ) {
        let started_ms = unix_ms();
        let mut context = CallContext {
            cancel: &cancel,
            sender: &sender,
            meta: meta.clone(),
            attempt_seq: 0,
            usage: UsageAccumulator::default(),
            first_byte_ms: None,
            rate_limit_sample: None,
            emitted_text_tool_or_finish: false,
            started: Instant::now(),
            budget_started: monotonic_now(),
        };
        let mut protocol = None;
        let opencode_session = opencode_session_id(&meta, &req);
        let (outcome, actual) = self
            .call(&req, Some(&opencode_session), &mut context, &mut protocol)
            .await;
        DiagnosticCounters::bump(&self.counters.calls_total);
        if outcome.is_ok() {
            DiagnosticCounters::bump(&self.counters.calls_ok);
        } else {
            DiagnosticCounters::bump(&self.counters.calls_error);
        }
        let input = if context.usage.seen {
            context.usage.usage.input
        } else {
            0
        };
        let output = if context.usage.seen {
            context.usage.usage.output
        } else {
            0
        };
        if let Some((provider_id, model_id, sample_id)) = context.rate_limit_sample.take() {
            self.rate_limits.record_call_tokens(
                &provider_id,
                &model_id,
                sample_id,
                unix_ms(),
                input,
                output,
            );
        } else if outcome.is_ok() || context.usage.seen || context.first_byte_ms.is_some() {
            self.rate_limits.record_call(
                &actual.provider_id,
                &actual.model_id,
                unix_ms(),
                input,
                output,
            );
        }
        let record = UsageRecord {
            call_id: req.call_id.clone(),
            source: meta.source,
            session_id: meta.session_id,
            turn_id: meta.turn_id,
            provider_id: actual.provider_id.clone(),
            model_id: actual.model_id.clone(),
            protocol,
            started_ms,
            first_byte_ms: context.first_byte_ms,
            ended_ms: unix_ms(),
            input_tokens: context.usage.seen.then_some(context.usage.usage.input),
            output_tokens: context.usage.seen.then_some(context.usage.usage.output),
            reasoning_tokens: context.usage.usage.reasoning,
            cache_read_tokens: context.usage.usage.cache_read,
            cache_write_tokens: context.usage.usage.cache_write,
            error: outcome.as_ref().err().map(GatewayError::error_code),
            error_detail: outcome
                .as_ref()
                .err()
                .map(GatewayError::detailed_message_vi),
        };
        self.usage.record(record);
        if let Err(error) = outcome {
            let _ = sender.send(Err(error));
        }
    }

    pub(super) async fn call(
        &self,
        req: &ModelRequest,
        opencode_session: Option<&str>,
        context: &mut CallContext<'_>,
        protocol: &mut Option<Protocol>,
    ) -> (Result<(), GatewayError>, ModelRef) {
        if context.cancel.is_cancelled() {
            return (Err(GatewayError::Cancelled), req.model.clone());
        }
        let req_was_auto = req.model.is_auto();
        let mut auto_fallback_models: Vec<ModelRef> = Vec::new();
        let effective_req;
        let req = if req_was_auto {
            let input = auto_input_from_request(req);
            let resolved = match self.resolve_auto(input).await {
                Ok(resolved) => resolved,
                Err(error) => return (Err(error), req.model.clone()),
            };
            auto_fallback_models = resolved.fallback_models;
            let mut cloned = req.clone();
            cloned.model = resolved.chosen;
            effective_req = cloned;
            &effective_req
        } else {
            req
        };
        if req.model.provider_id.as_str() == OLLAMA_PROVIDER_ID
            && self.candidate(&req.model).is_err()
        {
            let _ = self.discover_ollama(false).await;
        }
        let requested = match self.candidate(&req.model) {
            Ok(candidate) => candidate,
            Err(error) => return (Err(error), req.model.clone()),
        };
        *protocol = Some(
            requested
                .resolved
                .model
                .effective_protocol(&requested.resolved.provider),
        );

        let input_tokens = estimate_input_tokens(req);
        let max_output = u64::from(
            req.max_output_tokens
                .unwrap_or(u32::try_from(DEFAULT_MAX_OUTPUT_TOKENS).unwrap_or(u32::MAX)),
        );
        let requested_estimate = requested
            .price
            .map_or(0, |price| price.estimate_micros(input_tokens, max_output));

        // A paid request that would exceed a budget is downgraded before any
        // paid call is reserved.
        let via_codex = req.model.provider_id.as_str() == CODEX_PROVIDER_ID;
        let first = if !via_codex
            && !requested.free
            && let Some(budget) = self.budget_exceeded(
                &requested.reference.provider_id,
                requested_estimate,
                req.background,
                req.spend_scope.as_ref(),
                &req.budget_exemptions,
            ) {
            match self.downgrade_candidate(req, &requested) {
                Some(candidate) => candidate,
                None => {
                    return (
                        Err(GatewayError::BudgetExhausted {
                            budget: Some(Box::new(budget)),
                        }),
                        requested.reference.clone(),
                    );
                }
            }
        } else {
            requested.clone()
        };

        let policy = self.policy();
        let mut candidates = Vec::new();
        candidates.push(first.clone());
        // A subscription request must never turn into paid API traffic.
        if !via_codex {
            // Quality guard: model cùng tầng auto (đã lọc theo cấu hình và
            // ngân sách) thử trước khi rơi xuống chuỗi suy ra từ catalog.
            if policy.quality_guard {
                for reference in &auto_fallback_models {
                    if candidates
                        .iter()
                        .any(|candidate: &Candidate| &candidate.reference == reference)
                    {
                        continue;
                    }
                    if let Some(candidate) = self.eligible_candidate(req, reference) {
                        candidates.push(candidate);
                    }
                }
            }
            for candidate in self.failover_candidates(req, &requested, &first) {
                if candidates
                    .iter()
                    .any(|existing| existing.reference == candidate.reference)
                {
                    continue;
                }
                candidates.push(candidate);
            }
        }
        let mut first_error = None;
        let mut denied_budget = None;
        let mut previous = requested.reference.clone();
        // With a retry budget and a fallback chain, each candidate fails fast
        // so a rate-limited or overloaded model hands the call to the next
        // one at once; only when every candidate failed does the call wait
        // (back-off / Retry-After / shortest breaker cooldown) and start a
        // new round from the first, preferred candidate.
        let has_alternatives = candidates.len() > 1;
        let cycle = self.retry_budget.is_some() && has_alternatives;
        let fail_fast = cycle || has_alternatives;
        let routing = self.routing();
        let mut last_called_error: Option<GatewayError> = None;
        let mut round = 0u32;
        let mut blocked_waits = 0u32;
        let mut all_blocked_remaining: Option<Duration> = None;
        loop {
            let mut round_attempted = false;
            let mut round_has_retryable = false;
            let mut round_delay: Option<Duration> = None;
            let mut cooldown_hint: Option<Duration> = None;
            for (index, candidate) in candidates.iter().enumerate() {
                if context.cancel.is_cancelled() {
                    return (Err(GatewayError::Cancelled), candidate.reference.clone());
                }
                if round > 0
                    && let Some(remaining) = self.rate_limits.cooldown_remaining(
                        &candidate.reference.provider_id,
                        &candidate.reference.model_id,
                        unix_ms(),
                    )
                {
                    round_has_retryable = true;
                    cooldown_hint = Some(cooldown_hint.map_or(remaining, |d| d.min(remaining)));
                    continue;
                }
                let provider_permit =
                    self.acquire_provider(&candidate.reference.provider_id, &routing);
                let provider_probe = match provider_permit {
                    Permit::Open(remaining) => {
                        if first_error.is_none() {
                            first_error = Some(
                                self.provider_quarantine_error(&candidate.reference.provider_id)
                                    .unwrap_or(GatewayError::Overloaded {
                                        retry_after: Some(remaining),
                                    }),
                            );
                        }
                        continue;
                    }
                    Permit::Probe => true,
                    Permit::Call => false,
                };
                let provider_slot = match self
                    .acquire_provider_slot(&candidate.reference.provider_id, context)
                    .await
                {
                    Ok(slot) => slot,
                    Err(error) => {
                        self.record_provider_neutral(
                            &candidate.reference.provider_id,
                            provider_probe,
                        );
                        return (Err(error), candidate.reference.clone());
                    }
                };
                let pacing_shared = provider_slot.shared;
                if let Err(error) = self
                    .wait_for_pacing(&candidate.reference.provider_id, pacing_shared, context)
                    .await
                {
                    drop(provider_slot);
                    self.record_provider_neutral(&candidate.reference.provider_id, provider_probe);
                    return (Err(error), candidate.reference.clone());
                }
                let reservation =
                    match self.admit_and_reserve(candidate, req, input_tokens, max_output) {
                        Ok(reservation) => reservation,
                        Err(budget) => {
                            self.record_provider_neutral(
                                &candidate.reference.provider_id,
                                provider_probe,
                            );
                            denied_budget.get_or_insert(budget);
                            continue;
                        }
                    };
                let permit = match self
                    .acquire_permit_for_call(&candidate.reference, context, cycle)
                    .await
                {
                    Ok(permit) => permit,
                    Err(GatewayError::Cancelled) => {
                        self.record_provider_neutral(
                            &candidate.reference.provider_id,
                            provider_probe,
                        );
                        reservation.release(self.ledger.as_ref());
                        return (Err(GatewayError::Cancelled), candidate.reference.clone());
                    }
                    Err(open_error) => {
                        self.record_provider_neutral(
                            &candidate.reference.provider_id,
                            provider_probe,
                        );
                        reservation.release(self.ledger.as_ref());
                        if first_error.is_none() {
                            first_error = Some(open_error);
                        }
                        continue;
                    }
                };
                if candidate.reference != previous {
                    let cause = if index == 0 && round == 0 {
                        RerouteCause::BudgetDowngrade
                    } else if req_was_auto
                        && candidate.reference != requested.reference
                        && !auto_fallback_models.contains(&candidate.reference)
                    {
                        RerouteCause::QualityDowngrade
                    } else {
                        RerouteCause::Failover
                    };
                    let _ = context.sender.send(Ok(ModelEvent::Rerouted {
                        from: previous.clone(),
                        to: candidate.reference.clone(),
                        cause,
                    }));
                    match cause {
                        RerouteCause::Failover => {
                            DiagnosticCounters::bump(&self.counters.reroutes_failover);
                            self.push_event(
                                "reroute",
                                Some(&candidate.reference.provider_id),
                                Some(&candidate.reference.model_id),
                                "chuyển sang ứng viên dự phòng",
                            );
                        }
                        RerouteCause::QualityDowngrade => {
                            DiagnosticCounters::bump(&self.counters.reroutes_failover);
                            self.push_event(
                                "reroute",
                                Some(&candidate.reference.provider_id),
                                Some(&candidate.reference.model_id),
                                "chuyển sang ứng viên dự phòng (hạ tầng chất lượng từ auto)",
                            );
                        }
                        RerouteCause::BudgetDowngrade => {
                            DiagnosticCounters::bump(&self.counters.reroutes_budget_downgrade);
                            self.push_event(
                                "budget_downgrade",
                                Some(&candidate.reference.provider_id),
                                Some(&candidate.reference.model_id),
                                "hạ cấp ứng viên do ngân sách",
                            );
                        }
                    }
                }
                previous = candidate.reference.clone();
                *protocol = Some(
                    candidate
                        .resolved
                        .model
                        .effective_protocol(&candidate.resolved.provider),
                );

                let probe = matches!(permit, Permit::Probe);
                round_attempted = true;
                let outcome = self
                    .attempts(
                        candidate,
                        req,
                        opencode_session,
                        context,
                        probe,
                        fail_fast,
                        protocol,
                    )
                    .await;
                if outcome.is_ok() {
                    self.record_provider_success(
                        &candidate.reference.provider_id,
                        provider_probe,
                        &routing,
                    );
                    let actual = if context.usage.seen {
                        candidate.price.map_or(0, |price| {
                            price.cost_micros(context.usage.usage.input, context.usage.usage.output)
                        })
                    } else {
                        reservation.micros()
                    };
                    reservation.settle(self.ledger.as_ref(), actual);
                    return (Ok(()), candidate.reference.clone());
                }
                reservation.release(self.ledger.as_ref());
                let error = outcome.err().unwrap_or(GatewayError::Cancelled);
                last_called_error = Some(error.clone());
                if error.is_provider_wide() {
                    self.record_provider_failure(
                        &candidate.reference.provider_id,
                        &error,
                        provider_probe,
                        &routing,
                    );
                } else {
                    self.record_provider_neutral(&candidate.reference.provider_id, provider_probe);
                }
                let first_error_value = first_error.is_none();
                if first_error_value {
                    first_error = Some(error.clone());
                }
                // Lỗi transient được chuyển candidate kể cả sau byte đầu tiên,
                // miễn là chưa emit text/tool-call delta (xem CallContext).
                let can_failover = context.can_failover_after_error(&error);
                if !can_failover {
                    return (Err(error), candidate.reference.clone());
                }
                if index + 1 < candidates.len() || cycle {
                    let failed_protocol = protocol.unwrap_or_else(|| {
                        candidate
                            .resolved
                            .model
                            .effective_protocol(&candidate.resolved.provider)
                    });
                    self.record_failed_attempt(
                        req,
                        context,
                        candidate,
                        failed_protocol,
                        unix_ms(),
                        &error,
                    );
                }
                if error.is_transient() {
                    round_has_retryable = true;
                    let delay = retry_delay_with_budget(
                        &error,
                        round.saturating_add(1),
                        self.retry_backoff_base,
                        self.retry_backoff_cap,
                    );
                    round_delay = Some(round_delay.map_or(delay, |d| d.max(delay)));
                }
            }
            if !round_attempted {
                let remaining = self.all_blocked_remaining(&candidates);
                all_blocked_remaining = remaining;
                DiagnosticCounters::bump(&self.counters.all_blocked_total);
                let detail = match remaining {
                    Some(remaining) => {
                        format!("tất cả ứng viên bị chặn, còn {} ms", elapsed_ms(remaining))
                    }
                    None => "tất cả ứng viên bị chặn".to_string(),
                };
                self.push_event("all_blocked", None, None, detail);
                let policy = self.policy();
                if let Some(remaining) = remaining
                    && policy.all_blocked_wait > Duration::ZERO
                    && remaining <= policy.all_blocked_wait
                    && blocked_waits == 0
                {
                    blocked_waits += 1;
                    DiagnosticCounters::bump(&self.counters.all_blocked_waits_total);
                    tokio::select! {
                        biased;
                        _ = context.cancel.cancelled() => {
                            return (Err(GatewayError::Cancelled), previous);
                        }
                        () = tokio::time::sleep(remaining) => {}
                    }
                    continue;
                }
            }
            let Some(budget) = self.retry_budget.filter(|_| cycle) else {
                break;
            };
            let open: Vec<Duration> = candidates
                .iter()
                .filter_map(|candidate| self.breaker_open_remaining(&candidate.reference))
                .collect();
            if !round_has_retryable && open.is_empty() {
                break;
            }
            round = round.saturating_add(1);
            let mut delay = round_delay
                .or(cooldown_hint)
                .unwrap_or(self.retry_backoff_base);
            if open.len() == candidates.len()
                && let Some(shortest) = open.into_iter().min()
            {
                delay = delay.max(shortest);
            }
            if context.budget_started.elapsed().saturating_add(delay) > budget {
                break;
            }
            tokio::select! {
                biased;
                _ = context.cancel.cancelled() => return (Err(GatewayError::Cancelled), previous),
                () = tokio::time::sleep(delay) => {}
            }
        }
        let outcome = match last_called_error.or(first_error) {
            Some(
                error @ (GatewayError::Auth
                | GatewayError::AccountQuota { .. }
                | GatewayError::Cancelled),
            ) => error,
            other => match all_blocked_remaining {
                Some(remaining) => GatewayError::Overloaded {
                    retry_after: Some(remaining),
                },
                None => other.unwrap_or_else(|| GatewayError::BudgetExhausted {
                    budget: denied_budget.map(Box::new),
                }),
            },
        };
        (Err(outcome), previous)
    }

    /// Thời gian ngắn nhất còn lại tới khi có ứng viên hết bị chặn (breaker
    /// model/provider mở hoặc cooldown rate-limit), nếu có.
    pub(super) fn all_blocked_remaining(&self, candidates: &[Candidate]) -> Option<Duration> {
        let now_ms = unix_ms();
        candidates
            .iter()
            .filter_map(|candidate| {
                [
                    self.breaker_open_remaining(&candidate.reference),
                    self.provider_open_remaining(&candidate.reference.provider_id),
                    self.rate_limits.cooldown_remaining(
                        &candidate.reference.provider_id,
                        &candidate.reference.model_id,
                        now_ms,
                    ),
                ]
                .into_iter()
                .flatten()
                .filter(|remaining| !remaining.is_zero())
                .min()
            })
            .min()
    }

    /// Lấy slot in-flight của provider (policy). Slot được giữ tới cuối vòng
    /// candidate và ghi nhận call đang chạy để pacing chỉ áp khi có đồng thời.
    pub(super) async fn acquire_provider_slot(
        &self,
        provider: &ProviderId,
        context: &CallContext<'_>,
    ) -> Result<ProviderSlot, GatewayError> {
        let max_inflight = self.policy().max_inflight_per_provider;
        let permit = if max_inflight == 0 {
            None
        } else {
            let semaphore = {
                let mut limits = self
                    .provider_limits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Arc::clone(
                    limits
                        .entry(provider.clone())
                        .or_insert_with(|| Arc::new(Semaphore::new(max_inflight))),
                )
            };
            tokio::select! {
                biased;
                _ = context.cancel.cancelled() => return Err(GatewayError::Cancelled),
                permit = semaphore.acquire_owned() => permit.ok(),
            }
        };
        let shared = {
            let mut active = self
                .provider_active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let count = active.entry(provider.clone()).or_insert(0);
            let shared = *count > 0;
            *count = count.saturating_add(1);
            shared
        };
        Ok(ProviderSlot {
            shared,
            active: Arc::clone(&self.provider_active),
            provider: provider.clone(),
            _permit: permit,
        })
    }

    /// Giãn cách các lần gọi đồng thời tới cùng provider theo `pacing_interval`;
    /// call tuần tự (không có call nào khác đang chạy) không bị trì hoãn nhưng
    /// vẫn đặt mốc để call đồng thời tới ngay sau đó được giãn cách.
    pub(super) async fn wait_for_pacing(
        &self,
        provider: &ProviderId,
        shared: bool,
        context: &CallContext<'_>,
    ) -> Result<(), GatewayError> {
        let policy = self.policy();
        if !policy.adaptive_pacing || policy.pacing_interval.is_zero() {
            return Ok(());
        }
        let delay = {
            let now = monotonic_now();
            let mut pacing = self
                .pacing_next
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = pacing.get(provider).copied().unwrap_or(now);
            let base = if shared && slot > now { slot } else { now };
            pacing.insert(provider.clone(), base + policy.pacing_interval);
            prune_pacing_next(&mut pacing, now);
            if shared {
                slot.saturating_duration_since(now)
            } else {
                Duration::ZERO
            }
        };
        if delay.is_zero() {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = context.cancel.cancelled() => Err(GatewayError::Cancelled),
            () = tokio::time::sleep(delay) => Ok(()),
        }
    }

    /// Acquires a breaker permit for a candidate. When a retry budget is
    /// configured and the breaker is open, waits out the cooldown while budget
    /// remains (interruptible by cancellation) instead of failing fast.
    pub(super) async fn acquire_permit_for_call(
        &self,
        reference: &ModelRef,
        context: &CallContext<'_>,
        fail_fast: bool,
    ) -> Result<Permit, GatewayError> {
        let Some(budget) = self.retry_budget.filter(|_| !fail_fast) else {
            return match self.acquire_breaker(reference, &self.routing()) {
                Permit::Open(delay) => Err(GatewayError::Overloaded {
                    retry_after: Some(delay),
                }),
                permit => Ok(permit),
            };
        };
        loop {
            match self.acquire_breaker(reference, &self.routing()) {
                Permit::Open(delay) => {
                    if context.budget_started.elapsed().saturating_add(delay) > budget {
                        return Err(GatewayError::Overloaded {
                            retry_after: Some(delay),
                        });
                    }
                    tokio::select! {
                        biased;
                        _ = context.cancel.cancelled() => return Err(GatewayError::Cancelled),
                        () = tokio::time::sleep(delay) => {}
                    }
                }
                permit => return Ok(permit),
            }
        }
    }

    pub(super) fn routing(&self) -> RoutingConfig {
        self.routing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn client_for(&self, provider: &Provider) -> Result<reqwest::Client, GatewayError> {
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(client) = clients.get(&provider.id) {
            return Ok(client.clone());
        }
        let client = if self.allow_insecure_http {
            provider.http_client_allowing_insecure()?
        } else {
            provider.http_client()?
        };
        clients.insert(provider.id.clone(), client.clone());
        Ok(client)
    }

    pub(super) fn price_flags(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        display_name: &str,
        protocol: Option<Protocol>,
        catalog_price: Option<&ModelPrice>,
    ) -> (Option<Price>, bool, bool) {
        if provider_id.as_str() == CODEX_PROVIDER_ID {
            return (None, false, false);
        }
        let local = protocol == Some(Protocol::Ollama);
        if local {
            return (None, true, true);
        }
        let auto = provider_id.as_str() == "auto";
        let nvidia = provider_id.as_str() == "nvidia";
        let free_suffix = model_id.as_str().ends_with(":free");
        if auto || nvidia || free_suffix {
            return (Some(Price::ZERO), true, false);
        }
        let price = catalog_price
            .and_then(|price| {
                Some(Price {
                    input_micros_per_mtok: parse_usd_micros(&price.input_usd_per_mtok)?,
                    output_micros_per_mtok: parse_usd_micros(&price.output_usd_per_mtok)?,
                })
            })
            .or_else(|| self.prices.get(provider_id.as_str(), model_id.as_str()))
            .or_else(|| {
                (provider_id.as_str() == "openrouter")
                    .then(|| self.openrouter_prices.get(model_id.as_str()))
                    .flatten()
            });
        if let Some(price) = price {
            let free = price == Price::ZERO;
            return (Some(price), free, false);
        }
        if is_free_model_hint(model_id.as_str(), display_name) {
            return (Some(Price::ZERO), true, false);
        }
        (None, false, false)
    }

    pub(super) fn known_decision_models(&self) -> HashSet<String> {
        self.decision_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn ollama_client(&self) -> Option<(reqwest::Client, String)> {
        let mut provider = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog
                .provider(&ProviderId::from(OLLAMA_PROVIDER_ID))
                .cloned()
        }?;
        if let Some(override_base) = &self.ollama_base_override {
            provider.base_url = override_base.clone();
        }
        let client = self.client_for(&provider).ok()?;
        Some((client, provider.base_url))
    }

    pub(super) async fn discover_ollama(&self, force: bool) -> Vec<OllamaModelInfo> {
        let now = Instant::now();
        if !force && self.ollama_cache.is_fresh(now) {
            return self.ollama_cache.snapshot();
        }
        let Some((client, base_url)) = self.ollama_client() else {
            return Vec::new();
        };
        let models = ollama::discover_models(&client, &base_url)
            .await
            .unwrap_or_default();
        self.ollama_cache.update(models.clone(), Instant::now());
        models
    }
}

/// Slot in-flight của provider; giảm bộ đếm call đang chạy khi drop kể cả
/// nhánh lỗi/hủy.
pub(super) struct ProviderSlot {
    pub(super) shared: bool,
    active: Arc<Mutex<HashMap<ProviderId, usize>>>,
    provider: ProviderId,
    _permit: Option<OwnedSemaphorePermit>,
}

impl Drop for ProviderSlot {
    fn drop(&mut self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = active.get_mut(&self.provider) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                active.remove(&self.provider);
            }
        }
    }
}

pub(super) const PACING_NEXT_CAP: usize = 256;
const PACING_NEXT_STALE: Duration = Duration::from_secs(3600);

/// Giữ map pacing có trần: khi vượt 256 provider, bỏ mốc cũ hơn 1 giờ.
pub(super) fn prune_pacing_next(
    pacing: &mut HashMap<ProviderId, tokio::time::Instant>,
    now: tokio::time::Instant,
) {
    if pacing.len() > PACING_NEXT_CAP {
        pacing.retain(|_, next| now.saturating_duration_since(*next) <= PACING_NEXT_STALE);
    }
}

pub(super) struct PullGuard {
    pub(super) inner: Arc<Inner>,
    pub(super) key: String,
}

impl Drop for PullGuard {
    fn drop(&mut self) {
        self.inner
            .active_ollama_pulls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

pub(super) struct ChannelStream {
    pub(super) receiver: mpsc::UnboundedReceiver<Result<ModelEvent, GatewayError>>,
}

impl Stream for ChannelStream {
    type Item = Result<ModelEvent, GatewayError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().receiver.poll_recv(cx)
    }
}

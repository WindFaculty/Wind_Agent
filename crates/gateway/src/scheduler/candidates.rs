//! Chọn ứng viên: catalog lookup, failover/derived chain, auto pool và downgrade.

use super::usage::*;
use super::*;

/// Result of [`Inner::lookup_model`].
pub(super) struct ModelLookup {
    pub(super) resolved: Option<ResolvedModel>,
    pub(super) protocol: Option<Protocol>,
    pub(super) chat: bool,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) reference: ModelRef,
    pub(super) resolved: ResolvedModel,
    pub(super) price: Option<Price>,
    pub(super) free: bool,
    pub(super) local: bool,
    pub(super) has_key: bool,
    pub(super) owner_raised_context: bool,
}

#[derive(Clone)]
pub(super) struct DerivedModelRef {
    pub(super) reference: ModelRef,
    pub(super) free_or_local: bool,
}

/// Index dựng từ `catalog.list(credentials)` một lần cho tới khi catalog đổi
/// generation hoặc bị invalidate, tránh clone toàn bộ catalog mỗi call.
pub(super) struct DerivedCatalogIndex {
    pub(super) version: u64,
    pub(super) epoch: u64,
    pub(super) same_model_by_id: HashMap<ModelId, Vec<DerivedModelRef>>,
    pub(super) free_by_provider: Vec<(ProviderId, Vec<ModelRef>)>,
    pub(super) paid_with_key: Vec<ModelRef>,
}

impl DerivedCatalogIndex {
    pub(super) fn build(version: u64, epoch: u64, entries: Vec<ModelCatalogEntry>) -> Self {
        let mut same_model_by_id: HashMap<ModelId, Vec<DerivedModelRef>> = HashMap::new();
        let mut provider_order: Vec<ProviderId> = Vec::new();
        let mut free_by_provider: HashMap<ProviderId, Vec<ModelRef>> = HashMap::new();
        let mut paid_with_key: Vec<ModelRef> = Vec::new();
        for entry in entries {
            if entry.provider_id.as_str() == CODEX_PROVIDER_ID || !entry.has_key {
                continue;
            }
            let reference = ModelRef {
                provider_id: entry.provider_id.clone(),
                model_id: entry.model_id.clone(),
            };
            let free_or_local = entry.free || entry.local;
            same_model_by_id
                .entry(entry.model_id.clone())
                .or_default()
                .push(DerivedModelRef {
                    reference: reference.clone(),
                    free_or_local,
                });
            if free_or_local {
                if !free_by_provider.contains_key(&entry.provider_id) {
                    provider_order.push(entry.provider_id.clone());
                }
                free_by_provider
                    .entry(entry.provider_id.clone())
                    .or_default()
                    .push(reference);
            } else {
                paid_with_key.push(reference);
            }
        }
        let free_by_provider = provider_order
            .into_iter()
            .filter_map(|provider| {
                free_by_provider
                    .remove(&provider)
                    .map(|models| (provider, models))
            })
            .collect();
        Self {
            version,
            epoch,
            same_model_by_id,
            free_by_provider,
            paid_with_key,
        }
    }
}

impl Inner {
    pub(super) fn derived_index(&self) -> Arc<DerivedCatalogIndex> {
        let epoch = self
            .derived_index_epoch
            .load(std::sync::atomic::Ordering::Acquire);
        let catalog_generation = self
            .catalog
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation();
        if let Some(index) = self
            .derived_index
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            && index.version == catalog_generation
            && index.epoch == epoch
        {
            return Arc::clone(index);
        }
        let (version, entries) = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                catalog.generation(),
                catalog.list(self.credentials.as_ref()),
            )
        };
        let built = Arc::new(DerivedCatalogIndex::build(version, epoch, entries));
        let mut slot = self
            .derived_index
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Nếu có invalidation xen giữa lúc đọc epoch và lúc cài slot thì
        // không được cài index cũ (có thể thiếu has_key mới).
        let current_epoch = self
            .derived_index_epoch
            .load(std::sync::atomic::Ordering::Acquire);
        if current_epoch != epoch {
            return built;
        }
        if let Some(existing) = slot.as_ref()
            && existing.version == version
            && existing.epoch == epoch
        {
            return Arc::clone(existing);
        }
        *slot = Some(Arc::clone(&built));
        built
    }

    pub(super) fn invalidate_derived_cache(&self) {
        self.derived_index_epoch
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        *self
            .derived_index
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub(super) fn provider_disabled(&self, provider_id: &ProviderId) -> bool {
        self.disabled_providers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(provider_id)
    }

    pub(super) fn disabled(&self, reference: &ModelRef, free: bool) -> bool {
        self.selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|selection| {
                let key = (reference.provider_id.clone(), reference.model_id.clone());
                selection.disabled.contains(&key) || (!free && !selection.paid.contains(&key))
            })
    }

    /// What is known about one model: the resolved catalogue entry (with
    /// discovered Ollama metadata folded in), its effective protocol and
    /// whether it chats. The single place `is_model_enabled`, `is_chat_model`
    /// and decision checks agree on.
    pub(super) fn lookup_model(&self, reference: &ModelRef) -> ModelLookup {
        let catalog = self
            .catalog
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let discovered = |is_ollama: bool| {
            is_ollama
                .then(|| {
                    self.ollama_cache
                        .snapshot()
                        .into_iter()
                        .find(|model| same_ollama_model(&model.name, reference.model_id.as_str()))
                })
                .flatten()
        };
        match catalog.resolve(reference) {
            Ok(mut resolved) => {
                if let Some(model) = discovered(resolved.provider.protocol == Protocol::Ollama) {
                    if resolved.model.context_window.is_none() {
                        resolved.model.context_window = model.context_length;
                    }
                    resolved.model.supports_tools |= model.supports_tools;
                    resolved.model.supports_reasoning |= model.supports_thinking;
                    resolved.model.kind = Some(ollama_model_kind(&model));
                }
                let protocol = resolved.model.effective_protocol(&resolved.provider);
                let chat = resolved.model.is_chat(protocol);
                ModelLookup {
                    resolved: Some(resolved),
                    protocol: Some(protocol),
                    chat,
                }
            }
            Err(_) => {
                let Some(provider) = catalog.provider(&reference.provider_id).cloned() else {
                    let chat = !is_non_chat_model_name(reference.model_id.as_str(), "");
                    return ModelLookup {
                        resolved: None,
                        protocol: None,
                        chat,
                    };
                };
                if provider.protocol == Protocol::Ollama
                    && let Some(model) = discovered(true)
                {
                    let kind = ollama_model_kind(&model);
                    let entry = CatalogModel {
                        provider_id: reference.provider_id.clone(),
                        model_id: reference.model_id.clone(),
                        display_name: model.name.clone(),
                        context_window: model.context_length,
                        max_output_tokens: None,
                        supports_tools: model.supports_tools,
                        supports_reasoning: model.supports_thinking,
                        protocol: Some(Protocol::Ollama),
                        price: None,
                        kind: Some(kind),
                    };
                    return ModelLookup {
                        resolved: Some(ResolvedModel {
                            provider,
                            model: entry,
                        }),
                        protocol: Some(Protocol::Ollama),
                        chat: kind.is_chat(),
                    };
                }
                let protocol = provider.protocol;
                let chat = !matches!(protocol, Protocol::GeminiLive | Protocol::GeminiDecisions)
                    && !is_non_chat_model_name(reference.model_id.as_str(), "");
                ModelLookup {
                    resolved: None,
                    protocol: Some(protocol),
                    chat,
                }
            }
        }
    }

    pub(super) fn decision_disabled(&self, decision: &DecisionBackendRef) -> bool {
        let provider = match decision.backend {
            DecisionBackend::Ollama => "ollama",
            DecisionBackend::Openrouter => "openrouter",
            DecisionBackend::Gemini => "gemini",
        };
        let reference = ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(decision.model.as_str()),
        };
        if self.provider_disabled(&reference.provider_id) {
            return true;
        }
        // Gemini is a separate decision backend outside the model catalog.
        if provider == "openrouter" {
            // A decision model does not chat; it is off only when the user
            // switched it off or a paid one was never opted in.
            let lookup = self.lookup_model(&reference);
            let Some(resolved) = lookup.resolved else {
                return true;
            };
            let (_, free, local) = self.price_flags(
                &reference.provider_id,
                &reference.model_id,
                &resolved.model.display_name,
                lookup.protocol,
                resolved.model.price.as_ref(),
            );
            return self.disabled(
                &reference,
                free || local || reference.provider_id.as_str() == CODEX_PROVIDER_ID,
            );
        }
        self.disabled(&reference, true)
    }

    pub(super) fn candidate(&self, reference: &ModelRef) -> Result<Candidate, GatewayError> {
        if self.provider_disabled(&reference.provider_id) {
            return Err(GatewayError::Client {
                status: 403,
                body: format!(
                    "Nhà cung cấp \"{}\" đang tắt. Hãy bật lại trong trang Gateway.",
                    reference.provider_id
                ),
            });
        }
        let (resolved, has_key, owner_raised_context) = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let owner_raised = catalog.has_user_context_override(reference);
            match catalog.resolve(reference) {
                Ok(mut resolved) => {
                    if resolved.provider.protocol == Protocol::Ollama
                        && let Some(discovered) =
                            self.ollama_cache.snapshot().into_iter().find(|model| {
                                same_ollama_model(&model.name, reference.model_id.as_str())
                            })
                    {
                        if resolved.model.context_window.is_none() {
                            resolved.model.context_window = discovered.context_length;
                        }
                        resolved.model.supports_tools =
                            resolved.model.supports_tools || discovered.supports_tools;
                        resolved.model.supports_reasoning =
                            resolved.model.supports_reasoning || discovered.supports_thinking;
                        resolved.model.kind = Some(ollama_model_kind(&discovered));
                    }
                    // Never spend a subscription implicitly via Auto or another
                    // provider's fallback chain. Direct calls check account/read.
                    let has_key = resolved.provider.id.as_str() != CODEX_PROVIDER_ID
                        && (resolved.provider.auth == AuthKind::None
                            || self.credentials.exists(&resolved.provider.id));
                    (resolved, has_key, owner_raised)
                }
                Err(error) => {
                    let Some(provider) = catalog.provider(&reference.provider_id).cloned() else {
                        return Err(error);
                    };
                    if provider.protocol != Protocol::Ollama {
                        return Err(error);
                    }
                    let discovered = self
                        .ollama_cache
                        .snapshot()
                        .into_iter()
                        .find(|model| same_ollama_model(&model.name, reference.model_id.as_str()))
                        .ok_or(error)?;
                    let resolved = ResolvedModel {
                        provider,
                        model: CatalogModel {
                            kind: Some(ollama_model_kind(&discovered)),
                            provider_id: reference.provider_id.clone(),
                            model_id: reference.model_id.clone(),
                            display_name: discovered.name,
                            context_window: discovered.context_length,
                            max_output_tokens: None,
                            supports_tools: discovered.supports_tools,
                            supports_reasoning: discovered.supports_thinking,
                            protocol: Some(Protocol::Ollama),
                            price: None,
                        },
                    };
                    (resolved, true, false)
                }
            }
        };
        let (price, free, local) = self.price_flags(
            &resolved.provider.id,
            &resolved.model.model_id,
            &resolved.model.display_name,
            Some(resolved.provider.protocol),
            resolved.model.price.as_ref(),
        );
        let protocol = resolved.model.effective_protocol(&resolved.provider);
        let auto_enabled = resolved.model.is_chat(protocol)
            && (free || local || reference.provider_id.as_str() == CODEX_PROVIDER_ID);
        if self.disabled(reference, auto_enabled) {
            return Err(GatewayError::Client {
                status: 403,
                body: "Model đã tắt. Hãy chọn model khác hoặc bật lại trong trang Model."
                    .to_string(),
            });
        }
        Ok(Candidate {
            reference: reference.clone(),
            resolved,
            price,
            free,
            local,
            has_key,
            owner_raised_context,
        })
    }

    /// First eligible free/local model from the fallback chain, then catalog.
    pub(super) fn downgrade_candidate(
        &self,
        req: &ModelRequest,
        requested: &Candidate,
    ) -> Option<Candidate> {
        if let Some(candidate) = self
            .failover_candidates(req, requested, requested)
            .into_iter()
            .find(|candidate| candidate.free)
        {
            return Some(candidate);
        }
        let entries = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.list(self.credentials.as_ref())
        };
        let mut free: Vec<ModelCatalogEntry> = entries
            .into_iter()
            .filter(|entry| entry.free || entry.local)
            .collect();
        free.sort_by_key(|entry| !entry.free);
        free.into_iter().find_map(|entry| {
            let reference = ModelRef {
                provider_id: entry.provider_id,
                model_id: entry.model_id,
            };
            self.eligible_candidate(req, &reference)
        })
    }

    /// `fallback_chain` candidates after the requested/selected model, filtered
    /// by capability, key, breaker and budget. When the owner configured no
    /// chain, candidates are derived from the catalog instead.
    pub(super) fn failover_candidates(
        &self,
        req: &ModelRequest,
        requested: &Candidate,
        selected: &Candidate,
    ) -> Vec<Candidate> {
        let routing = self.routing();
        let (references, limit) = if routing.fallback_chain.is_empty() {
            let references = self.derived_failover_references(req, requested);
            let limit = derived_candidate_limit(&references, self.policy().max_derived_candidates);
            (references, Some(limit))
        } else {
            (routing.fallback_chain.clone(), None)
        };
        let mut candidates = Vec::new();
        for reference in &references {
            if limit.is_some_and(|limit| candidates.len() >= limit) {
                break;
            }
            if reference == &requested.reference
                || reference == &selected.reference
                || candidates
                    .iter()
                    .any(|candidate: &Candidate| &candidate.reference == reference)
            {
                continue;
            }
            if let Some(candidate) = self.eligible_candidate(req, reference) {
                candidates.push(candidate);
            }
        }
        candidates
    }

    /// Ordered catalog fallbacks used only when `fallback_chain` is empty:
    /// (a) the same model id on another provider, (b) free/local models
    /// interleaved round-robin across providers with other providers first,
    /// (c) paid models only when a budget is configured.
    pub(super) fn derived_failover_references(
        &self,
        _req: &ModelRequest,
        requested: &Candidate,
    ) -> Vec<ModelRef> {
        let index = self.derived_index();
        let requested_ref = &requested.reference;
        let has_budgets = !self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let mut references: Vec<ModelRef> = Vec::new();
        let push =
            |references: &mut Vec<ModelRef>, provider_id: &ProviderId, model_id: &ModelId| {
                if provider_id.as_str() == CODEX_PROVIDER_ID
                    || (provider_id == &requested_ref.provider_id
                        && model_id == &requested_ref.model_id)
                    || references.iter().any(|existing| {
                        &existing.provider_id == provider_id && &existing.model_id == model_id
                    })
                {
                    return;
                }
                references.push(ModelRef {
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                });
            };

        if let Some(same_provider_models) = index.same_model_by_id.get(&requested_ref.model_id) {
            for entry in same_provider_models {
                if entry.reference.provider_id != requested_ref.provider_id
                    && (entry.free_or_local || has_budgets)
                {
                    push(
                        &mut references,
                        &entry.reference.provider_id,
                        &entry.reference.model_id,
                    );
                }
            }
        }
        // (b) free/local: gom theo provider rồi trộn round-robin; provider khác
        // provider của request trước (theo lần xuất hiện đầu trong catalog),
        // provider của request sau cùng.
        let mut groups = index.free_by_provider.clone();
        groups.sort_by_key(|(provider, _)| provider == &requested_ref.provider_id);
        for reference in interleave_by_provider(&groups) {
            push(&mut references, &reference.provider_id, &reference.model_id);
        }
        if has_budgets {
            for reference in &index.paid_with_key {
                push(&mut references, &reference.provider_id, &reference.model_id);
            }
        }
        references
    }

    pub(super) fn eligible_candidate(
        &self,
        req: &ModelRequest,
        reference: &ModelRef,
    ) -> Option<Candidate> {
        let candidate = self.candidate(reference).ok()?;
        if candidate
            .resolved
            .model
            .effective_protocol(&candidate.resolved.provider)
            == Protocol::GeminiDecisions
        {
            return None;
        }
        if !candidate.has_key {
            return None;
        }
        if !req.tools.is_empty() && !candidate.resolved.model.supports_tools {
            return None;
        }
        let input_tokens = estimate_input_tokens(req);
        if let Some(window) = candidate.resolved.model.context_window
            && input_tokens > window
        {
            return None;
        }
        if self.breaker_open(reference)
            || self
                .provider_open_remaining(&reference.provider_id)
                .is_some()
            || self.rate_limits.is_daily_exhausted(
                &reference.provider_id,
                &reference.model_id,
                unix_ms(),
            )
            || self
                .rate_limits
                .cooldown_remaining(&reference.provider_id, &reference.model_id, unix_ms())
                .is_some()
        {
            return None;
        }
        if !candidate.free {
            let max_output = u64::from(
                req.max_output_tokens
                    .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS as u32),
            );
            let estimate = candidate
                .price
                .map_or(0, |price| price.estimate_micros(input_tokens, max_output));
            if self
                .budget_exceeded(
                    &reference.provider_id,
                    estimate,
                    req.background,
                    req.spend_scope.as_ref(),
                    &req.budget_exemptions,
                )
                .is_some()
            {
                return None;
            }
        }
        Some(candidate)
    }

    pub(super) fn eligible_for_auto(
        &self,
        reference: &ModelRef,
        has_tools: bool,
        estimated_tokens: u64,
    ) -> Option<EligibleModel> {
        if reference.is_auto() {
            return None;
        }
        let candidate = self.candidate(reference).ok()?;
        if candidate
            .resolved
            .model
            .effective_protocol(&candidate.resolved.provider)
            == Protocol::GeminiDecisions
        {
            return None;
        }
        if !candidate.has_key {
            return None;
        }
        if has_tools && !candidate.resolved.model.supports_tools {
            return None;
        }
        if estimated_tokens > candidate.resolved.model.context_window_or_default() {
            return None;
        }
        if self.breaker_open(reference)
            || self
                .provider_open_remaining(&reference.provider_id)
                .is_some()
            || self.rate_limits.is_daily_exhausted(
                &reference.provider_id,
                &reference.model_id,
                unix_ms(),
            )
            || self
                .rate_limits
                .cooldown_remaining(&reference.provider_id, &reference.model_id, unix_ms())
                .is_some()
        {
            return None;
        }
        if !candidate.free {
            let estimate = candidate.price.map_or(0, |price| {
                price.estimate_micros(estimated_tokens, DEFAULT_MAX_OUTPUT_TOKENS)
            });
            // Auto resolution has no call context; Background budgets are
            // enforced on the tagged call itself, not while picking a model.
            if self
                .budget_exceeded(&reference.provider_id, estimate, false, None, &[])
                .is_some()
            {
                return None;
            }
        }
        Some(EligibleModel {
            reference: candidate.reference,
            protocol: candidate
                .resolved
                .model
                .effective_protocol(&candidate.resolved.provider),
            free: candidate.free,
            local: candidate.local,
        })
    }

    pub(super) async fn resolve_auto(
        &self,
        input: AutoResolveInput,
    ) -> Result<AutoResolution, GatewayError> {
        let routing_config = self
            .auto_routing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(config) = routing_config
            && config.enabled
        {
            return self.resolve_auto_routing(&config, input).await;
        }
        let auto_settings = self
            .auto_model
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let routing = self.routing();
        let needs_ollama_discovery = match &auto_settings {
            None => true,
            Some(cfg) => {
                cfg.classifier
                    .as_ref()
                    .is_some_and(|classifier| classifier.backend == DecisionBackend::Ollama)
                    || cfg
                        .tiers
                        .light
                        .iter()
                        .chain(cfg.tiers.standard.iter())
                        .chain(cfg.tiers.strong.iter())
                        .any(|model| model.provider_id.as_str() == OLLAMA_PROVIDER_ID)
                    || (cfg.tiers.light.is_empty()
                        && cfg.tiers.standard.is_empty()
                        && cfg.tiers.strong.is_empty())
            }
        };
        let discovered_ollama = if needs_ollama_discovery {
            self.discover_ollama(false).await
        } else {
            self.ollama_cache.snapshot()
        };

        let mut pools = TierPools::default();
        let tiers_configured = auto_settings.as_ref().is_some_and(|cfg| {
            !cfg.tiers.light.is_empty()
                || !cfg.tiers.standard.is_empty()
                || !cfg.tiers.strong.is_empty()
        });
        if tiers_configured {
            let tiers = &auto_settings.as_ref().expect("tiers configured").tiers;
            for reference in &tiers.light {
                if let Some(eligible) =
                    self.eligible_for_auto(reference, input.has_tools, input.estimated_tokens)
                {
                    pools.light.push(eligible);
                }
            }
            for reference in &tiers.standard {
                if let Some(eligible) =
                    self.eligible_for_auto(reference, input.has_tools, input.estimated_tokens)
                {
                    pools.standard.push(eligible);
                }
            }
            for reference in &tiers.strong {
                if let Some(eligible) =
                    self.eligible_for_auto(reference, input.has_tools, input.estimated_tokens)
                {
                    pools.strong.push(eligible);
                }
            }
        } else {
            // No tiers configured yet: consider all eligible non-decision catalog models.
            let known_decision = self.known_decision_models();
            let catalog_refs: Vec<ModelRef> = {
                let catalog = self
                    .catalog
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut refs: Vec<ModelRef> = catalog
                    .list(self.credentials.as_ref())
                    .into_iter()
                    .map(|entry| ModelRef {
                        provider_id: entry.provider_id,
                        model_id: entry.model_id,
                    })
                    .collect();
                for discovered in &discovered_ollama {
                    if is_decision_model_name(&discovered.name, &known_decision) {
                        continue;
                    }
                    let reference = ModelRef {
                        provider_id: ProviderId::from(OLLAMA_PROVIDER_ID),
                        model_id: ModelId::from(discovered.name.as_str()),
                    };
                    if !refs.contains(&reference) {
                        refs.push(reference);
                    }
                }
                refs
            };
            for reference in catalog_refs {
                if let Some(eligible) =
                    self.eligible_for_auto(&reference, input.has_tools, input.estimated_tokens)
                {
                    pools.standard.push(eligible);
                }
            }
        }

        let deadline = Duration::from_millis(
            auto_settings
                .as_ref()
                .map_or(DEFAULT_AUTO_DEADLINE_MS, |cfg| cfg.deadline_ms.get()),
        );
        let mut cold_note: Option<String> = None;
        let classifier: Option<Arc<dyn DecisionClient>> = if pools.populated_tier_count() < 2 {
            None
        } else if let Some(override_backend) = &self.decision_backend_override {
            Some(Arc::clone(override_backend))
        } else {
            let classifier_ref = match &auto_settings {
                Some(cfg) => cfg.classifier.clone(),
                None => default_classifier(&discovered_ollama),
            };
            match classifier_ref.filter(|model| !self.decision_disabled(model)) {
                None => None,
                Some(backend_ref) => match backend_ref.backend {
                    DecisionBackend::Ollama => {
                        self.decision_models
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(backend_ref.model.clone());
                        if let Some((client, base_url)) = self.ollama_client() {
                            match ollama::is_model_loaded(
                                &client,
                                &base_url,
                                &backend_ref.model,
                                deadline,
                            )
                            .await
                            {
                                Ok(true) => {
                                    HttpDecisionClient::ollama(&backend_ref.model, Some(&base_url))
                                        .ok()
                                        .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
                                }
                                Ok(false) => {
                                    // Cold Ollama decision model: classify deterministically for
                                    // this turn and warm in background respecting NFR-M2-005.
                                    let warm_model = backend_ref.model.clone();
                                    let known = self.known_decision_models();
                                    tokio::spawn(async move {
                                        let _ = ollama::unload_resident_decision_models(
                                            &client,
                                            &base_url,
                                            Some(&warm_model),
                                            &known,
                                        )
                                        .await;
                                        // Decision models (tev1, nimble) only serve
                                        // `/v1/systemone`; `/api/generate` refuses them
                                        // ("does not support generate"), so warm through
                                        // the same endpoint the classifier uses.
                                        if let Ok(decider) =
                                            HttpDecisionClient::ollama(&warm_model, Some(&base_url))
                                        {
                                            let request = crate::decision::DecisionRequest {
                                                state: "warm-up".to_string(),
                                                questions: crate::auto::classifier_questions(),
                                                images: Vec::new(),
                                                deadline: Duration::from_secs(60),
                                            };
                                            let _ = decider.decide(&request).await;
                                        }
                                    });
                                    cold_note = Some(
                                        "Model phân loại cục bộ chưa nạp; dùng phân loại nhanh và đang nạp sẵn ở nền."
                                            .to_string(),
                                    );
                                    None
                                }
                                Err(_) => {
                                    cold_note = Some(
                                        "Không kiểm tra được Ollama; dùng phân loại nhanh."
                                            .to_string(),
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        }
                    }
                    DecisionBackend::Openrouter => HttpDecisionClient::openrouter(
                        &backend_ref.model,
                        Arc::clone(&self.credentials),
                    )
                    .ok()
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>),
                    DecisionBackend::Gemini => HttpDecisionClient::gemini(
                        &backend_ref.model,
                        Arc::clone(&self.credentials),
                    )
                    .ok()
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>),
                },
            }
        };

        let mut resolution = resolve_with_classifier(
            &pools,
            &input,
            routing.free_first,
            deadline,
            classifier,
            cold_note,
        )
        .await?;
        resolution.fallback_models = auto_fallback_models(
            &pools,
            &resolution.chosen,
            resolution.tier,
            routing.free_first,
        );
        Ok(resolution)
    }
}

pub(super) fn auto_input_from_request(req: &ModelRequest) -> AutoResolveInput {
    let user_prompt = req
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .map(|message| {
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let context_summary = req.system.chars().take(2_000).collect();
    AutoResolveInput {
        caller: windagent_model_routing::CallerKind::Main,
        user_prompt,
        context_summary,
        has_tools: !req.tools.is_empty(),
        estimated_tokens: estimate_input_tokens(req),
    }
}

/// Trần ứng viên suy ra: nới tới `max_derived` khi danh sách có từ 3 provider
/// khác nhau trở lên, còn lại giữ trần 8 để không kéo dài chuỗi cùng provider.
pub(super) fn derived_candidate_limit(references: &[ModelRef], max_derived: usize) -> usize {
    let mut providers: Vec<&ProviderId> = Vec::new();
    for reference in references {
        if !providers.contains(&&reference.provider_id) {
            providers.push(&reference.provider_id);
        }
    }
    if providers.len() >= EXTENDED_DERIVED_MIN_PROVIDERS {
        max_derived
    } else {
        max_derived.min(MULTI_PROVIDER_DERIVED_LIMIT)
    }
}

/// Trộn round-robin các model giữa các provider: mỗi vòng lấy một model của
/// từng provider theo thứ tự nhóm, giữ nguyên thứ tự trong từng provider.
pub(super) fn interleave_by_provider(groups: &[(ProviderId, Vec<ModelRef>)]) -> Vec<ModelRef> {
    let mut result = Vec::new();
    let mut index = 0usize;
    loop {
        let mut pushed = false;
        for (_, models) in groups {
            if let Some(model) = models.get(index) {
                result.push(model.clone());
                pushed = true;
            }
        }
        if !pushed {
            break;
        }
        index += 1;
    }
    result
}

/// Ứng viên cùng tầng đã chọn cho quality guard: giữ ưu tiên free/local như
/// `TierPools::pick`; nếu tầng đó có dưới 2 model thì nối thêm tầng kế tiến
/// lên, tối đa 4 model.
pub(super) fn auto_fallback_models(
    pools: &TierPools,
    chosen: &ModelRef,
    tier: ModelTier,
    free_first: bool,
) -> Vec<ModelRef> {
    let mut result = Vec::new();
    let append = |pool_tier: ModelTier, result: &mut Vec<ModelRef>| {
        let mut models: Vec<&EligibleModel> = pools.for_tier(pool_tier).iter().collect();
        if free_first {
            models.sort_by_key(|model| !(model.free || model.local));
        }
        for model in models {
            if result.len() >= MAX_AUTO_FALLBACK_MODELS {
                break;
            }
            if &model.reference == chosen || result.contains(&model.reference) {
                continue;
            }
            result.push(model.reference.clone());
        }
    };
    append(tier, &mut result);
    if pools.for_tier(tier).len() < 2 {
        let next_tiers: &[ModelTier] = match tier {
            ModelTier::Light => &[ModelTier::Standard, ModelTier::Strong],
            ModelTier::Standard => &[ModelTier::Strong],
            ModelTier::Strong => &[],
        };
        for next in next_tiers {
            append(*next, &mut result);
        }
    }
    result
}

//! Automatic-model decisions driven by `windagent-model-routing`
//! (`model.auto.get/set`): tiers + fallback or a rule table.
//!
//! Only used when a routing config is saved and enabled; otherwise the legacy
//! classifier + tier path in `candidates.rs` runs unchanged.

use super::*;
use crate::auto::{
    TASK_BROWSE, TASK_CHAT, TASK_CODE, TASK_EDIT, TASK_RESEARCH, build_classifier_state,
    classifier_model_ref, classifier_questions, classify_deterministic, format_confidence,
    parse_tier,
};
use crate::decision::{DecisionAnswer, DecisionRequest};
use windagent_model_routing::{Cause, ModelRef as RoutingModelRef, Strength, TaskKind, TurnFacts};
use windagent_protocol::v3::RoutingSource;

impl Inner {
    pub(super) async fn resolve_auto_routing(
        &self,
        config: &AutoRoutingConfig,
        input: AutoResolveInput,
    ) -> Result<AutoResolution, GatewayError> {
        let started = Instant::now();
        let deadline = Duration::from_millis(if config.deadline_ms == 0 {
            DEFAULT_AUTO_DEADLINE_MS
        } else {
            config.deadline_ms
        });
        let det = classify_deterministic(&input.user_prompt);
        let mut strength = tier_strength(det.tier);
        let mut task_kind = parse_task_kind(det.task_type);
        let mut source = RoutingSource::Deterministic;
        let mut classifier = None;
        let mut confidence = None;
        let mut latency_ms = elapsed_ms(started.elapsed());
        let mut note: Option<String> = None;

        let client = self.routing_classifier(config, deadline).await;
        if let Some((backend_ref, client)) = client {
            let request = DecisionRequest {
                state: build_classifier_state(&input.user_prompt, &input.context_summary),
                questions: classifier_questions(),
                images: Vec::new(),
                deadline,
            };
            match client.decide(&request).await {
                Ok(result) => {
                    let (tier, conf) = match result.answers.get("tier") {
                        Some(DecisionAnswer::Choice {
                            choice, confidence, ..
                        }) => (parse_tier(choice), *confidence),
                        _ => (None, None),
                    };
                    if let Some(tier) = tier {
                        strength = tier_strength(tier);
                        if let Some(DecisionAnswer::Choice { choice, .. }) =
                            result.answers.get("task_type")
                        {
                            task_kind = parse_task_kind(choice);
                        }
                        source = RoutingSource::DecisionModel;
                        classifier = Some(classifier_model_ref(&backend_ref));
                        confidence = conf.map(format_confidence);
                        latency_ms = result.latency_ms;
                    } else {
                        classifier = Some(classifier_model_ref(&backend_ref));
                        note = Some(
                            "Model phân loại không trả nhãn hợp lệ; dùng phân loại nhanh."
                                .to_string(),
                        );
                    }
                }
                Err(_) => {
                    classifier = Some(classifier_model_ref(&backend_ref));
                    note =
                        Some("Model phân loại quá hạn hoặc lỗi; dùng phân loại nhanh.".to_string());
                }
            }
        }

        let text = format!("{}\n{}", input.user_prompt, input.context_summary);
        let facts = TurnFacts {
            caller: input.caller,
            task_kind,
            text: &text,
            estimated_tokens: input.estimated_tokens,
            strength,
        };
        let decision = windagent_model_routing::decide(config, &facts, |reference| {
            let model_ref = protocol_ref(reference);
            self.eligible_for_auto(&model_ref, input.has_tools, input.estimated_tokens)
                .is_some()
        });
        let mut eligible: Vec<EligibleModel> = Vec::new();
        for reference in &decision.candidates {
            let model_ref = protocol_ref(reference);
            if let Some(model) =
                self.eligible_for_auto(&model_ref, input.has_tools, input.estimated_tokens)
            {
                eligible.push(model);
            }
        }
        let Some(first) = eligible.first().cloned() else {
            return Err(GatewayError::Client {
                status: 400,
                body: crate::auto::NO_ELIGIBLE_MODEL_VI.to_string(),
            });
        };
        let fallback_models: Vec<ModelRef> = eligible
            .iter()
            .skip(1)
            .take(MAX_AUTO_FALLBACK_MODELS)
            .map(|model| model.reference.clone())
            .collect();
        let tier = match decision.cause {
            Cause::Tier { used, .. } => strength_tier(used),
            _ => strength_tier(strength),
        };
        Ok(AutoResolution {
            chosen: first.reference,
            protocol: first.protocol,
            tier,
            task_type: task_kind_str(task_kind).to_string(),
            source,
            classifier,
            confidence,
            latency_ms: if source == RoutingSource::DecisionModel {
                latency_ms
            } else {
                elapsed_ms(started.elapsed())
            },
            note: Some(note.unwrap_or_else(|| route_note(&decision.cause))),
            fallback_models,
            route: Some(decision.cause),
        })
    }

    /// Builds the Stage 2 classifier client from the routing config. A test
    /// override (`with_decision_backend`) wins, as on the legacy path.
    async fn routing_classifier(
        &self,
        config: &AutoRoutingConfig,
        deadline: Duration,
    ) -> Option<(DecisionBackendRef, Arc<dyn DecisionClient>)> {
        if let Some(override_backend) = &self.decision_backend_override {
            let backend_ref = DecisionBackendRef {
                backend: override_backend.backend(),
                model: override_backend.model().to_string(),
            };
            return Some((backend_ref, Arc::clone(override_backend)));
        }
        let configured = config.classifier.as_ref()?;
        let backend = match configured.backend.trim().to_ascii_lowercase().as_str() {
            "ollama" => DecisionBackend::Ollama,
            "openrouter" => DecisionBackend::Openrouter,
            "gemini" => DecisionBackend::Gemini,
            _ => return None,
        };
        let backend_ref = DecisionBackendRef {
            backend,
            model: configured.model.clone(),
        };
        if self.decision_disabled(&backend_ref) {
            return None;
        }
        let client: Option<Arc<dyn DecisionClient>> = match backend {
            DecisionBackend::Ollama => {
                self.decision_models
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(backend_ref.model.clone());
                let (http, base_url) = self.ollama_client()?;
                match ollama::is_model_loaded(&http, &base_url, &backend_ref.model, deadline).await
                {
                    Ok(true) => HttpDecisionClient::ollama(&backend_ref.model, Some(&base_url))
                        .ok()
                        .map(|client| Arc::new(client) as Arc<dyn DecisionClient>),
                    Ok(false) | Err(_) => None,
                }
            }
            DecisionBackend::Openrouter => {
                HttpDecisionClient::openrouter(&backend_ref.model, Arc::clone(&self.credentials))
                    .ok()
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
            }
            DecisionBackend::Gemini => {
                HttpDecisionClient::gemini(&backend_ref.model, Arc::clone(&self.credentials))
                    .ok()
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
            }
        };
        client.map(|client| (backend_ref, client))
    }
}

fn protocol_ref(reference: &RoutingModelRef) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(reference.provider_id.as_str()),
        model_id: ModelId::from(reference.model_id.as_str()),
    }
}

fn tier_strength(tier: ModelTier) -> Strength {
    match tier {
        ModelTier::Light => Strength::Light,
        ModelTier::Standard => Strength::Standard,
        ModelTier::Strong => Strength::Strong,
    }
}

fn strength_tier(strength: Strength) -> ModelTier {
    match strength {
        Strength::Light => ModelTier::Light,
        Strength::Standard => ModelTier::Standard,
        Strength::Strong => ModelTier::Strong,
    }
}

fn parse_task_kind(raw: &str) -> TaskKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        TASK_CODE => TaskKind::Code,
        TASK_EDIT => TaskKind::Edit,
        TASK_RESEARCH => TaskKind::Research,
        TASK_BROWSE => TaskKind::Browse,
        TASK_CHAT => TaskKind::Chat,
        _ => TaskKind::Chat,
    }
}

fn task_kind_str(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Chat => TASK_CHAT,
        TaskKind::Code => TASK_CODE,
        TaskKind::Edit => TASK_EDIT,
        TaskKind::Research => TASK_RESEARCH,
        TaskKind::Browse => TASK_BROWSE,
    }
}

fn strength_label(strength: Strength) -> &'static str {
    match strength {
        Strength::Light => "nhẹ",
        Strength::Standard => "tiêu chuẩn",
        Strength::Strong => "mạnh",
    }
}

/// Vietnamese note for `RoutingDecided` / the usage ledger. Rule numbers are
/// counted from 1 for people; `AutoResolution.route` keeps the 0-based index.
fn route_note(cause: &Cause) -> String {
    match cause {
        Cause::Rule { index } => format!("Auto, luật {}", index + 1),
        Cause::OtherwiseModel => "Auto, model của otherwise".to_string(),
        Cause::Tier { wanted, used } if wanted == used => {
            format!("Auto, mức {}", strength_label(*used))
        }
        Cause::Tier { wanted, used } => format!(
            "Auto, mức {} trống; dùng mức {}",
            strength_label(*wanted),
            strength_label(*used)
        ),
        Cause::Fallback => "Auto, model dự phòng".to_string(),
        Cause::NoModel => "Auto, không có model phù hợp".to_string(),
        Cause::Disabled => "Auto đang tắt".to_string(),
    }
}

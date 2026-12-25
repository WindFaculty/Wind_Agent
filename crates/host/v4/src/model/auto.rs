//! `model.auto.get` and `model.auto.set`: how `auto` chooses a model.

use windagent_api_v4::ns::model::{
    AutoModel, AutoModelCondition, AutoModelMode, AutoModelOtherwise, AutoModelRule,
    AutoModelTiers, CallerKind, DecisionBackend, DecisionBackendRef, ModelAutoSetParams,
    ModelEvent, ModelTopic, TaskKind,
};
use windagent_api_v4::value::SafeU64;
use windagent_gateway_api::CallerKind as AutoCaller;
use windagent_gateway_api::auto_config::{
    Classifier as AutoRoutingClassifier, Condition as AutoRoutingCondition,
    Config as AutoRoutingConfig, Mode as AutoRoutingMode, ModelRef as AutoRoutingModelRef,
    Otherwise as AutoRoutingOtherwise, Rule as AutoRoutingRule, Tiers as AutoRoutingTiers,
};

use super::{Bridge, Result, conflict, error, sync_locked};
use crate::convert;
use windagent_host_base::base::Base;

/// The auto-model view: the saved routing config, or the legacy settings when
/// none was saved yet.
pub(super) fn auto_get(bridge: &Bridge) -> AutoModel {
    auto_model(&bridge.state)
}

pub(super) async fn auto_set(bridge: &Bridge, params: ModelAutoSetParams) -> Result<AutoModel> {
    if params.deadline_ms.get() == 0 {
        return Err(error::invalid(
            "deadline_ms",
            "Thời hạn phân loại phải lớn hơn 0 mili giây.",
        ));
    }
    let expected = params.expected_revision.map(SafeU64::get);
    let config = routing_config(params)?;
    let saved = bridge
        .state
        .save_auto_routing(expected, config)
        .await
        .map_err(|failure| match failure {
            windagent_host_base::auto_routing::AutoRoutingError::Conflict { current_revision } => {
                conflict(
                    &format!(
                        "Cấu hình auto model đã thay đổi (revision hiện tại {current_revision}). Mở lại rồi thử tiếp."
                    ),
                    current_revision,
                )
            }
            windagent_host_base::auto_routing::AutoRoutingError::Invalid(problems) => {
                let (field, reason) = problems
                    .first()
                    .cloned()
                    .unwrap_or_else(|| ("rules".to_string(), "Cấu hình không hợp lệ.".to_string()));
                error::invalid(&field, &reason)
            }
            windagent_host_base::auto_routing::AutoRoutingError::Io(message) => error::internal(message),
        })?;
    let mut guard = bridge.models.lock();
    let model = auto_model_of(&saved);
    // A later save may have come here first; its event must stay the last one.
    let latest = bridge
        .state
        .gateway
        .desired_auto_routing()
        .filter(|config| config.revision > saved.revision)
        .map_or_else(|| model.clone(), |config| auto_model_of(&config));
    bridge
        .hub
        .publish::<ModelTopic>(None, &ModelEvent::AutoModelUpdated(latest));
    sync_locked(bridge, &mut guard);
    drop(guard);
    Ok(model)
}

pub(super) fn auto_model(state: &Base) -> AutoModel {
    if let Some(config) = windagent_host_base::auto_routing::load_auto_routing(
        &windagent_host_base::auto_routing::auto_routing_path(&state.profile_root),
    ) {
        return auto_model_of(&config);
    }
    if let Some(auto) = &state.settings_snapshot().auto_model {
        return AutoModel {
            revision: SafeU64::new(0),
            enabled: true,
            mode: AutoModelMode::Tiers,
            tiers: AutoModelTiers {
                light: auto
                    .tiers
                    .light
                    .iter()
                    .cloned()
                    .map(convert::model_ref)
                    .collect(),
                standard: auto
                    .tiers
                    .standard
                    .iter()
                    .cloned()
                    .map(convert::model_ref)
                    .collect(),
                strong: auto
                    .tiers
                    .strong
                    .iter()
                    .cloned()
                    .map(convert::model_ref)
                    .collect(),
                fallback: Vec::new(),
            },
            rules: Vec::new(),
            otherwise: AutoModelOtherwise::Tiers,
            classifier: auto.classifier.as_ref().map(decision_view),
            deadline_ms: convert::num(auto.deadline_ms),
        };
    }
    AutoModel {
        revision: SafeU64::new(0),
        enabled: true,
        mode: AutoModelMode::Tiers,
        tiers: AutoModelTiers {
            light: Vec::new(),
            standard: Vec::new(),
            strong: Vec::new(),
            fallback: Vec::new(),
        },
        rules: Vec::new(),
        otherwise: AutoModelOtherwise::Tiers,
        classifier: None,
        deadline_ms: SafeU64::new(400),
    }
}

fn auto_model_of(config: &AutoRoutingConfig) -> AutoModel {
    AutoModel {
        revision: SafeU64::new(config.revision),
        enabled: config.enabled,
        mode: match config.mode {
            AutoRoutingMode::Tiers => AutoModelMode::Tiers,
            AutoRoutingMode::Rules => AutoModelMode::Rules,
        },
        tiers: AutoModelTiers {
            light: config.tiers.light.iter().map(model_view).collect(),
            standard: config.tiers.standard.iter().map(model_view).collect(),
            strong: config.tiers.strong.iter().map(model_view).collect(),
            fallback: config.tiers.fallback.iter().map(model_view).collect(),
        },
        rules: config.rules.iter().map(rule_view).collect(),
        otherwise: match &config.otherwise {
            AutoRoutingOtherwise::Tiers => AutoModelOtherwise::Tiers,
            AutoRoutingOtherwise::Model { model_ref } => AutoModelOtherwise::Model {
                model_ref: model_view(model_ref),
            },
        },
        classifier: config.classifier.as_ref().and_then(classifier_view),
        deadline_ms: SafeU64::new(config.deadline_ms),
    }
}

fn model_view(model: &AutoRoutingModelRef) -> windagent_api_v4::value::ModelRef {
    windagent_api_v4::value::ModelRef {
        provider_id: model.provider_id.as_str().into(),
        model_id: model.model_id.as_str().into(),
    }
}

fn rule_view(rule: &AutoRoutingRule) -> AutoModelRule {
    AutoModelRule {
        enabled: rule.enabled,
        when: match &rule.when {
            AutoRoutingCondition::Caller { caller } => AutoModelCondition::Caller {
                caller: caller_view(*caller),
            },
            AutoRoutingCondition::TaskKind { task_kind } => AutoModelCondition::TaskKind {
                task_kind: task_kind_view(*task_kind),
            },
            AutoRoutingCondition::Contains { text } => {
                AutoModelCondition::Contains { text: text.clone() }
            }
            AutoRoutingCondition::TokensOver { tokens } => AutoModelCondition::TokensOver {
                tokens: SafeU64::new(*tokens),
            },
        },
        model_ref: model_view(&rule.model_ref),
    }
}

fn caller_view(caller: AutoCaller) -> CallerKind {
    match caller {
        AutoCaller::Main => CallerKind::Main,
        AutoCaller::Worker => CallerKind::Worker,
        AutoCaller::Assistant => CallerKind::Assistant,
    }
}

fn caller_domain(caller: CallerKind) -> AutoCaller {
    match caller {
        CallerKind::Main => AutoCaller::Main,
        CallerKind::Worker => AutoCaller::Worker,
        CallerKind::Assistant => AutoCaller::Assistant,
    }
}

fn task_kind_view(kind: windagent_gateway_api::auto_config::TaskKind) -> TaskKind {
    use windagent_gateway_api::auto_config::TaskKind as V;
    match kind {
        V::Chat => TaskKind::Chat,
        V::Code => TaskKind::Code,
        V::Edit => TaskKind::Edit,
        V::Research => TaskKind::Research,
        V::Browse => TaskKind::Browse,
    }
}

fn task_kind_domain(kind: TaskKind) -> windagent_gateway_api::auto_config::TaskKind {
    use windagent_gateway_api::auto_config::TaskKind as V;
    match kind {
        TaskKind::Chat => V::Chat,
        TaskKind::Code => V::Code,
        TaskKind::Edit => V::Edit,
        TaskKind::Research => V::Research,
        TaskKind::Browse => V::Browse,
    }
}

fn decision_view(reference: &windagent_gateway_api::DecisionBackendRef) -> DecisionBackendRef {
    DecisionBackendRef {
        backend: match reference.backend {
            windagent_gateway_api::DecisionBackend::Ollama => DecisionBackend::Ollama,
            windagent_gateway_api::DecisionBackend::Openrouter => DecisionBackend::Openrouter,
            windagent_gateway_api::DecisionBackend::Gemini => DecisionBackend::Gemini,
        },
        model: reference.model.clone(),
    }
}

fn classifier_view(classifier: &AutoRoutingClassifier) -> Option<DecisionBackendRef> {
    let backend = match classifier.backend.trim().to_ascii_lowercase().as_str() {
        "ollama" => DecisionBackend::Ollama,
        "openrouter" => DecisionBackend::Openrouter,
        "gemini" => DecisionBackend::Gemini,
        _ => return None,
    };
    Some(DecisionBackendRef {
        backend,
        model: classifier.model.clone(),
    })
}

fn routing_classifier(reference: &DecisionBackendRef) -> AutoRoutingClassifier {
    AutoRoutingClassifier {
        backend: match reference.backend {
            DecisionBackend::Ollama => "ollama",
            DecisionBackend::Openrouter => "openrouter",
            DecisionBackend::Gemini => "gemini",
        }
        .to_string(),
        model: reference.model.clone(),
    }
}

fn routing_ref(model: &windagent_api_v4::value::ModelRef) -> AutoRoutingModelRef {
    AutoRoutingModelRef::new(model.provider_id.0.as_str(), model.model_id.0.as_str())
}

/// `model.auto.set` parameters as the routing config; the caller fills `revision`.
fn routing_config(params: ModelAutoSetParams) -> Result<AutoRoutingConfig> {
    use windagent_api_v4::ns::model::AutoModelMode as Mode;
    let config = AutoRoutingConfig {
        revision: 0,
        enabled: params.enabled,
        mode: match params.mode {
            Mode::Tiers => AutoRoutingMode::Tiers,
            Mode::Rules => AutoRoutingMode::Rules,
        },
        tiers: AutoRoutingTiers {
            light: params.tiers.light.iter().map(routing_ref).collect(),
            standard: params.tiers.standard.iter().map(routing_ref).collect(),
            strong: params.tiers.strong.iter().map(routing_ref).collect(),
            fallback: params.tiers.fallback.iter().map(routing_ref).collect(),
        },
        rules: params
            .rules
            .into_iter()
            .map(|rule| AutoRoutingRule {
                enabled: rule.enabled,
                when: match rule.when {
                    AutoModelCondition::Caller { caller } => AutoRoutingCondition::Caller {
                        caller: caller_domain(caller),
                    },
                    AutoModelCondition::TaskKind { task_kind } => AutoRoutingCondition::TaskKind {
                        task_kind: task_kind_domain(task_kind),
                    },
                    AutoModelCondition::Contains { text } => {
                        AutoRoutingCondition::Contains { text }
                    }
                    AutoModelCondition::TokensOver { tokens } => AutoRoutingCondition::TokensOver {
                        tokens: tokens.get(),
                    },
                },
                model_ref: routing_ref(&rule.model_ref),
            })
            .collect(),
        otherwise: match params.otherwise {
            AutoModelOtherwise::Tiers => AutoRoutingOtherwise::Tiers,
            AutoModelOtherwise::Model { model_ref } => AutoRoutingOtherwise::Model {
                model_ref: routing_ref(&model_ref),
            },
        },
        classifier: params.classifier.as_ref().map(routing_classifier),
        deadline_ms: params.deadline_ms.get(),
    };
    Ok(config)
}

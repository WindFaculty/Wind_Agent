//! Model port adapter over the model gateway + static catalog.
//!
//! This is the only place that knows about concrete providers. The gateway
//! keeps owning routing/retry/fallback/parsing; the adapter only converts its
//! vocabulary into the agent-owned types and preserves the G03 crash points.

use std::sync::Arc;
use wind_agent::ports::model_port::{
    AttemptSummary, ConsumeOutcome as AgentConsumeOutcome, ModelError, ModelOutcome, ModelPort,
    ModelStreamConsumer, PricingInfo, ResolvedModelInfo,
};
use wind_kernel::{ErrorCode, RuntimeError};
use wind_model::application::{
    AttemptRecord, ConsumeOutcome, GatewayConsumer, GatewayError, ModelGatewayService,
};
use wind_model::catalog::StaticModelCatalog;
use wind_model::domain::{CancelToken, ModelRequest, ModelStreamEvent, ProviderError};
use wind_platform::database::{crash_if, FaultPoint};

pub struct GatewayModelPort {
    gateway: Arc<ModelGatewayService>,
    catalog: Arc<StaticModelCatalog>,
}

impl GatewayModelPort {
    pub fn new(gateway: Arc<ModelGatewayService>, catalog: Arc<StaticModelCatalog>) -> Self {
        Self { gateway, catalog }
    }
}

impl ModelPort for GatewayModelPort {
    fn resolve(&self, model_id: &str) -> Result<ResolvedModelInfo, RuntimeError> {
        let resolved = self.catalog.resolve(model_id).map_err(|error| {
            RuntimeError::new(
                ErrorCode::CapabilityUnsupported,
                error.to_string(),
                "corr_agent",
            )
        })?;
        Ok(ResolvedModelInfo {
            model_id: resolved.model.model_id,
            provider_id: resolved.provider.provider_id,
            provider_model_id: resolved.model.provider_model_id,
            context_limit: resolved.model.context_limit,
        })
    }

    fn instance_id_for_model(&self, model_id: &str) -> Option<String> {
        self.gateway
            .instances()
            .find(|instance| {
                self.catalog
                    .resolve(&instance.model_id)
                    .map(|candidate| candidate.model.model_id == model_id)
                    .unwrap_or(false)
            })
            .map(|instance| instance.instance_id.to_string())
    }

    fn pricing(&self, model_id: &str) -> Option<PricingInfo> {
        self.catalog
            .model(model_id)
            .and_then(|model| model.pricing.as_ref())
            .map(|pricing| PricingInfo {
                source: pricing.source.clone(),
                version: pricing.version.clone(),
            })
    }

    fn stream(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        let mut bridge = ConsumerBridge {
            sink: consumer,
            first_token_armed: false,
        };
        match self.gateway.stream(request, &mut bridge, cancel) {
            Ok(outcome) => {
                // Crash C: provider completed, before the final result commit.
                crash_if(FaultPoint::AfterProviderCompleted);
                Ok(ModelOutcome {
                    response: outcome.response,
                    instance_id: outcome.instance_id,
                    attempts: attempt_summaries(&outcome.attempts),
                    committed: outcome.committed,
                })
            }
            Err(error) => Err(ModelError {
                error: error.error,
                committed: error.committed,
                commitment_reason: error.commitment_reason,
                attempts: attempt_summaries(&error.attempts),
            }),
        }
    }
}

/// Bridges the gateway consumer vocabulary to the agent consumer and injects
/// the `after_first_model_token` crash point.
struct ConsumerBridge<'a> {
    sink: &'a mut dyn ModelStreamConsumer,
    first_token_armed: bool,
}

impl GatewayConsumer for ConsumerBridge<'_> {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { .. } = event {
            if !self.first_token_armed {
                self.first_token_armed = true;
                crash_if(FaultPoint::AfterFirstModelToken);
            }
        }
        let outcome = self.sink.on_event(event)?;
        Ok(match outcome {
            AgentConsumeOutcome::Continue => ConsumeOutcome::Continue,
            AgentConsumeOutcome::Stop => ConsumeOutcome::Stop,
        })
    }
}

fn attempt_summaries(attempts: &[AttemptRecord]) -> Vec<AttemptSummary> {
    attempts
        .iter()
        .map(|attempt| AttemptSummary {
            instance_id: attempt.instance_id.clone(),
            model_id: attempt.model_id.clone(),
            provider_id: attempt.provider_id.clone(),
            attempt: attempt.attempt,
            committed: attempt.committed,
            error: attempt.error.clone(),
            elapsed_ms: attempt.elapsed_ms,
            fallback: attempt.fallback,
        })
        .collect()
}

/// Map a gateway error into its runtime shape (kept for callers that still
/// hold the concrete gateway error type).
pub fn gateway_error_to_runtime(error: &GatewayError, correlation_id: &str) -> RuntimeError {
    error.to_runtime_error(correlation_id)
}

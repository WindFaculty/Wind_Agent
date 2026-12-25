//! Where a finished model call goes: the call log, the session that made it and
//! the clients.

use std::sync::Arc;

use tokio::sync::mpsc;
use windagent_agent_api::wire::WireCode as _;
use windagent_gateway_api::{
    ApiCallLogEntry, ApiCallSource, CatalogChanged, GatewayEvent, UsageRecorded, UsageSource,
};
use windagent_types::SafeU64;

use windagent_host_sessions::sessions::Sessions;

pub(super) async fn route(state: Arc<Sessions>, mut events: mpsc::UnboundedReceiver<GatewayEvent>) {
    while let Some(event) = events.recv().await {
        let (record, cost_usd, is_final) = match event {
            GatewayEvent::Usage {
                record,
                cost_usd,
                is_final,
            } => (record, cost_usd, is_final),
            GatewayEvent::CatalogChanged => {
                state.events.emit(CatalogChanged).await;
                continue;
            }
            GatewayEvent::Snapshot(_) | GatewayEvent::Diagnostic(_) | GatewayEvent::Secret(_) => {
                continue;
            }
        };
        let mapped_session = record.session_id.clone().or_else(|| {
            state
                .usage_calls
                .lock()
                .ok()
                .and_then(|calls| calls.get(&record.call_id).cloned())
        });
        let cache_total = match (record.cache_read_tokens, record.cache_write_tokens) {
            (Some(r), Some(w)) => Some(SafeU64::saturating(r.saturating_add(w))),
            (Some(r), None) => Some(SafeU64::saturating(r)),
            (None, Some(w)) => Some(SafeU64::saturating(w)),
            (None, None) => None,
        };
        let source = match record.source {
            UsageSource::ExternalAgent => ApiCallSource::ExternalAgent,
            UsageSource::Internal => {
                if mapped_session.is_some() {
                    ApiCallSource::Internal
                } else {
                    ApiCallSource::System
                }
            }
        };
        let error_code = record.error.as_ref().map(|code| code.as_str().to_string());
        let error_message = record.error_detail.clone().or_else(|| {
            record
                .error
                .as_ref()
                .map(|code| code.error_code().default_message().to_string())
        });
        state.record_api_call(ApiCallLogEntry {
            call_id: record.call_id.clone(),
            provider_id: record.provider_id.clone(),
            model_id: record.model_id.clone(),
            protocol: record.protocol,
            source,
            session_id: mapped_session.clone(),
            turn_id: record.turn_id.clone(),
            started_ms: SafeU64::saturating(record.started_ms),
            ended_ms: Some(SafeU64::saturating(record.ended_ms)),
            duration_ms: Some(SafeU64::saturating(
                record.ended_ms.saturating_sub(record.started_ms),
            )),
            first_byte_ms: record.first_byte_ms.map(SafeU64::saturating),
            input_tokens: record.input_tokens.map(SafeU64::saturating),
            output_tokens: record.output_tokens.map(SafeU64::saturating),
            reasoning_tokens: record.reasoning_tokens.map(SafeU64::saturating),
            cache_tokens: cache_total,
            cost_usd,
            ok: record.error.is_none(),
            error_code,
            error: error_message,
        });
        if is_final {
            if record.source == UsageSource::ExternalAgent {
                if let (Some(session_id), Some(turn_id)) = (&record.session_id, &record.turn_id)
                    && let Some(actor) = state.session(session_id)
                {
                    let _ = actor
                        .session
                        .persist_external_model_call(&record, turn_id)
                        .await;
                    actor.notify_index();
                }
            } else if let Some(session_id) = mapped_session
                && let Some(actor) = state.session(&session_id)
            {
                actor.notify_index();
            }
        }
        state
            .events
            .emit(UsageRecorded {
                call_id: record.call_id.clone(),
                is_final,
            })
            .await;
    }
}

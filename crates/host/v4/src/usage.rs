//! `usage.*`: the dashboard summary, the call log and budgets.

use std::sync::Arc;
use std::time::Duration;

use windagent_api_v4::error::ErrorCode as V4Code;
use windagent_api_v4::ns::model::{ModelEvent, ModelTopic, TaskKind};
use windagent_api_v4::ns::session::{RoutingCause, TokenUsage};
use windagent_api_v4::ns::usage::{
    BudgetPeriod, BudgetScope, BudgetState, CallRouting, Caller, UsageBudget, UsageBudgetGet,
    UsageBudgetGetResult, UsageCall, UsageCallList, UsageCallListParams, UsageCallListResult,
    UsageDayTotals, UsageModelTotals, UsageProviderTotals, UsageSummary, UsageSummaryParams,
    UsageSummaryResult, UsageTotals,
};
use windagent_api_v4::value::{
    BudgetId, CallId, Cursor, ModelId, ProviderId, SafeU64, SessionId, TurnId,
};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};
use windagent_host_base::usage_ledger;
use windagent_host_base::usage_ledger::{UsageCallRecord, UsageCaller, UsageTokens};

/// How often a call that just ended is looked for in the ledger, and for how long.
const LEDGER_POLL: Duration = Duration::from_millis(50);
const LEDGER_WAIT: Duration = Duration::from_secs(5);

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<UsageSummary, _, _>(|b, p| async move { summary(&b, p).await });
    router.handle::<UsageCallList, _, _>(|b, p| async move { call_list(&b, p).await });
    router.handle::<UsageBudgetGet, _, _>(|b, _| async move { budgets(&b).await });
}

async fn summary(bridge: &Bridge, params: UsageSummaryParams) -> Result<UsageSummaryResult> {
    if params.to_ms.get() < params.from_ms.get() {
        return Err(error::invalid(
            "to_ms",
            "Thời điểm kết thúc phải sau thời điểm bắt đầu.",
        ));
    }
    let offset = params.utc_offset_minutes.unwrap_or(0);
    if !(-14 * 60..=14 * 60).contains(&offset) {
        return Err(error::invalid(
            "utc_offset_minutes",
            "Độ lệch múi giờ phải nằm trong khoảng -840 đến 840 phút.",
        ));
    }
    let watermark = bridge.hub.watermark::<ModelTopic>(None);
    let summary = usage_ledger::usage_summary(
        &bridge.state,
        params.from_ms.get(),
        params.to_ms.get(),
        offset,
    )
    .await
    .map_err(error::from_code)?;
    Ok(UsageSummaryResult {
        totals: totals(summary.totals),
        days: summary
            .days
            .into_iter()
            .map(|(day, bucket)| UsageDayTotals {
                day,
                totals: totals(bucket),
            })
            .collect(),
        providers: summary
            .providers
            .into_iter()
            .map(|(provider_id, bucket)| UsageProviderTotals {
                provider_id: provider_id.0.into(),
                totals: totals(bucket),
            })
            .collect(),
        models: summary
            .models
            .into_iter()
            .map(|(provider_id, model_id, bucket)| UsageModelTotals {
                provider_id: provider_id.0.into(),
                model_id: model_id.0.into(),
                totals: totals(bucket),
            })
            .collect(),
        watermark,
    })
}

async fn call_list(bridge: &Bridge, params: UsageCallListParams) -> Result<UsageCallListResult> {
    if params.to_ms.get() < params.from_ms.get() {
        return Err(error::invalid(
            "to_ms",
            "Thời điểm kết thúc phải bắt đầu bằng hoặc sau thời điểm bắt đầu.",
        ));
    }
    let watermark = bridge.hub.watermark::<ModelTopic>(None);
    let query = usage_ledger::UsageCallQuery {
        from_ms: params.from_ms.get(),
        to_ms: params.to_ms.get(),
        provider_id: params
            .provider_id
            .map(|id| windagent_types::ProviderId::from(id.0.as_str())),
        model_id: params
            .model_id
            .map(|id| windagent_types::ModelId::from(id.0.as_str())),
        session_id: params
            .session_id
            .map(|id| windagent_types::SessionId::from(id.0.as_str())),
        ok: params.ok,
        cursor: params.cursor.map(|cursor| cursor.0),
        limit: params.limit,
    };
    let page = usage_ledger::usage_call_list(&bridge.state, query)
        .await
        .map_err(|code| match code {
            windagent_types::ErrorCode::InvalidParams => {
                error::invalid("cursor", "Vị trí trong danh sách không hợp lệ.")
            }
            code => error::from_code(code),
        })?;
    Ok(UsageCallListResult {
        items: page.items.into_iter().map(call).collect(),
        next_cursor: page.next_cursor.map(Cursor::from),
        total: SafeU64::new(page.total),
        errors: SafeU64::new(page.errors),
        watermark,
    })
}

async fn budgets(bridge: &Bridge) -> Result<UsageBudgetGetResult> {
    let listed = bridge
        .state
        .gateway
        .budget_status()
        .await
        .map_err(error::from_failure)?;
    Ok(UsageBudgetGetResult {
        items: listed
            .into_iter()
            .map(|budget| UsageBudget {
                budget_id: BudgetId::from(budget.id),
                scope: match budget.scope {
                    windagent_gateway_api::BudgetScope::Total => BudgetScope::Total,
                    windagent_gateway_api::BudgetScope::Provider => BudgetScope::Provider,
                    windagent_gateway_api::BudgetScope::Background => BudgetScope::Background,
                    windagent_gateway_api::BudgetScope::Department => BudgetScope::Department,
                    windagent_gateway_api::BudgetScope::Project => BudgetScope::Project,
                    windagent_gateway_api::BudgetScope::Employee => BudgetScope::Employee,
                    windagent_gateway_api::BudgetScope::Task => BudgetScope::Task,
                },
                provider_id: budget.provider_id.map(|id| id.0.into()),
                scope_id: budget.scope_id,
                period: match budget.period {
                    windagent_gateway_api::BudgetPeriod::Day => BudgetPeriod::Day,
                    windagent_gateway_api::BudgetPeriod::Month => BudgetPeriod::Month,
                },
                limit_usd: budget.limit_usd,
                spent_usd: budget.spent_usd,
                reserved_usd: budget.reserved_usd,
                state: match budget.state {
                    windagent_gateway_api::BudgetState::Ok => BudgetState::Ok,
                    windagent_gateway_api::BudgetState::Warn => BudgetState::Warn,
                    windagent_gateway_api::BudgetState::Exceeded => BudgetState::Exceeded,
                },
            })
            .collect(),
    })
}

fn totals(bucket: usage_ledger::UsageTotals) -> UsageTotals {
    UsageTotals {
        calls: SafeU64::new(bucket.calls),
        errors: SafeU64::new(bucket.errors),
        error_rate: bucket.error_rate,
        tokens: tokens(bucket.tokens),
        cost_usd: bucket.cost_usd,
    }
}

fn tokens(usage: UsageTokens) -> TokenUsage {
    TokenUsage {
        input_tokens: SafeU64::new(usage.input_tokens),
        output_tokens: SafeU64::new(usage.output_tokens),
        reasoning_tokens: SafeU64::new(usage.reasoning_tokens),
        cached_tokens: SafeU64::new(usage.cached_tokens),
    }
}

fn caller(caller: UsageCaller) -> Caller {
    match caller {
        UsageCaller::Main => Caller::Main,
        UsageCaller::Worker { name } => Caller::Worker { name },
        UsageCaller::Assistant => Caller::Assistant,
        UsageCaller::System => Caller::System,
    }
}

fn task_kind(raw: Option<&str>) -> Option<TaskKind> {
    Some(match raw?.trim().to_ascii_lowercase().as_str() {
        "chat" => TaskKind::Chat,
        "code" => TaskKind::Code,
        "edit" => TaskKind::Edit,
        "research" => TaskKind::Research,
        "browse" => TaskKind::Browse,
        _ => return None,
    })
}

fn routing(cause: &str) -> RoutingCause {
    match cause.trim().to_ascii_lowercase().as_str() {
        "auto" => RoutingCause::Auto,
        "failover" => RoutingCause::Failover,
        "budget_downgrade" => RoutingCause::BudgetDowngrade,
        "escalation" => RoutingCause::Escalation,
        _ => RoutingCause::Auto,
    }
}

fn call(record: UsageCallRecord) -> UsageCall {
    let error_code = record.error_code.as_deref().and_then(error_code);
    UsageCall {
        call_id: CallId::from(record.call_id.0),
        provider_id: ProviderId::from(record.provider_id.0),
        model_id: ModelId::from(record.model_id.0),
        protocol: record.protocol.map(convert::protocol),
        caller: caller(record.caller),
        task_kind: task_kind(record.task_kind.as_deref()),
        session_id: record.session_id.map(|id| into_session(&id.0)),
        turn_id: record.turn_id.map(|id| TurnId::from(id.0)),
        routing: record.routing.map(|routing_value| CallRouting {
            cause: routing(&routing_value.cause),
            note: routing_value.note,
        }),
        attempts: record
            .attempts
            .into_iter()
            .map(convert::model_ref)
            .collect(),
        started_ms: SafeU64::new(record.started_ms),
        ended_ms: record.ended_ms.map(SafeU64::new),
        duration_ms: record.duration_ms.map(SafeU64::new),
        first_byte_ms: record.first_byte_ms.map(SafeU64::new),
        usage: record.tokens.map(tokens),
        cost_usd: record.cost_usd,
        ok: record.ok,
        error_code,
        error: record.error,
    }
}

fn into_session(value: &str) -> SessionId {
    SessionId::from(value)
}

/// Maps an error name from the ledger or a probe result to a v4 error code.
fn error_code(raw: &str) -> Option<V4Code> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rate_limited" | "provider_rate_limited" => Some(V4Code::ProviderRateLimited),
        "auth" | "provider_auth" => Some(V4Code::ProviderAuth),
        "timeout" => Some(V4Code::Timeout),
        "network_skipped" => None,
        other => serde_json::from_value(serde_json::Value::String(other.to_string())).ok(),
    }
}

/// `usage.recorded` on topic `model`: the call ended and is in the ledger.
///
/// The session that made the call writes it to the ledger a moment after the
/// gateway reports it. Clients load their totals again on this event, so it
/// waits for that, without holding up the events behind it.
pub(super) async fn recorded(bridge: &Arc<Bridge>, call_id: &windagent_types::CallId) {
    if publish_from_ledger(bridge, call_id).await {
        return;
    }
    let (bridge, call_id) = (Arc::clone(bridge), call_id.clone());
    tokio::spawn(async move {
        let written = async {
            loop {
                tokio::time::sleep(LEDGER_POLL).await;
                if publish_from_ledger(&bridge, &call_id).await {
                    break;
                }
            }
        };
        let late = tokio::select! {
            waited = tokio::time::timeout(LEDGER_WAIT, written) => waited.is_err(),
            () = bridge.stop.cancelled() => false,
        };
        // A call that no session keeps is only known from memory.
        if late
            && let Some(entry) = bridge
                .state
                .recent_api_calls_snapshot()
                .iter()
                .find(|entry| entry.call_id == call_id)
        {
            publish(&bridge, entry_call(entry));
        }
    });
}

/// Returns `false` when the ledger does not have the call yet.
async fn publish_from_ledger(bridge: &Bridge, call_id: &windagent_types::CallId) -> bool {
    let id = call_id.as_str().to_string();
    let row = bridge
        .state
        .index
        .reader(move |reader| reader.model_call_by_id(&id))
        .await;
    let Ok(Some(row)) = row else {
        return false;
    };
    publish(
        bridge,
        call(usage_ledger::call_from_row(&bridge.state, &row).await),
    );
    true
}

fn publish(bridge: &Bridge, call: UsageCall) {
    bridge
        .hub
        .publish::<ModelTopic>(None, &ModelEvent::UsageRecorded(call));
}

fn entry_call(entry: &windagent_gateway_api::ApiCallLogEntry) -> UsageCall {
    let caller = match entry.source {
        windagent_gateway_api::ApiCallSource::Probe
        | windagent_gateway_api::ApiCallSource::Catalog
        | windagent_gateway_api::ApiCallSource::System => Caller::System,
        windagent_gateway_api::ApiCallSource::ExternalAgent => Caller::Worker {
            name: "external agent".to_string(),
        },
        windagent_gateway_api::ApiCallSource::Internal => Caller::Main,
    };
    let usage =
        (entry.input_tokens.is_some() || entry.output_tokens.is_some()).then(|| TokenUsage {
            input_tokens: entry.input_tokens.map_or(SafeU64::new(0), convert::num),
            output_tokens: entry.output_tokens.map_or(SafeU64::new(0), convert::num),
            reasoning_tokens: entry.reasoning_tokens.map_or(SafeU64::new(0), convert::num),
            cached_tokens: entry.cache_tokens.map_or(SafeU64::new(0), convert::num),
        });
    UsageCall {
        call_id: CallId::from(entry.call_id.0.clone()),
        provider_id: ProviderId::from(entry.provider_id.0.clone()),
        model_id: ModelId::from(entry.model_id.0.clone()),
        protocol: entry.protocol.map(convert::protocol),
        caller,
        task_kind: None,
        session_id: entry.session_id.as_ref().map(|id| into_session(&id.0)),
        turn_id: entry.turn_id.as_ref().map(|id| TurnId::from(id.0.clone())),
        routing: None,
        attempts: Vec::new(),
        started_ms: convert::num(entry.started_ms),
        ended_ms: entry.ended_ms.map(convert::num),
        duration_ms: entry.duration_ms.map(convert::num),
        first_byte_ms: entry.first_byte_ms.map(convert::num),
        usage,
        cost_usd: entry.cost_usd.clone(),
        ok: entry.ok,
        error_code: entry.error_code.as_deref().and_then(error_code),
        error: entry.error.clone(),
    }
}

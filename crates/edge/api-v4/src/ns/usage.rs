//! Usage accounting: cost and token totals, the call log and budgets.

use windagent_api_macros::dto;

use crate::error::ErrorCode;
use crate::ns::model::{Protocol, TaskKind};
use crate::ns::session::{RoutingCause, TokenUsage};
use crate::value::{
    BudgetId, CallId, Cursor, Empty, ModelId, ModelRef, ProviderId, SafeU64, SessionId, TurnId,
    Watermark,
};

crate::methods! {
    group B;
    /// Totals of cost, tokens, calls and failures by day, provider and model for a time range.
    query "usage.summary" UsageSummary(UsageSummaryParams) -> UsageSummaryResult, v3 ["usage/summary"];
    /// Lists recorded model calls, newest first.
    query "usage.call.list" UsageCallList(UsageCallListParams) -> UsageCallListResult, v3 ["usage/calls"];
    /// Reads each budget with its limit, spend and state.
    query "usage.budget.get" UsageBudgetGet(Empty) -> UsageBudgetGetResult, v3 ["budgets/status"];
}

#[dto]
pub struct UsageSummaryParams {
    /// Start of the range, Unix milliseconds, inclusive.
    pub from_ms: SafeU64,
    /// End of the range, Unix milliseconds, exclusive.
    pub to_ms: SafeU64,
    /// Minutes east of UTC for day boundaries; UTC when omitted.
    pub utc_offset_minutes: Option<i32>,
}

#[dto]
pub struct UsageTotals {
    pub calls: SafeU64,
    /// Calls that ended with an error.
    pub errors: SafeU64,
    /// Failed calls divided by `calls`, 0 to 1; 0 when there are no calls.
    pub error_rate: f64,
    pub tokens: TokenUsage,
    /// Decimal string in US dollars, such as `"1.42"`.
    pub cost_usd: String,
}

#[dto]
pub struct UsageDayTotals {
    /// Day in `YYYY-MM-DD`, in the offset from `utc_offset_minutes` (UTC by default).
    pub day: String,
    pub totals: UsageTotals,
}

#[dto]
pub struct UsageProviderTotals {
    pub provider_id: ProviderId,
    pub totals: UsageTotals,
}

#[dto]
pub struct UsageModelTotals {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub totals: UsageTotals,
}

#[dto]
pub struct UsageSummaryResult {
    pub totals: UsageTotals,
    /// One entry per day, oldest first.
    pub days: Vec<UsageDayTotals>,
    /// One entry per provider.
    pub providers: Vec<UsageProviderTotals>,
    /// One entry per provider and model.
    pub models: Vec<UsageModelTotals>,
    /// Position in topic `model`.
    pub watermark: Watermark,
}

/// Who made the call.
#[dto(tag = "kind")]
pub enum Caller {
    /// The main agent of a session.
    Main,
    /// A worker; `name` is the worker's title.
    Worker { name: String },
    Assistant,
    /// Host work such as timers, probes and catalogue refreshes.
    System,
}

#[dto]
pub struct CallRouting {
    pub cause: RoutingCause,
    /// Why this model was chosen, in Vietnamese.
    pub note: Option<String>,
}

#[dto]
pub struct UsageCall {
    pub call_id: CallId,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Option<Protocol>,
    pub caller: Caller,
    /// Kind of task the turn was doing; omitted when the turn was not classified.
    pub task_kind: Option<TaskKind>,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    /// Why this model was chosen; omitted for calls that do not come from model selection.
    pub routing: Option<CallRouting>,
    /// Models tried in order; empty when the host did not record them.
    pub attempts: Vec<ModelRef>,
    pub started_ms: SafeU64,
    pub ended_ms: Option<SafeU64>,
    pub duration_ms: Option<SafeU64>,
    /// Time from sending the request to the first streamed byte.
    pub first_byte_ms: Option<SafeU64>,
    /// Omitted when the provider did not report usage.
    pub usage: Option<TokenUsage>,
    /// Decimal string in US dollars; omitted when the price is unknown.
    pub cost_usd: Option<String>,
    pub ok: bool,
    pub error_code: Option<ErrorCode>,
    /// Failure detail, in Vietnamese.
    pub error: Option<String>,
}

#[dto]
pub struct UsageCallListParams {
    /// Start of the range, Unix milliseconds, inclusive.
    pub from_ms: SafeU64,
    /// End of the range, Unix milliseconds, exclusive.
    pub to_ms: SafeU64,
    pub provider_id: Option<ProviderId>,
    pub model_id: Option<ModelId>,
    pub session_id: Option<SessionId>,
    /// `true` for successful calls only, `false` for failed calls only; both when omitted.
    pub ok: Option<bool>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct UsageCallListResult {
    pub items: Vec<UsageCall>,
    pub next_cursor: Option<Cursor>,
    /// Calls matching the filters in the whole range, not only this page.
    pub total: SafeU64,
    /// Failed calls among them.
    pub errors: SafeU64,
    /// Position in topic `model`.
    pub watermark: Watermark,
}

#[dto]
pub enum BudgetScope {
    Total,
    Provider,
    /// Only calls tagged as background work count.
    Background,
    /// Company tier scopes; match `scope_id`.
    Department,
    Project,
    Employee,
    Task,
}

#[dto]
pub enum BudgetPeriod {
    Day,
    Month,
}

#[dto]
pub enum BudgetState {
    Ok,
    Warn,
    Exceeded,
}

#[dto]
pub struct UsageBudget {
    pub budget_id: BudgetId,
    pub scope: BudgetScope,
    pub provider_id: Option<ProviderId>,
    /// Company tier id for department, project, employee and task scopes.
    pub scope_id: Option<String>,
    pub period: BudgetPeriod,
    /// Decimal string in US dollars.
    pub limit_usd: String,
    /// Decimal string in US dollars.
    pub spent_usd: String,
    /// Decimal string in US dollars held for calls in flight.
    pub reserved_usd: String,
    pub state: BudgetState,
}

#[dto]
pub struct UsageBudgetGetResult {
    pub items: Vec<UsageBudget>,
}

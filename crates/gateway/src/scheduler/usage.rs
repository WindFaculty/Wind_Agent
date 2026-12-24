//! Usage accounting, attribution và tiện ích thời gian/retry dùng chung.

use super::candidates::*;
use super::*;

/// Origin of a gateway call for usage accounting and audit (DES-G4-022).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    #[default]
    Internal,
    ExternalAgent,
}

impl UsageSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ExternalAgent => "external_agent",
        }
    }
}

/// Optional attribution attached to a gateway call (used by the loopback
/// gateway to attribute external-agent calls to a child session and turn).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallMeta {
    pub source: UsageSource,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub call_id: CallId,
    pub source: UsageSource,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Option<Protocol>,
    pub started_ms: u64,
    pub first_byte_ms: Option<u64>,
    pub ended_ms: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub error: Option<CallFailure>,
    pub error_detail: Option<String>,
}

/// Receives exactly one record per gateway call, whatever its outcome.
pub trait UsageSink: Send + Sync {
    fn record(&self, record: UsageRecord);

    /// Called immediately when an intermediate attempt fails before the call
    /// finishes (e.g. a pre-first-byte timeout or 429 that triggers a retry or
    /// failover), so live API call logs stay consistent with circuit-breaker
    /// health transitions without duplicating the final `UsageRecord`.
    fn record_attempt(&self, _record: UsageRecord) {}
}

#[derive(Debug, Default)]
pub struct NoopUsageSink;

impl UsageSink for NoopUsageSink {
    fn record(&self, _record: UsageRecord) {}
}

pub(super) struct CallContext<'a> {
    pub(super) cancel: &'a CancellationToken,
    pub(super) sender: &'a mpsc::UnboundedSender<Result<ModelEvent, GatewayError>>,
    pub(super) meta: CallMeta,
    pub(super) attempt_seq: u32,
    pub(super) usage: UsageAccumulator,
    pub(super) first_byte_ms: Option<u64>,
    pub(super) rate_limit_sample: Option<(ProviderId, ModelId, u64)>,
    /// TextDelta khác rỗng, tool-call delta, hoặc Finish đã được emit.
    /// Các event này đã tới caller nên không rút lại được khi chuyển candidate.
    pub(super) emitted_text_tool_or_finish: bool,
    pub(super) started: Instant,
    pub(super) budget_started: tokio::time::Instant,
}

impl CallContext<'_> {
    /// Chuyển candidate sau lỗi transient kể cả khi byte đầu tiên đã tới,
    /// nhưng chỉ khi mới emit metadata/usage/reasoning. Agent loop chỉ thực
    /// thi tool sau khi stream kết thúc, song text đã stream thẳng ra UI và
    /// tool-call delta đã được forward nên không thể discard an toàn.
    pub(super) fn can_failover_after_error(&self, error: &GatewayError) -> bool {
        !self.emitted_text_tool_or_finish && !self.cancel.is_cancelled() && error.is_failoverable()
    }
}

/// Event chặn failover giữa stream: text/tool-call đã forward tới caller (và
/// Finish, tức nội dung coi như đã chốt) không thể bị thay bằng bản restart.
pub(super) fn event_blocks_failover(event: &ModelEvent) -> bool {
    match event {
        ModelEvent::TextDelta(text) => !text.is_empty(),
        ModelEvent::ToolCallStart { .. } | ModelEvent::ToolCallArgsDelta { .. } => true,
        ModelEvent::Finish { .. } => true,
        ModelEvent::Rerouted { .. }
        | ModelEvent::Retrying { .. }
        | ModelEvent::Started { .. }
        | ModelEvent::ReasoningDelta { .. }
        | ModelEvent::Usage(_) => false,
    }
}

#[derive(Default)]
pub(super) struct UsageAccumulator {
    pub(super) seen: bool,
    pub(super) usage: Usage,
}

impl UsageAccumulator {
    pub(super) fn observe(&mut self, event: &ModelEvent) {
        if let ModelEvent::Usage(usage) = event {
            self.seen = true;
            self.usage.merge(usage);
        }
    }
}

pub(super) fn estimate_input_tokens(req: &ModelRequest) -> u64 {
    let mut bytes = req.system.len();
    for message in &req.messages {
        for part in &message.parts {
            bytes += match part {
                crate::types::Part::Text(text) => text.len(),
                crate::types::Part::Reasoning { text, .. } => text.len(),
                crate::types::Part::ToolCall { arguments_json, .. } => arguments_json.len(),
                crate::types::Part::ToolResult { content, .. } => content.len(),
                crate::types::Part::Image { .. } => 1024,
            };
        }
    }
    for tool in &req.tools {
        bytes = bytes
            .saturating_add(tool.name.len())
            .saturating_add(tool.description.len())
            .saturating_add(tool.parameters.to_string().len());
    }
    (bytes / 4).max(1) as u64
}

/// Stable conversation identifier for OpenCode's `x-opencode-session` header.
/// Uses the host session ID when available; otherwise hashes the first user
/// message (or call ID) so every turn of a conversation stays sticky.
pub(super) fn opencode_session_id(meta: &CallMeta, req: &ModelRequest) -> String {
    if let Some(session_id) = &meta.session_id {
        let trimmed = session_id.as_str().trim();
        if !trimmed.is_empty() {
            return format!("wa-{trimmed}");
        }
    }
    let first_user = req
        .messages
        .iter()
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
        .filter(|text| !text.is_empty());
    let seed = first_user.as_deref().unwrap_or(req.call_id.as_str());
    let (h1, h2) = fnv1a_128(seed.as_bytes());
    format!("wa-{h1:016x}{h2:016x}")
}

pub(super) fn fnv1a_128(bytes: &[u8]) -> (u64, u64) {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0xaf63_dc4c_8601_ec8c;
    for (idx, &byte) in bytes.iter().enumerate() {
        a ^= u64::from(byte);
        a = a.wrapping_mul(PRIME);
        b ^= u64::from(byte).wrapping_add(idx as u64);
        b = b.wrapping_mul(PRIME);
    }
    (a, b)
}

pub(super) fn retry_delay(error: &GatewayError, attempt: u32) -> Duration {
    match error {
        GatewayError::RateLimited { retry_after }
        | GatewayError::QuotaExceeded { retry_after, .. } => *retry_after,
        GatewayError::Overloaded {
            retry_after: Some(delay),
        } => *delay,
        _ => RETRY_DELAYS
            .get(attempt.saturating_sub(1) as usize)
            .copied()
            .unwrap_or(Duration::from_secs(45)),
    }
}

pub(super) fn retry_delay_with_budget(
    error: &GatewayError,
    attempt: u32,
    base: Duration,
    cap: Duration,
) -> Duration {
    match error {
        GatewayError::RateLimited { retry_after }
        | GatewayError::QuotaExceeded { retry_after, .. } => *retry_after,
        GatewayError::Overloaded {
            retry_after: Some(delay),
        } => *delay,
        _ => exponential_full_jitter(base, cap, attempt),
    }
}

pub(super) fn exponential_full_jitter(base: Duration, cap: Duration, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(30);
    let ceiling_ns = base
        .as_nanos()
        .saturating_mul(1u128 << shift)
        .min(cap.as_nanos())
        .min(u128::from(u64::MAX));
    if ceiling_ns == 0 {
        return Duration::ZERO;
    }
    let jitter_ns = u128::from(random_u64()) % ceiling_ns.saturating_add(1);
    Duration::from_nanos(u64::try_from(jitter_ns).unwrap_or(u64::MAX))
}

pub(super) fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        u64::from_le_bytes(bytes)
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        (nanos as u64) ^ ((nanos >> 64) as u64)
    }
}

pub(super) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub(super) fn elapsed_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Inner {
    pub(super) fn budget_exceeded(
        &self,
        provider_id: &ProviderId,
        extra_micros: u64,
        background: bool,
        spend_scope: Option<&SpendScope>,
        exemptions: &[String],
    ) -> Option<Budget> {
        let budgets = self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budget_denied(
            &budgets,
            self.ledger.as_ref(),
            provider_id,
            background,
            spend_scope,
            extra_micros,
            exemptions,
        )
    }

    /// Atomically checks all applicable budgets and reserves the estimate on
    /// each of them under one admission lock. Free/local models never touch
    /// the budget ledger.
    pub(super) fn admit_and_reserve(
        &self,
        candidate: &Candidate,
        req: &ModelRequest,
        input_tokens: u64,
        max_output: u64,
    ) -> Result<Reservation, Budget> {
        let mut reservation = Reservation::default();
        if candidate.free || candidate.reference.provider_id.as_str() == CODEX_PROVIDER_ID {
            return Ok(reservation);
        }
        let estimate = candidate
            .price
            .map_or(0, |price| price.estimate_micros(input_tokens, max_output));
        let _admission = self
            .admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let budgets = self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(budget) = budget_denied(
            &budgets,
            self.ledger.as_ref(),
            &candidate.reference.provider_id,
            req.background,
            req.spend_scope.as_ref(),
            estimate,
            &req.budget_exemptions,
        ) {
            return Err(budget);
        }
        reservation.set_micros(estimate);
        for budget in budgets.iter() {
            if !budget_applies(
                budget,
                &candidate.reference.provider_id,
                req.background,
                req.spend_scope.as_ref(),
            ) {
                continue;
            }
            let key = period_key(budget.period);
            reservation.push(self.ledger.reserve(&budget.id, &key, estimate));
        }
        Ok(reservation)
    }
}

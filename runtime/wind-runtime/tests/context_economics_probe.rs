//! Phase D "context economics" probe — measurement only, no strategy change.
//!
//! Run it with ONE command:
//!
//! ```text
//! cargo test -p wind-runtime --test context_economics_probe -- --nocapture --test-threads=1
//! ```
//!
//! It writes `target/context-economics-probe.json` (diffable between runs) and
//! prints a human summary. Fully offline and deterministic: no network, no
//! credential, no clock, no random id, no temp path inside the artifact. Two
//! runs of the command produce byte-identical JSON.
//!
//! The four numbers Phase D item 1 asks for, and where each comes from:
//!
//! 1. tokens/task vs task length — driven through the production
//!    `ContextCorePort` (the real `ContextPort` the composition root installs)
//!    with limits read from the shipped catalog and defaults, plus the real
//!    `CodingReport::context_tokens` of a real scripted run.
//! 2. drop rate and drop volume — the same production build under
//!    `ContextStrategy::DropOldestHistory`; the `reject` outcome at the same
//!    length is recorded as the control.
//! 3. cache-read ratio — the provider-reported `Usage::cache_read_tokens` of
//!    the real scripted run (read from the durable `model_usage` rows), and the
//!    *achievable* ratio computed as the byte-identical prompt prefix fraction
//!    between consecutive steps, which is the ceiling any prefix cache reaches.
//! 4. knowledge survival on a drop — four labelled facts, each located in the
//!    rendered system message or the history, with the working set present and,
//!    as a control, absent.
//!
//! The scripted provider is the repo's own (`ScriptedAdapter` +
//! `ScriptedScenario`, selected by `ProviderConfig.instances[].scenario`); the
//! runtime harness is reused from `tests/p15_optimization.rs` and
//! `tests/p19_context_pack.rs`. No second fake provider is built here.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wind_adapters::agent::context::ContextCorePort;
use wind_adapters::persistence::{ModelUsageRepository, WorkingSetRepository};
use wind_agent::ports::context_port::{
    BuiltContextView, ContextAgentState, ContextHistoryMessage, ContextLimitsView, ContextPort,
    ContextRequest, ContextTask, ContextWorkingSet,
};
use wind_agent::{
    AgentConfig, ContextStrategy, LoopPolicy, WorkingSetTracker, DEFAULT_CODING_INSTRUCTION,
    DEFAULT_PRODUCT_INSTRUCTION,
};
use wind_context::{compact_units, units_from_history, ContextLimits, ContextUnit, HistoryMessage};
use wind_kernel::PrincipalId;
use wind_model::catalog::StaticModelCatalog;
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, ModelStreamEvent, ProviderError, DEFAULT_PRICING_TTL_MS,
};
use wind_platform::database::{ConnectionSettings, Durability, ReadPool, StoragePaths};
use wind_runtime::{
    AgentSettings, CancelToken, CodingOutcome, CommandKind, ConsumeOutcome, CostRoutingSettings,
    GatewayConsumer, GatewaySettings, LoggingMode, ProviderConfig, ProviderInstanceSettings,
    RuntimeOptions, SessionId, WindRuntime,
};

/// The model the shipped offline profile configures (`config/providers.toml:23`).
const MODEL_ID: &str = "scripted/main";
/// Mutated by the probe task, so its state is a `changed_files` pack entry.
const TARGET: &str = "probe_target.rs";
/// Read but never mutated, so its state is an `active_files`/`observations` entry.
const READONLY: &str = "probe_readonly.rs";
/// Exists ONLY inside replayed tool results. If a drop removes the result this
/// string must vanish from the prompt: that is knowledge loss, by definition.
const HISTORY_MARKER: &str = "PROBE_HISTORY_ONLY_MARKER";
/// `WORKING_SET_LIMIT` (agent/wind-agent/src/execution/execution_loop.rs:73) is
/// private to the loop, so the probe restates it and asserts the behaviour.
const WORKING_SET_LIMIT: usize = 12;
/// Bytes one replayed `read_file` returns (the real tool takes `max_bytes`).
/// 4 KiB is ~1k tokens, so the curve crosses the production input budget
/// within a task length a real coding run reaches.
const READ_SLICE_BYTES: usize = 4 * 1024;
/// Task lengths, in tool exchanges, the probe sweeps.
const LENGTHS: [usize; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 10, 12];

const TASK: &str = "fix the bug";
const TURN: &str = "trn_context_probe";

// ---------------------------------------------------------------- parameters

/// Every production parameter is READ FROM CODE. The 26/09 campaign was lost to
/// a probe that ran `pricing_ttl_ms = None` while production ran 7 days.
fn read_limits() -> (ContextLimitsView, Option<u64>) {
    let agent = AgentConfig::default();
    let gateway = GatewaySettings::default();
    let context_limit = StaticModelCatalog::builtin()
        .resolve(MODEL_ID)
        .expect("the shipped catalog knows the offline model")
        .model
        .context_limit;
    let available = ContextLimits {
        context_limit,
        reserved_output_tokens: agent.reserved_output_tokens,
        safety_reserve_tokens: agent.safety_reserve_tokens,
        max_input_tokens: gateway.max_input_tokens,
    }
    .available_input_tokens();
    (
        ContextLimitsView {
            context_limit,
            reserved_output_tokens: agent.reserved_output_tokens,
            safety_reserve_tokens: agent.safety_reserve_tokens,
            max_input_tokens: gateway.max_input_tokens,
        },
        available,
    )
}

fn production_params(available: Option<u64>) -> serde_json::Value {
    let agent = AgentConfig::default();
    let gateway = GatewaySettings::default();
    let record = StaticModelCatalog::builtin()
        .resolve(MODEL_ID)
        .expect("catalog")
        .model;
    serde_json::json!({
        "model_id": MODEL_ID,
        "reserved_output_tokens": { "value": agent.reserved_output_tokens,
            "source": "AgentConfig::default() agent/wind-agent/src/domain/agent.rs:61" },
        "safety_reserve_tokens": { "value": agent.safety_reserve_tokens,
            "source": "AgentConfig::default() agent/wind-agent/src/domain/agent.rs:62" },
        "context_strategy_default": { "value": match agent.context_strategy {
                ContextStrategy::Reject => "reject",
                ContextStrategy::DropOldestHistory => "drop_oldest_history" },
            "source": "AgentConfig::default() agent/wind-agent/src/domain/agent.rs:63" },
        "model_context_limit": { "value": record.context_limit,
            "source": "StaticModelCatalog::builtin().resolve scripted/main services/router/wind-model/src/catalog/static_catalog.rs:547" },
        "gateway_max_input_tokens": { "value": gateway.max_input_tokens,
            "source": "GatewaySettings::default() infrastructure/platform/wind-platform/src/configuration/provider/mod.rs:251" },
        "gateway_max_request_duration_ms": { "value": gateway.max_request_duration_ms,
            "source": "GatewaySettings::default() infrastructure/platform/wind-platform/src/configuration/provider/mod.rs:250" },
        "pricing_ttl_ms": { "value": DEFAULT_PRICING_TTL_MS,
            "source": "wind_model::domain::DEFAULT_PRICING_TTL_MS services/router/wind-model/src/domain/access.rs:20",
            "note": "the probe never passes pricing_ttl_ms = None" },
        "model_pricing_verified": { "value": record.pricing.is_some(),
            "source": "StaticModelCatalog::builtin().resolve scripted/main services/router/wind-model/src/catalog/static_catalog.rs:550",
            "note": "false means the assembler has no price, so not even an estimated usage is produced" },
        "working_set_enabled": { "value": LoopPolicy::default().working_set,
            "source": "LoopPolicy::default() agent/wind-agent/src/domain/loop_policy.rs:40" },
        "working_set_limit": { "value": WORKING_SET_LIMIT,
            "source": "WORKING_SET_LIMIT agent/wind-agent/src/execution/execution_loop.rs:73" },
        "available_input_tokens": { "value": available,
            "source": "ContextLimits::available_input_tokens agent/context/wind-context/src/budget/token_budget.rs:25" },
        "task_identity": { "value": TURN,
            "source": "fixed by the probe so the artifact is byte-stable" },
    })
}

// ------------------------------------------------------------ runtime harness
// Reused from tests/p15_optimization.rs and tests/p19_context_pack.rs.

#[derive(Default)]
struct Collect {
    #[allow(dead_code)]
    text: String,
}

impl GatewayConsumer for Collect {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn scripted_config(scenario: &str, context_strategy: &str) -> ProviderConfig {
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: MODEL_ID.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(MODEL_ID.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: context_strategy.to_string(),
            model_route: "router".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open(workspace: &Path, scenario: &str, context_strategy: &str) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario, context_strategy));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_context_probe").unwrap());
    WindRuntime::open(options).expect("runtime opens")
}

fn write_policy(root: &Path) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\n\
         default_external = \"DENY\"\nhard_deny_outside_workspace = true\n\
         hard_deny_sandbox_unavailable = true\n",
    )
    .unwrap();
}

/// The P19 acceptance fixture: `bug.txt` plus its `findstr` check.
fn write_fixture(root: &Path) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        root.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\n\
         if %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

/// Workspace the sweep replays against. Only the FIRST `READ_SLICE_BYTES` of
/// `TARGET` carry the history-only marker: that region is what a drop removes
/// first, so the marker is a true probe of knowledge loss rather than a string
/// repeated in every surviving exchange. The file is long enough that all
/// `LENGTHS` windows are distinct, so the sweep measures length and not
/// `compact_units` collapsing identical exchanges.
fn write_sweep_fixture(root: &Path) {
    write_fixture(root);
    let mut body = String::new();
    for line in 0..64 {
        body.push_str(&format!("// {HISTORY_MARKER}_{line:04} discovered here\n"));
    }
    // 1 792 filler lines of 40 bytes = ~70 KiB, past the deepest window.
    for line in 0..1_792 {
        body.push_str(&format!("// filler line {line:04} padding padding\n"));
    }
    std::fs::write(root.join(TARGET), &body).unwrap();
    assert!(
        body.len() > READ_SLICE_BYTES * LENGTHS.len(),
        "the sweep fixture must outlast every window"
    );
    std::fs::write(
        root.join(READONLY),
        format!("// {HISTORY_MARKER} readonly\n"),
    )
    .unwrap();
}

fn command(
    runtime: &WindRuntime,
    kind: CommandKind,
    payload: BTreeMap<&str, serde_json::Value>,
) -> serde_json::Value {
    let map: serde_json::Map<String, serde_json::Value> = payload
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    let envelope = runtime
        .build_command(kind, map, None)
        .expect("command builds");
    let receipt = runtime.execute(&envelope).expect("command executes");
    receipt.result.unwrap_or(serde_json::Value::Null)
}

fn active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
    let resolved = runtime
        .sessions
        .ensure_workspace(workspace)
        .expect("workspace");
    let mut payload = BTreeMap::new();
    payload.insert(
        "workspace_id",
        serde_json::json!(resolved.workspace_id.as_str()),
    );
    payload.insert("mode", serde_json::json!("new"));
    let created = command(runtime, CommandKind::SessionCreate, payload);
    let session_id = SessionId::new(created["session_id"].as_str().unwrap()).unwrap();
    let mut payload = BTreeMap::new();
    payload.insert("session_id", serde_json::json!(session_id.as_str()));
    command(runtime, CommandKind::SessionStart, payload);
    session_id
}

fn verify_ok() -> Option<(String, Vec<String>)> {
    Some((
        "findstr".to_string(),
        vec!["/C:fixed".to_string(), "bug.txt".to_string()],
    ))
}

fn read_pool(root: &Path) -> ReadPool {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    ReadPool::new(
        paths.database_path(),
        ConnectionSettings {
            durability: Durability::Normal,
            busy_timeout_ms: 5_000,
        },
        1,
    )
}

fn parse_role(role: &str) -> ChatRole {
    match role {
        "user" => ChatRole::User,
        "assistant" => ChatRole::Assistant,
        _ => ChatRole::Tool,
    }
}

/// One real scripted run: what the runtime did, and what it durably recorded.
struct RuntimeRun {
    outcome: String,
    reason: String,
    model_calls: u32,
    tool_calls: u32,
    /// `CodingReport::context_tokens`: the production per-turn sum of
    /// `BuiltContextView::estimated_input_tokens` (execution_loop.rs:125).
    context_tokens: u64,
    usage_rows: u64,
    usage_input_tokens: u64,
    usage_cache_read_tokens: u64,
    usage_rows_reporting_cache_read: u64,
    working_set_row_bytes: usize,
    exchanges: Vec<(ContextHistoryMessage, ContextHistoryMessage)>,
}

fn run_task(root: &Path, context_strategy: &str) -> RuntimeRun {
    let runtime = open(root, "p15-duplicate-read", context_strategy);
    let session = active_session(&runtime, root);
    let mut consumer = Collect::default();
    let cancel = CancelToken::new();
    let outcome = runtime
        .agents
        .coding_task(
            &session,
            TASK,
            root,
            verify_ok(),
            None,
            &mut consumer,
            &cancel,
        )
        .expect("coding task runs");
    let (outcome_name, reason) = match &outcome.report.outcome {
        CodingOutcome::Completed { .. } => ("completed".to_string(), String::new()),
        CodingOutcome::Failed { reason } => ("failed".to_string(), reason.clone()),
        other => (format!("{other:?}").to_lowercase(), String::new()),
    };
    let turn_id = outcome.turn_id.clone();
    let report = outcome.report;
    let rows = runtime
        .agents
        .session_messages(&session, 500)
        .expect("messages readable");

    // The real assistant(tool_call)/tool(result) pairs this turn produced.
    let mut exchanges: Vec<(ContextHistoryMessage, ContextHistoryMessage)> = Vec::new();
    let mut pending: Option<String> = None;
    let mut call: Option<ContentBlock> = None;
    for row in &rows {
        let blocks: Vec<ContentBlock> = serde_json::from_str(&row.blocks_json).expect("blocks");
        match parse_role(&row.role) {
            ChatRole::Assistant => {
                for block in &blocks {
                    if let ContentBlock::ToolCall {
                        provider_call_id, ..
                    } = block
                    {
                        pending = provider_call_id.clone();
                        call = Some(block.clone());
                    }
                }
            }
            ChatRole::Tool => {
                if let (Some(id), Some(block)) = (pending.take(), call.take()) {
                    let content: String = blocks
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::ToolResult { content, .. } => Some(content.clone()),
                            _ => None,
                        })
                        .collect();
                    exchanges.push((
                        ContextHistoryMessage {
                            role: ChatRole::Assistant,
                            blocks: vec![block],
                        },
                        ContextHistoryMessage {
                            role: ChatRole::Tool,
                            blocks: vec![ContentBlock::ToolResult {
                                tool_call_id: id,
                                content,
                            }],
                        },
                    ));
                }
            }
            ChatRole::User | ChatRole::System => {}
        }
    }

    let pool = read_pool(root);
    let totals = pool
        .with_connection(|conn| ModelUsageRepository.totals(conn))
        .expect("usage totals");
    let rows_reporting_cache_read = pool
        .with_connection(|conn| {
            let mut statement = conn
                .raw()
                .prepare("SELECT cache_read_tokens FROM model_usage")
                .expect("prepare");
            let values = statement
                .query_map([], |row| row.get::<_, Option<i64>>(0))
                .expect("query")
                .collect::<Result<Vec<_>, _>>()
                .expect("rows");
            Ok(values.iter().filter(|value| value.is_some()).count() as u64)
        })
        .expect("cache-read column");
    let working_set_row_bytes = pool
        .with_connection(|conn| {
            Ok(WorkingSetRepository
                .get(conn, &turn_id)
                .expect("working set")
                .map(|row| row.payload.len()))
        })
        .expect("working set read")
        .unwrap_or(0);
    runtime.shutdown().expect("runtime shuts down");

    RuntimeRun {
        outcome: outcome_name,
        reason,
        model_calls: report.model_calls,
        tool_calls: report.tool_calls,
        context_tokens: report.context_tokens,
        usage_rows: totals.requests,
        usage_input_tokens: totals.input_tokens.unwrap_or(0),
        usage_cache_read_tokens: totals.cache_read_tokens.unwrap_or(0),
        usage_rows_reporting_cache_read: rows_reporting_cache_read,
        working_set_row_bytes,
        exchanges,
    }
}

fn run_json(label: &str, run: &RuntimeRun) -> serde_json::Value {
    serde_json::json!({
        "label": label,
        "outcome": run.outcome,
        "reason": run.reason,
        "model_calls": run.model_calls,
        "tool_calls": run.tool_calls,
        "context_tokens": run.context_tokens,
        "recorded_exchanges": run.exchanges.len(),
        "usage": {
            "rows": run.usage_rows,
            "input_tokens": run.usage_input_tokens,
            "cache_read_tokens": run.usage_cache_read_tokens,
            "rows_reporting_cache_read": run.usage_rows_reporting_cache_read,
        },
        "working_set_row_bytes": run.working_set_row_bytes,
    })
}

// -------------------------------------------------------------- sweep inputs

/// Replay `length` `read_file` exchanges shaped exactly like the pair the real
/// scripted run recorded, pointed at the sweep fixture and sliced by the tool's
/// own `max_bytes`/`start_line` arguments. Each iteration reads the next
/// `READ_SLICE_BYTES` window, which is what a real multi-read task does and what
/// keeps `compact_units` from collapsing the exchanges into one (its signature
/// is tool name + arguments + result, pack/compact.rs:78).
fn replay_history(
    template: &(ContextHistoryMessage, ContextHistoryMessage),
    body: &str,
    length: usize,
) -> Vec<ContextHistoryMessage> {
    let ContentBlock::ToolResult { content, .. } = &template.1.blocks[0] else {
        panic!("the recorded pair is not a tool result");
    };
    let recorded: serde_json::Value =
        serde_json::from_str(content).expect("recorded result is json");
    let body = body.as_bytes();
    (0..length)
        .map(|index| {
            let start = (index * READ_SLICE_BYTES).min(body.len());
            let end = (start + READ_SLICE_BYTES).min(body.len());
            let slice = String::from_utf8_lossy(&body[start..end]).to_string();
            let mut payload = recorded.clone();
            if let Some(object) = payload.as_object_mut() {
                object.insert("path".to_string(), serde_json::json!(TARGET));
                object.insert("content".to_string(), serde_json::json!(slice));
                object.insert("bytes".to_string(), serde_json::json!(end - start));
                object.insert("truncated".to_string(), serde_json::json!(true));
            }
            let id = format!("probe_call_{index:04}");
            let start_line = 1 + index * 64;
            vec![
                ContextHistoryMessage {
                    role: ChatRole::Assistant,
                    blocks: vec![ContentBlock::ToolCall {
                        provider_call_id: Some(id.clone()),
                        tool_name: "read_file".to_string(),
                        arguments: serde_json::json!({
                            "path": TARGET,
                            "start_line": start_line,
                            "max_bytes": READ_SLICE_BYTES,
                        }),
                    }],
                },
                ContextHistoryMessage {
                    role: ChatRole::Tool,
                    blocks: vec![ContentBlock::ToolResult {
                        tool_call_id: id,
                        content: payload.to_string(),
                    }],
                },
            ]
        })
        .flatten()
        .collect()
}

/// The working set a coding run of this length would hold, built by the
/// production tracker from the same tool calls and one failing verification.
/// A run's working set is bounded by `WORKING_SET_LIMIT`, so it is the same
/// shape at every length; only `effect_revision` grows with the step count.
fn working_set_for(length: usize) -> ContextWorkingSet {
    let mut tracker = WorkingSetTracker::new(LoopPolicy::default().working_set, WORKING_SET_LIMIT);
    tracker.observe_tool_call(
        "read_file",
        &serde_json::json!({ "path": READONLY }),
        true,
        Some("h_readonly".to_string()),
    );
    tracker.observe_tool_call(
        "edit_file",
        &serde_json::json!({ "path": TARGET }),
        true,
        Some("h_target".to_string()),
    );
    tracker.observe_verification(false, "ver_probe", "tests failed at duplicate_calls");
    tracker.working_set(length as u64)
}

// ------------------------------------------------------------- prompt shape

/// The prompt as bytes in message order. A prefix cache can only serve a
/// byte-identical prefix, so this is the honest cache key.
fn prompt_bytes(messages: &[ChatMessage]) -> String {
    serde_json::to_string(messages).expect("messages serialize")
}

/// How much of `current` is byte-identical to `previous`, as a fraction in
/// `0.0..=1.0`. Bytes, not `estimate_tokens`: the serialized envelope (role
/// tags, JSON escaping) costs more tokens than `ContextLimits` charges the
/// model, so a token ratio of the two can exceed 1.0 and would be meaningless.
fn prefix_fraction(previous: &str, current: &str) -> f64 {
    if current.is_empty() {
        return 0.0;
    }
    ratio(
        common_prefix_bytes(previous, current) as u64,
        current.len() as u64,
    )
}

fn common_prefix_bytes(left: &str, right: &str) -> usize {
    left.bytes()
        .zip(right.bytes())
        .take_while(|(a, b)| a == b)
        .count()
}

fn ratio(numerator: u64, denominator: u64) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        (numerator as f64 / denominator as f64 * 10_000.0).round() / 10_000.0
    }
}

// --------------------------------------------------------- knowledge probes

struct KnowledgeFact {
    label: &'static str,
    carried_by: &'static str,
    needle: String,
}

fn facts() -> Vec<KnowledgeFact> {
    vec![
        KnowledgeFact {
            label: "mutating_observation",
            carried_by: "working_set.active_files (mutating) -> context pack",
            needle: format!("{TARGET}: edited ok"),
        },
        KnowledgeFact {
            label: "failed_verification",
            carried_by: "working_set.failed_verifications -> context pack",
            needle: "ver_probe: tests failed at duplicate_calls".to_string(),
        },
        KnowledgeFact {
            label: "read_only_observation",
            carried_by: "working_set.active_files (non-mutating) -> context pack",
            needle: format!("{READONLY}: read ok"),
        },
        KnowledgeFact {
            label: "file_content_from_tool_result",
            carried_by: "history only (a replayed read_file result)",
            needle: HISTORY_MARKER.to_string(),
        },
    ]
}

fn locate(messages: &[ChatMessage], needle: &str) -> (&'static str, bool) {
    let in_system = matches!(
        messages.first().and_then(|message| message.blocks.first()),
        Some(ContentBlock::Text { text }) if text.contains(needle)
    );
    if in_system {
        return ("system_pack", true);
    }
    let in_history = messages.iter().any(|message| {
        message.blocks.iter().any(|block| match block {
            ContentBlock::Text { text } | ContentBlock::Reasoning { text } => text.contains(needle),
            ContentBlock::ToolResult { content, .. } => content.contains(needle),
            ContentBlock::ToolCall { arguments, .. } => arguments.to_string().contains(needle),
        })
    });
    if in_history {
        ("history", true)
    } else {
        ("lost", false)
    }
}

fn knowledge_json(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    facts()
        .iter()
        .map(|fact| {
            let (where_found, survived) = locate(messages, &fact.needle);
            serde_json::json!({
                "fact": fact.label,
                "carried_by": fact.carried_by,
                "survived": survived,
                "found_in": where_found,
            })
        })
        .collect()
}

// ------------------------------------------------------------------ the probe

struct Built {
    step: serde_json::Value,
    messages: Option<Vec<ChatMessage>>,
}

fn build(
    port: &ContextCorePort,
    limits: &ContextLimitsView,
    history: &[ContextHistoryMessage],
    working_set: &ContextWorkingSet,
    strategy: ContextStrategy,
    previous_prompt: Option<&str>,
) -> Built {
    let task = ContextTask {
        id: TURN.to_string(),
        description: TASK.to_string(),
    };
    let mut scoped = working_set.clone();
    scoped.task = Some(task.clone());
    let built: Result<BuiltContextView, _> = ContextPort::build(
        port,
        ContextRequest {
            task: Some(task),
            agent_state: ContextAgentState::Implement,
            product_instruction: DEFAULT_PRODUCT_INSTRUCTION.to_string(),
            workspace_instruction: Some(DEFAULT_CODING_INSTRUCTION.to_string()),
            history: history.to_vec(),
            working_set: scoped,
            evidence: Vec::new(),
            current_input: TASK.to_string(),
            limits: limits.clone(),
            strategy,
        },
    );
    let built = match built {
        Ok(built) => built,
        Err(error) => {
            return Built {
                step: serde_json::json!({ "rejected": true, "error": error.message_safe }),
                messages: None,
            }
        }
    };
    // `drop_oldest_units` removes whole units from the front, so the tokens a
    // drop removed are the first `dropped_history` compacted units.
    let dropped_tokens = dropped_tokens(history, built.dropped_history);
    let prompt = prompt_bytes(&built.messages);
    let prefix_bytes = previous_prompt
        .map(|previous| common_prefix_bytes(previous, &prompt))
        .unwrap_or(0);
    Built {
        step: serde_json::json!({
            "rejected": false,
            "messages": built.messages.len(),
            "input_tokens": built.estimated_input_tokens,
            "dropped_units": built.dropped_history,
            "dropped_tokens": dropped_tokens,
            "prompt_bytes": prompt.len(),
            "prefix_bytes_vs_previous_step": prefix_bytes,
            "prefix_ratio_vs_previous_step": previous_prompt
                .map_or(0.0, |previous| prefix_fraction(previous, &prompt)),
        }),
        messages: Some(built.messages),
    }
}

/// Tokens a drop removed. `drop_oldest_units` removes whole units from the
/// front, so they are the first `dropped` units of the compacted history.
fn dropped_tokens(history: &[ContextHistoryMessage], dropped: u64) -> u64 {
    let engine: Vec<HistoryMessage> = history
        .iter()
        .map(|message| HistoryMessage {
            role: message.role,
            blocks: message.blocks.clone(),
        })
        .collect();
    units_from_history(&engine)
        .map(|units| {
            compact_units(units)
                .iter()
                .take(dropped as usize)
                .map(ContextUnit::token_estimate)
                .sum()
        })
        .unwrap_or(0)
}

fn write_artifact(value: &serde_json::Value) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target");
    std::fs::create_dir_all(&root).expect("target dir");
    let path = root.join("context-economics-probe.json");
    let mut text = serde_json::to_string_pretty(value).expect("artifact serializes");
    text.push('\n');
    std::fs::write(&path, text).expect("artifact written");
    path
}

fn print_summary(report: &serde_json::Value) {
    let params = &report["parameters"];
    println!("== Phase D context-economics probe ==");
    println!("model                    {}", MODEL_ID);
    println!(
        "available input tokens   {}  (context_limit {} - reserved {} - safety {}; gateway max_input {})",
        params["available_input_tokens"]["value"],
        params["model_context_limit"]["value"],
        params["reserved_output_tokens"]["value"],
        params["safety_reserve_tokens"]["value"],
        params["gateway_max_input_tokens"]["value"]
    );
    println!(
        "default context strategy {}",
        params["context_strategy_default"]["value"]
    );
    println!(
        "pricing TTL ms           {}  (never None)",
        params["pricing_ttl_ms"]["value"]
    );
    println!();

    println!("-- real scripted runtime runs (offline, production limits)");
    for run in report["runtime_runs"].as_array().into_iter().flatten() {
        println!(
            "{:<20} outcome={:<9} model_calls={} tool_calls={} context_tokens={} usage_rows={} cache_read_rows={}",
            run["label"].as_str().unwrap_or_default(),
            run["outcome"].as_str().unwrap_or_default(),
            run["model_calls"],
            run["tool_calls"],
            run["context_tokens"],
            run["usage"]["rows"],
            run["usage"]["rows_reporting_cache_read"],
        );
        let reason = run["reason"].as_str().unwrap_or_default();
        if !reason.is_empty() {
            println!("{:<20} reason: {reason}", "");
        }
    }
    println!();

    println!("-- sweep: tokens/task vs length, drop rate, cache prefix (drop_oldest_history)");
    println!(
        "{:<7} {:>9} {:>9} {:>8} {:>10} {:>10} {:>9} {:>14}",
        "length",
        "inputs",
        "per-step",
        "dropped",
        "dropped_tok",
        "prompt_B",
        "prefix%",
        "reject_fails"
    );
    for row in report["sweep"]["steps"].as_array().into_iter().flatten() {
        println!(
            "{:<7} {:>9} {:>9} {:>8} {:>10} {:>10} {:>9} {:>14}",
            row["length"],
            row["input_tokens"],
            row["per_step_input_tokens"],
            row["dropped_units"],
            row["dropped_tokens"],
            row["prompt_bytes"],
            row["prefix_ratio_vs_previous_step"],
            row["reject_rejected"],
        );
    }
    println!();

    println!("-- knowledge survival at the deepest length");
    let knowledge = &report["knowledge"];
    println!("  length {}", knowledge["deepest_length"]);
    for (arm, title) in [
        ("with_working_set", "working set present (production path)"),
        ("empty_working_set_control", "working set absent (control)"),
    ] {
        println!("  {title}");
        for row in knowledge[arm].as_array().into_iter().flatten() {
            println!(
                "    {:<30} survived={:<5} in={}",
                row["fact"].as_str().unwrap_or_default(),
                row["survived"],
                row["found_in"]
            );
        }
    }
    println!();

    println!("-- cache-read ratio");
    let cache = &report["cache_read"];
    println!(
        "  provider reported        {}",
        cache["provider_reported_ratio"]
    );
    println!(
        "  p40 baseline reproduced  {}",
        cache["p40_baseline_reproduced"]
    );
    println!("  p40 baseline             {}", cache["p40_baseline"]);
    println!(
        "  max achievable prefix    {}",
        cache["max_achievable_prefix_ratio"]
    );
    println!(
        "  mean achievable prefix   {}",
        cache["mean_achievable_prefix_ratio"]
    );
    println!(
        "  prefix at deepest length {}",
        cache["prefix_ratio_at_the_deepest_length"]
    );
    println!(
        "  note                     {}",
        cache["note"].as_str().unwrap_or_default()
    );
}

#[test]
fn phase_d_context_economics_probe() {
    let (limits, available) = read_limits();
    let params = production_params(available);

    // --- arm 1: the real runtime on the repo's scripted provider. The short
    // task is the shipped P19/P15 fixture: three tool calls, one completion.
    let short_dir = tempfile::tempdir().unwrap();
    write_policy(short_dir.path());
    write_fixture(short_dir.path());
    let short = run_task(short_dir.path(), "reject");
    // Print the runtime's own reason. This arm runs before print_summary, so a
    // panic here skipped the only place the reason was surfaced — which is why
    // FAILURE_TAXONOMY.md had to record this target as UNKNOWN: the log showed
    // the assertion but never the cause. A silent failure is worse than a loud
    // one.
    assert_eq!(
        short.outcome,
        "completed",
        "the short task must complete; runtime reason: {}",
        short.reason
    );
    assert!(
        !short.exchanges.is_empty(),
        "the real run produced no tool exchange to replay"
    );
    // Same task through the other production strategy, in its own workspace so
    // the durable usage totals of the two runs stay separate.
    let drop_dir = tempfile::tempdir().unwrap();
    write_policy(drop_dir.path());
    write_fixture(drop_dir.path());
    let short_drop = run_task(drop_dir.path(), "drop_oldest_history");
    assert_eq!(short_drop.outcome, "completed");

    // --- arm 2: the long-task sweep through the production context port.
    // A long task cannot be scripted here without editing `wind-adapters`
    // (out of scope), so the sweep reuses the exchange the real run recorded
    // and lengthens it exactly the way a real multi-read task lengthens.
    let sweep_dir = tempfile::tempdir().unwrap();
    write_policy(sweep_dir.path());
    write_sweep_fixture(sweep_dir.path());
    let body = std::fs::read_to_string(sweep_dir.path().join(TARGET)).unwrap();
    let port = ContextCorePort::default();
    let template = short.exchanges[0].clone();

    let mut rows: Vec<serde_json::Value> = Vec::new();
    let mut previous: Option<String> = None;
    let mut deepest: Option<Vec<ChatMessage>> = None;

    for length in LENGTHS {
        let history = replay_history(&template, &body, length);
        let working_set = working_set_for(length);
        let dropped = build(
            &port,
            &limits,
            &history,
            &working_set,
            ContextStrategy::DropOldestHistory,
            previous.as_deref(),
        );
        let rejected = build(
            &port,
            &limits,
            &history,
            &working_set,
            ContextStrategy::Reject,
            None,
        );
        if let Some(messages) = &dropped.messages {
            previous = Some(prompt_bytes(messages));
        }
        if length == *LENGTHS.last().expect("non-empty") {
            deepest = dropped.messages.clone();
        }
        let mut row = dropped.step.clone();
        row["length"] = serde_json::json!(length);
        row["per_step_input_tokens"] =
            serde_json::json!(row["input_tokens"].as_u64().unwrap_or(0) / length as u64);
        row["reject_rejected"] = serde_json::json!(rejected.step["rejected"]);
        row["reject_error"] = rejected
            .step
            .get("error")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        rows.push(row);
    }

    // Control: the same history with no working set. Anything that survives
    // here was not preserved by the pack.
    let control_history = replay_history(&template, &body, *LENGTHS.last().expect("non-empty"));
    let control = build(
        &port,
        &limits,
        &control_history,
        &ContextWorkingSet::default(),
        ContextStrategy::DropOldestHistory,
        None,
    );
    let control_task = ContextTask {
        id: TURN.to_string(),
        description: TASK.to_string(),
    };
    let control_built = ContextPort::build(
        &port,
        ContextRequest {
            task: Some(control_task),
            agent_state: ContextAgentState::Implement,
            product_instruction: DEFAULT_PRODUCT_INSTRUCTION.to_string(),
            workspace_instruction: Some(DEFAULT_CODING_INSTRUCTION.to_string()),
            history: control_history,
            working_set: ContextWorkingSet::default(),
            evidence: Vec::new(),
            current_input: TASK.to_string(),
            limits: limits.clone(),
            strategy: ContextStrategy::DropOldestHistory,
        },
    )
    .expect("the control builds");
    let deepest = deepest.expect("the deepest step built");
    let control_messages = control_built.messages;

    let prefix_ratios: Vec<f64> = rows
        .iter()
        .filter_map(|row| row["prefix_ratio_vs_previous_step"].as_f64())
        .collect();
    let mean = if prefix_ratios.is_empty() {
        0.0
    } else {
        (prefix_ratios.iter().sum::<f64>() / prefix_ratios.len() as f64 * 10_000.0).round()
            / 10_000.0
    };
    let max = prefix_ratios.iter().copied().fold(0.0f64, f64::max);
    let first_drop = LENGTHS.iter().copied().find(|length| {
        rows.iter().any(|row| {
            row["length"].as_u64() == Some(*length as u64)
                && row["dropped_units"].as_u64().unwrap_or(0) > 0
        })
    });
    let first_reject_failure = LENGTHS.iter().copied().find(|length| {
        rows.iter().any(|row| {
            row["length"].as_u64() == Some(*length as u64) && row["reject_rejected"] == true
        })
    });
    let dropped_steps = rows
        .iter()
        .filter(|row| row["dropped_units"].as_u64().unwrap_or(0) > 0)
        .count();
    let deepest_row = rows.last().expect("rows");

    let report = serde_json::json!({
        "probe": "phase-d-context-economics",
        "plan": "docs/agent-optimization-plan.md Phase D item 1",
        "scope": "measurement only; ContextStrategy / TruncationStrategy behaviour is unchanged",
        "parameters": params,
        "runtime_runs": [
            run_json("short (reject)", &short),
            run_json("short (drop_oldest_history)", &short_drop),
        ],
        "sweep": {
            "driver": "wind_adapters::agent::context::ContextCorePort (the production ContextPort)",
            "read_slice_bytes": READ_SLICE_BYTES,
            "lengths": LENGTHS,
            "first_length_with_a_drop": first_drop,
            "first_length_rejected_under_reject": first_reject_failure,
            "steps_with_a_drop": dropped_steps,
            "drop_step_fraction": ratio(dropped_steps as u64, LENGTHS.len() as u64),
            "steps": rows,
        },
        "cache_read": {
            "provider_reported_ratio": "UNKNOWN (Usage::cache_read_tokens is None on every durable row)",
            "p40_baseline": "0.751 (10 109 541 of 13 461 126 input tokens)",
            "p40_baseline_reproduced": false,
            "max_achievable_prefix_ratio": max,
            "mean_achievable_prefix_ratio": mean,
            "prefix_ratio_at_the_deepest_length": deepest_row["prefix_ratio_vs_previous_step"],
            "note": "the scripted provider is not a model: it has no prompt cache, and its catalog pricing is None so the assembler does not even estimate usage. The prefix ratio is the ceiling any prefix-based cache could reach from the prompt wind_context actually builds, and it is measured in prompt BYTES because the serialized envelope costs more tokens than ContextLimits charges the model.",
        },
        "knowledge": {
            "deepest_length": LENGTHS.last().copied().unwrap_or_default(),
            "with_working_set": knowledge_json(&deepest),
            "empty_working_set_control": knowledge_json(&control_messages),
            "control_dropped_units": control.step["dropped_units"],
        },
    });
    let path = write_artifact(&report);
    print_summary(&report);
    println!("artifact: {}", path.display());
}

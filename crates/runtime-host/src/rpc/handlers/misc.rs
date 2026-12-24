//! Catalog, credentials, usage, settings, external agents and blob handlers
//! (API-G3-007..009, F6b settings group).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    AGENTS_LIST, AgentsListParams, AgentsListResult, ApiCallLogEntry, ApiCallSource, BLOB_READ,
    BROWSER_OPEN_PROFILE, BROWSER_RESUME, BROWSER_STATUS, BROWSER_STOP, BROWSER_TAKEOVER,
    BUDGETS_STATUS, BlobEncoding, BlobReadParams, BlobReadResult, BrowserOpenProfileParams,
    BrowserOpenProfileResult, BrowserRunParams, BrowserRunResult, BrowserStatusParams,
    BudgetsStatusParams, BudgetsStatusResult, CREDENTIALS_DELETE, CREDENTIALS_PROMPT,
    CREDENTIALS_STATUS, CallId, CredentialsDeleteParams, CredentialsDeleteResult,
    CredentialsPromptParams, CredentialsPromptResult, CredentialsStatusParams,
    CredentialsStatusResult, ErrorCode, MODELS_LIST, MODELS_REFRESH, ModelId, ModelsListParams,
    ModelsListResult, ModelsRefreshParams, ModelsRefreshResult, OLLAMA_PULL, OLLAMA_STATUS,
    OllamaPullParams, OllamaPullResult, OllamaStatusParams, PROVIDERS_LIST, PROVIDERS_REMOVE,
    PROVIDERS_TEST, PROVIDERS_UPSERT, Protocol, ProviderId, ProvidersListParams,
    ProvidersListResult, ProvidersRemoveParams, ProvidersRemoveResult, ProvidersTestParams,
    ProvidersUpsertParams, ProvidersUpsertResult, RpcError, SETTINGS_GET, SETTINGS_UPDATE,
    SessionId, SettingsGetParams, SettingsGetResult, SettingsUpdateParams, SettingsUpdateResult,
    TurnId, USAGE_CALLS, USAGE_SUMMARY, UsageCallsParams, UsageCallsResult, UsageGroup,
    UsageSummaryParams, UsageSummaryResult,
};
use windagent_store::Sha256Hex;

use super::{HandlerResult, HostContext, parse, safe, to_value};
use crate::rpc::Router;

pub(crate) fn register_models(router: &mut Router) {
    router.register(MODELS_LIST, "models", |ctx, params| {
        Box::pin(models_list(ctx, params))
    });
    router.register(MODELS_REFRESH, "models", |ctx, params| {
        Box::pin(models_refresh(ctx, params))
    });
    router.register(PROVIDERS_LIST, "models", |ctx, params| {
        Box::pin(providers_list(ctx, params))
    });
    router.register(PROVIDERS_UPSERT, "models", |ctx, params| {
        Box::pin(providers_upsert(ctx, params))
    });
    router.register(PROVIDERS_REMOVE, "models", |ctx, params| {
        Box::pin(providers_remove(ctx, params))
    });
    router.register(PROVIDERS_TEST, "models", |ctx, params| {
        Box::pin(providers_test(ctx, params))
    });
    router.register(OLLAMA_STATUS, "models", |ctx, params| {
        Box::pin(ollama_status(ctx, params))
    });
    router.register(OLLAMA_PULL, "models", |ctx, params| {
        Box::pin(ollama_pull(ctx, params))
    });
}

pub(crate) fn register_credentials(router: &mut Router) {
    router.register(CREDENTIALS_PROMPT, "credentials", |ctx, params| {
        Box::pin(credentials_prompt(ctx, params))
    });
    router.register(CREDENTIALS_DELETE, "credentials", |ctx, params| {
        Box::pin(credentials_delete(ctx, params))
    });
    router.register(CREDENTIALS_STATUS, "credentials", |ctx, params| {
        Box::pin(credentials_status(ctx, params))
    });
}

pub(crate) fn register_usage(router: &mut Router) {
    router.register(USAGE_SUMMARY, "usage", |ctx, params| {
        Box::pin(usage_summary(ctx, params))
    });
    router.register(USAGE_CALLS, "usage", |ctx, params| {
        Box::pin(usage_calls(ctx, params))
    });
    router.register(BUDGETS_STATUS, "usage", |ctx, params| {
        Box::pin(budgets_status(ctx, params))
    });
}

pub(crate) fn register_browser(router: &mut Router) {
    router.register(BROWSER_STATUS, "browser", |ctx, params| {
        Box::pin(browser_status(ctx, params))
    });
    router.register(BROWSER_OPEN_PROFILE, "browser", |ctx, params| {
        Box::pin(browser_open_profile(ctx, params))
    });
    router.register(BROWSER_TAKEOVER, "browser", |ctx, params| {
        Box::pin(browser_takeover(ctx, params))
    });
    router.register(BROWSER_RESUME, "browser", |ctx, params| {
        Box::pin(browser_resume(ctx, params))
    });
    router.register(BROWSER_STOP, "browser", |ctx, params| {
        Box::pin(browser_stop(ctx, params))
    });
}

pub(crate) fn register_settings(router: &mut Router) {
    router.register(SETTINGS_GET, "settings", |ctx, params| {
        Box::pin(settings_get(ctx, params))
    });
    router.register_detailed(SETTINGS_UPDATE, "settings", |ctx, params| {
        Box::pin(settings_update(ctx, params))
    });
}

pub(crate) fn register_agents(router: &mut Router) {
    router.register(AGENTS_LIST, "agents", |ctx, params| {
        Box::pin(agents_list(ctx, params))
    });
}

pub(crate) fn register_blob(router: &mut Router) {
    router.register(BLOB_READ, "blob", |ctx, params| {
        Box::pin(blob_read(ctx, params))
    });
}

async fn models_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ModelsListParams = parse(params)?;
    let models = crate::models::ops::list(ctx.state().models()).await;
    to_value(ModelsListResult { models })
}

async fn models_refresh(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ModelsRefreshParams = parse(params)?;
    let count =
        crate::models::ops::refresh(ctx.state().models(), params.provider_id.as_ref()).await?;
    to_value(ModelsRefreshResult {
        models: safe(count),
    })
}

async fn providers_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ProvidersListParams = parse(params)?;
    let providers = crate::models::ops::providers_list(ctx.state().models());
    to_value(ProvidersListResult { providers })
}

async fn providers_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ProvidersUpsertParams = parse(params)?;
    crate::models::ops::upsert_provider(
        ctx.state().models(),
        crate::models::ops::UpsertProvider {
            id: params.id,
            name: params.name,
            protocol: params.protocol,
            protocols: params.protocols,
            base_url: params.base_url,
            auth: params.auth,
        },
    )
    .await?;
    to_value(ProvidersUpsertResult {})
}

async fn providers_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ProvidersRemoveParams = parse(params)?;
    crate::models::ops::remove_provider(ctx.state().models(), &params.id).await?;
    to_value(ProvidersRemoveResult {})
}

async fn providers_test(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ProvidersTestParams = parse(params)?;
    let result =
        crate::models::ops::test_provider(ctx.state().models(), &params.provider_id).await?;
    to_value(result)
}

async fn ollama_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: OllamaStatusParams = parse(params)?;
    to_value(ctx.state().gateway.ollama_status().await)
}

async fn ollama_pull(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OllamaPullParams = parse(params)?;
    crate::models::ops::pull_ollama(ctx.state().models(), &params.model).await?;
    to_value(OllamaPullResult {})
}

async fn browser_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BrowserStatusParams = parse(params)?;
    let status = ctx.state().browser.status().await;
    to_value(status)
}

async fn browser_open_profile(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BrowserOpenProfileParams = parse(params)?;
    crate::browser::ops::open_profile(ctx.state().browser.as_ref()).await?;
    to_value(BrowserOpenProfileResult {})
}

async fn browser_takeover(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BrowserRunParams = parse(params)?;
    crate::browser::ops::takeover(ctx.state().browser.as_ref(), &params.run_id).await?;
    to_value(BrowserRunResult {})
}

async fn browser_resume(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BrowserRunParams = parse(params)?;
    crate::browser::ops::resume(ctx.state().browser.as_ref(), &params.run_id).await?;
    to_value(BrowserRunResult {})
}

async fn browser_stop(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BrowserRunParams = parse(params)?;
    crate::browser::ops::stop(ctx.state().browser.as_ref(), &params.run_id).await?;
    to_value(BrowserRunResult {})
}

async fn credentials_prompt(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CredentialsPromptParams = parse(params)?;
    let outcome = crate::models::ops::prompt_credential(
        ctx.state().models(),
        &params.provider_id,
        params.parent_hwnd.get(),
    )
    .await?;
    to_value(CredentialsPromptResult {
        stored: outcome.stored,
        error_code: outcome.error_code,
    })
}

async fn credentials_delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CredentialsDeleteParams = parse(params)?;
    crate::models::ops::delete_credential(ctx.state().models(), &params.provider_id).await?;
    to_value(CredentialsDeleteResult {})
}

async fn credentials_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CredentialsStatusParams = parse(params)?;
    let statuses = crate::models::ops::credentials_status(ctx.state().models()).await;
    to_value(CredentialsStatusResult(statuses))
}

async fn usage_summary(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: UsageSummaryParams = parse(params)?;
    let state = ctx.state();
    if params.to.get() < params.from.get() {
        return Err(ErrorCode::InvalidParams);
    }
    let group_by = params.group_by;
    let from = i64::try_from(params.from.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(params.to.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let rows = state
        .index
        .reader(move |reader| reader.usage_cost_rows(from, to))
        .await?;
    let mut groups: std::collections::BTreeMap<String, UsageAccumulator> =
        std::collections::BTreeMap::new();
    for row in rows {
        let key = match group_by {
            windagent_protocol::v3::UsageGroupBy::Day => row.day,
            windagent_protocol::v3::UsageGroupBy::Provider => row.provider_id.clone(),
            windagent_protocol::v3::UsageGroupBy::Model => {
                format!("{}/{}", row.provider_id, row.model_id)
            }
        };
        let cost = state
            .gateway
            .model_cost_usd(
                &ProviderId::from(row.provider_id),
                &windagent_protocol::v3::ModelId::from(row.model_id),
                row.input_tokens,
                row.output_tokens,
            )
            .and_then(|value| windagent_gateway::parse_usd_micros(&value));
        let group = groups.entry(key).or_default();
        group.input_tokens = group.input_tokens.saturating_add(row.input_tokens);
        group.output_tokens = group.output_tokens.saturating_add(row.output_tokens);
        group.reasoning_tokens = group.reasoning_tokens.saturating_add(row.reasoning_tokens);
        group.cache_tokens = group.cache_tokens.saturating_add(row.cache_tokens);
        group.calls = group.calls.saturating_add(row.calls);
        if !group.cost_seen {
            group.cost_micros = cost;
            group.cost_seen = true;
        } else {
            group.cost_micros = match (group.cost_micros, cost) {
                (Some(total), Some(cost)) => Some(total.saturating_add(cost)),
                _ => None,
            };
        }
    }
    let groups = groups
        .into_iter()
        .map(|(key, group)| UsageGroup {
            key,
            input_tokens: safe(group.input_tokens),
            output_tokens: safe(group.output_tokens),
            reasoning_tokens: safe(group.reasoning_tokens),
            cache_tokens: safe(group.cache_tokens),
            calls: safe(group.calls),
            cost_usd: group.cost_micros.map(windagent_gateway::format_usd),
        })
        .collect();
    to_value(UsageSummaryResult { groups })
}

#[derive(Default)]
struct UsageAccumulator {
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    cache_tokens: u64,
    calls: u64,
    cost_seen: bool,
    cost_micros: Option<u64>,
}

fn parse_stored_protocol(raw: &str) -> Option<Protocol> {
    match raw {
        "openai_chat" => Some(Protocol::OpenaiChat),
        "openai_responses" => Some(Protocol::OpenaiResponses),
        "anthropic_messages" => Some(Protocol::AnthropicMessages),
        "gemini_generate_content" => Some(Protocol::GeminiGenerateContent),
        "gemini_live" => Some(Protocol::GeminiLive),
        "gemini_decisions" => Some(Protocol::GeminiDecisions),
        "ollama" => Some(Protocol::Ollama),
        _ => None,
    }
}

fn parse_stored_source(raw: &str) -> ApiCallSource {
    match raw {
        "external_agent" => ApiCallSource::ExternalAgent,
        "probe" => ApiCallSource::Probe,
        "catalog" => ApiCallSource::Catalog,
        "system" => ApiCallSource::System,
        _ => ApiCallSource::Internal,
    }
}

async fn usage_calls(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: UsageCallsParams = parse(params)?;
    let state = ctx.state();
    if params.to.get() < params.from.get() {
        return Err(ErrorCode::InvalidParams);
    }
    let from = i64::try_from(params.from.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(params.to.get()).map_err(|_| ErrorCode::InvalidParams)?;
    let from_u64 = params.from.get();
    let to_u64 = params.to.get();
    let limit = params
        .limit
        .map(|value| value.get() as usize)
        .unwrap_or(100)
        .clamp(1, 500);
    let provider_filter = params
        .provider_id
        .as_ref()
        .map(|id| id.as_str().to_string());
    let only_errors = params.only_errors;

    let recent_in_window: Vec<ApiCallLogEntry> = state
        .recent_api_calls_snapshot()
        .into_iter()
        .filter(|entry| {
            let ts = entry.started_ms.get();
            ts >= from_u64
                && ts < to_u64
                && provider_filter
                    .as_deref()
                    .is_none_or(|provider| entry.provider_id.as_str() == provider)
        })
        .collect();
    let recent_ids: Vec<String> = recent_in_window
        .iter()
        .map(|entry| entry.call_id.as_str().to_string())
        .collect();
    let db_provider = provider_filter.clone();
    let (db_rows, db_total, db_errors, existing_ids) = state
        .index
        .reader(move |reader| {
            let (rows, total, errors) =
                reader.model_calls(from, to, db_provider.as_deref(), only_errors, limit)?;
            let existing = reader.existing_model_call_ids(&recent_ids)?;
            Ok((rows, total, errors, existing))
        })
        .await?;

    let mut by_id: std::collections::HashMap<String, ApiCallLogEntry> =
        std::collections::HashMap::with_capacity(db_rows.len() + recent_in_window.len());

    for row in db_rows {
        let provider_id = ProviderId::from(row.provider_id);
        let model_id = ModelId::from(row.model_id);
        let cache_total = match (row.cache_read_tokens, row.cache_write_tokens) {
            (Some(r), Some(w)) => Some(safe(r.saturating_add(w))),
            (Some(r), None) => Some(safe(r)),
            (None, Some(w)) => Some(safe(w)),
            (None, None) => None,
        };
        let cost_usd = if row.input_tokens.is_some() || row.output_tokens.is_some() {
            state.gateway.model_cost_usd(
                &provider_id,
                &model_id,
                row.input_tokens.unwrap_or(0),
                row.output_tokens.unwrap_or(0),
            )
        } else {
            None
        };
        let started_u64 = row.started.max(0) as u64;
        let ended_u64 = row.ended.map(|value| value.max(0) as u64);
        let duration_ms = ended_u64.map(|ended| safe(ended.saturating_sub(started_u64)));
        let error = row
            .error
            .map(|msg| msg.trim().to_string())
            .filter(|msg| !msg.is_empty());
        let ok = error.is_none();
        let entry = ApiCallLogEntry {
            call_id: CallId::from(row.call_id.clone()),
            provider_id,
            model_id,
            protocol: parse_stored_protocol(&row.protocol),
            source: parse_stored_source(&row.source),
            session_id: (!row.session_id.is_empty()).then(|| SessionId::from(row.session_id)),
            turn_id: row.turn_id.filter(|v| !v.is_empty()).map(TurnId::from),
            started_ms: safe(started_u64),
            ended_ms: ended_u64.map(safe),
            duration_ms,
            first_byte_ms: row.first_byte_ms.map(safe),
            input_tokens: row.input_tokens.map(safe),
            output_tokens: row.output_tokens.map(safe),
            reasoning_tokens: row.reasoning_tokens.map(safe),
            cache_tokens: cache_total,
            cost_usd,
            ok,
            error_code: row.error_code.clone(),
            error,
        };
        by_id.insert(row.call_id, entry);
    }

    let mut extra_total = 0u64;
    let mut extra_errors = 0u64;
    for recent in recent_in_window {
        let key = recent.call_id.as_str().to_string();
        let in_db = existing_ids.contains(&key);
        if !in_db {
            extra_total = extra_total.saturating_add(1);
            if !recent.ok {
                extra_errors = extra_errors.saturating_add(1);
            }
        }
        if only_errors && recent.ok {
            continue;
        }
        if let Some(existing) = by_id.get_mut(&key) {
            if let Some(detail) = recent.error {
                existing.error = Some(detail);
                existing.ok = false;
            }
            if existing.protocol.is_none() {
                existing.protocol = recent.protocol;
            }
        } else {
            by_id.insert(key, recent);
        }
    }

    let mut calls: Vec<ApiCallLogEntry> = by_id.into_values().collect();
    calls.sort_by(|left, right| {
        right
            .started_ms
            .get()
            .cmp(&left.started_ms.get())
            .then_with(|| right.call_id.as_str().cmp(left.call_id.as_str()))
    });
    calls.truncate(limit);

    to_value(UsageCallsResult {
        calls,
        total: safe(db_total.saturating_add(extra_total)),
        error_count: safe(db_errors.saturating_add(extra_errors)),
    })
}

async fn budgets_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: BudgetsStatusParams = parse(params)?;
    let state = ctx.state();
    to_value(BudgetsStatusResult {
        budgets: state.gateway.budget_status(),
    })
}

async fn settings_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SettingsGetParams = parse(params)?;
    to_value(SettingsGetResult {
        settings: ctx.state().settings_snapshot(),
    })
}

async fn settings_update(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SettingsUpdateParams = parse(params).map_err(RpcError::from_code)?;
    let settings = crate::setting::ops::update(ctx.state(), params.settings)
        .await
        .map_err(crate::setting::ops::SettingError::into_rpc)?;
    to_value(SettingsUpdateResult { settings }).map_err(RpcError::from_code)
}

async fn agents_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AgentsListParams = parse(params)?;
    let state = ctx.state();
    let agents = crate::acp::ops::cli_agents(state.models().base().as_ref()).await;
    to_value(AgentsListResult(agents))
}

/// RFC 4648 standard base64 encoder with `=` padding.
pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn read_blob_slice(
    objects: &windagent_store::ObjectStore,
    hash: &Sha256Hex,
    offset: u64,
    len: u64,
    encoding: Option<BlobEncoding>,
) -> Result<(String, u64), ErrorCode> {
    let bytes = objects.get(hash).map_err(|_| ErrorCode::NotFound)?;
    let total = bytes.len() as u64;
    let start = offset.min(total) as usize;
    let end = start.saturating_add(len as usize).min(bytes.len());
    let slice = &bytes[start..end];
    let content = match encoding.unwrap_or_default() {
        BlobEncoding::Utf8 => String::from_utf8_lossy(slice).into_owned(),
        BlobEncoding::Base64 => encode_base64(slice),
    };
    Ok((content, total))
}

async fn blob_read(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BlobReadParams = parse(params)?;
    let state = ctx.state();
    let hash = Sha256Hex::parse(params.content_ref.as_str()).map_err(|_| ErrorCode::NotFound)?;
    let objects = state.objects.clone();
    let offset = params.offset.get();
    let len = params.len.get().min(512 * 1024);
    let encoding = params.encoding;
    let (content, total) = tokio::task::spawn_blocking(move || {
        read_blob_slice(&objects, &hash, offset, len, encoding)
    })
    .await
    .map_err(|_| ErrorCode::Internal)??;
    to_value(BlobReadResult {
        content,
        total_len: safe(total),
        encoding,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use windagent_protocol::v3::{BlobEncoding, BlobReadParams, BlobReadResult, ContentRef};
    use windagent_store::ObjectStore;

    use super::{encode_base64, read_blob_slice, safe};

    fn decode_base64_test(input: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf: u32 = 0;
        let mut bits: u8 = 0;
        for byte in input.bytes() {
            if byte == b'=' {
                break;
            }
            let val = match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                other => panic!("unexpected base64 byte {other}"),
            };
            buf = (buf << 6) | u32::from(val);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
                buf &= (1u32 << bits) - 1;
            }
        }
        out
    }

    #[test]
    fn encode_base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn blob_read_base64_round_trips_jpeg_bytes_and_preserves_utf8_default() {
        let dir = TempDir::new().expect("temp dir");
        let objects = ObjectStore::new(&windagent_store::ProfileRoot::new(dir.path()));

        // JPEG-like binary payload with invalid UTF-8 sequences (0xFF, 0xD8, 0xE0, 0x80..0xFE).
        let jpeg_like: Vec<u8> = vec![
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x80, 0x9A,
            0xFE, 0xFF, 0xD9,
        ];
        let hash = objects.put_bytes(&jpeg_like).expect("put blob");
        let content_ref = ContentRef::new(hash.to_string());

        let base64_params: BlobReadParams = serde_json::from_value(json!({
            "ref": content_ref,
            "offset": 0,
            "len": 4096,
            "encoding": "base64"
        }))
        .expect("parse base64 params");
        let (content, total) = read_blob_slice(
            &objects,
            &hash,
            base64_params.offset.get(),
            base64_params.len.get(),
            base64_params.encoding,
        )
        .expect("read base64 blob");
        let base64_json = serde_json::to_value(BlobReadResult {
            content,
            total_len: safe(total),
            encoding: base64_params.encoding,
        })
        .expect("serialize base64 result");
        let parsed: BlobReadResult = serde_json::from_value(base64_json).expect("parse result");
        assert_eq!(parsed.encoding, Some(BlobEncoding::Base64));
        assert_eq!(parsed.total_len.get(), jpeg_like.len() as u64);
        assert_eq!(decode_base64_test(&parsed.content), jpeg_like);

        // Slice round trip via offset + len.
        let (slice_content, slice_total) =
            read_blob_slice(&objects, &hash, 4, 6, Some(BlobEncoding::Base64))
                .expect("read base64 slice");
        assert_eq!(slice_total, jpeg_like.len() as u64);
        assert_eq!(decode_base64_test(&slice_content), &jpeg_like[4..10]);

        // Default (no encoding field) keeps existing utf8 lossy behaviour and omits encoding.
        let default_params: BlobReadParams = serde_json::from_value(json!({
            "ref": ContentRef::new(hash.to_string()),
            "offset": 0,
            "len": 4096
        }))
        .expect("parse default params");
        assert_eq!(default_params.encoding, None);
        let (default_content, default_total) = read_blob_slice(
            &objects,
            &hash,
            default_params.offset.get(),
            default_params.len.get(),
            default_params.encoding,
        )
        .expect("read default blob");
        let default_val: Value = serde_json::to_value(BlobReadResult {
            content: default_content,
            total_len: safe(default_total),
            encoding: default_params.encoding,
        })
        .expect("serialize default result");
        assert!(default_val.get("encoding").is_none());
        let default_parsed: BlobReadResult =
            serde_json::from_value(default_val).expect("parse default");
        assert_eq!(
            default_parsed.content,
            String::from_utf8_lossy(&jpeg_like).into_owned()
        );
    }
}

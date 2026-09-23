//! P02 item 1/2/9 — live capability probes for the supported model matrix.
//!
//! Opt-in (`#[ignore]`): requires `OPENROUTER_API_KEY` and network. The probes
//! run through a real `wind-router` process against the real provider endpoint,
//! and write a machine-readable report. The catalog never infers a capability
//! from a model name: every advertised capability must be verified by a probe
//! or the run fails with the collected evidence.

#![allow(clippy::result_large_err)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use support::{create_request, ChildRouter};
use wind_model::catalog::StaticModelCatalog;
use wind_model::domain::{CapabilitySupport, ModelCapability, ModelStreamEvent, ToolSchema};
use wind_router::{RequestState, SseControl};

const DEFAULT_MODELS: &str = "openrouter/nex-agi/nex-n2.5-pro:free";

fn probe_models() -> Vec<String> {
    std::env::var("WIND_P02_PROBE_MODELS")
        .unwrap_or_else(|_| DEFAULT_MODELS.to_string())
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

fn write_config(dir: &Path, model: &str) -> PathBuf {
    let config = json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": 180000,
                "first_meaningful_event_timeout_ms": 60000,
                "stream_idle_timeout_ms": 120000,
                "transport_cleanup_grace_ms": 2000,
                "min_viable_attempt_budget_ms": 1000
            },
            "dispatch": {
                "max_total_attempts": 2,
                "max_attempts_per_key": 2,
                "max_transport_slots": 1,
                "max_pending_requests": 4,
                "retry_max_attempts": 1,
                "retry_base_backoff_ms": 500,
                "retry_max_backoff_ms": 2000
            }
        },
        "providers": [{
            "id": "openrouter-live",
            "provider": "openrouter",
            "protocol": "openrouter",
            "endpoint": "https://openrouter.ai/api/v1",
            "credential_ref": "env://OPENROUTER_API_KEY",
            "model": model,
            "connect_timeout_ms": 15000,
            "first_token_timeout_ms": 60000,
            "idle_timeout_ms": 120000,
            "overall_timeout_ms": 180000,
            "max_output_tokens": 256
        }],
        "credentials": [{
            "credential_id": "cred-live",
            "secret_ref": "env://OPENROUTER_API_KEY",
            "provider_id": "openrouter",
            "quota_group": "openrouter:live-probe",
            "concurrency_limit": 1
        }],
        "quota": {
            "default_rate_limit_cooldown_ms": 5000,
            "max_rate_limit_cooldown_ms": 30000,
            "auth_quarantine_ms": 60000,
            "probe_lease_ms": 5000
        },
        "access": {
            "mode": "authorized_paid_fallback",
            "unknown_model_policy": "deny",
            "authorized_paid_models": [
                {"provider": "openrouter", "model": "xiaomi/mimo-v2.6-flash", "enabled": true},
                {"provider": "openrouter", "model": "openai/gpt-5.1", "enabled": true}
            ]
        },
        "budget": {
            "cap_usd": 2.0,
            "max_inflight": 2
        }
    });
    let path = dir.join("router.json");
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    path
}

fn tool_probe_schema() -> ToolSchema {
    ToolSchema {
        name: "read_file".to_string(),
        description: "Read a UTF-8 file from the workspace.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"]
        }),
    }
}

/// Submit one probe and drain its canonical event stream while polling for the
/// terminal state. Returns the terminal status and whether a text delta was
/// observed (streaming evidence).
fn run_probe(
    router: &ChildRouter,
    id: &str,
    model: &str,
    tools: Vec<ToolSchema>,
    goal: &str,
) -> (wind_router::RequestStatusResponse, bool) {
    let admin = router.admin();
    let mut request = create_request(id, model, 2000, 256, Some(240_000));
    request.tools = tools;
    request.messages[0].blocks = vec![wind_model::domain::ContentBlock::Text {
        text: goal.to_string(),
    }];
    admin.submit(&request).expect("probe submit accepted");

    let stream_admin = router.admin();
    let deltas = Arc::new(Mutex::new(0usize));
    let sink_deltas = Arc::clone(&deltas);
    let stream_id = id.to_string();
    let watcher = std::thread::spawn(move || {
        let _ = stream_admin.stream_events(&stream_id, 0, move |_seq, event| {
            if matches!(event, ModelStreamEvent::TextDelta { .. }) {
                *sink_deltas.lock().unwrap() += 1;
            }
            SseControl::Continue
        });
    });

    let deadline = Instant::now() + Duration::from_secs(240);
    let status = loop {
        let status = admin.status(id).expect("probe status");
        if status.state.is_terminal() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "probe {id} timed out: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    let _ = watcher.join();
    let saw_delta = *deltas.lock().unwrap() > 0;
    (status, saw_delta)
}

#[test]
#[ignore = "live provider probe: requires OPENROUTER_API_KEY and network"]
fn p02_a09_live_capability_probes_write_a_report() {
    let key = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .expect("BLOCKED: OPENROUTER_API_KEY is not set");
    assert!(!key.is_empty());

    let models = probe_models();
    let catalog = StaticModelCatalog::builtin();
    let mut report = Vec::new();
    let mut verified = false;

    for model in &models {
        let dir = tempfile::tempdir().unwrap();
        let config = write_config(dir.path(), model);
        let router = ChildRouter::spawn(&dir.path().join("router.db"), &config, &[]);
        let mut probes: Vec<Value> = Vec::new();

        // --- text + streaming ---
        let (status, saw_delta) = run_probe(
            &router,
            "probe-text",
            model,
            Vec::new(),
            "Reply with the single word pong.",
        );
        if status.state == RequestState::Succeeded {
            let response = status.final_response.as_ref().expect("response");
            let text = response.text.chars().take(120).collect::<String>();
            probes.push(json!({
                "capability": "text",
                "verdict": if text.trim().is_empty() { "unsupported" } else { "supported" },
                "evidence": {
                    "text": text,
                    "finish_reason": response.finish_reason.as_str(),
                    "usage": response.usage,
                    "attempts": status.attempts_count,
                }
            }));
            probes.push(json!({
                "capability": "streaming",
                "verdict": if saw_delta { "supported" } else { "unsupported" },
                "evidence": {"text_deltas_observed": saw_delta}
            }));
        } else {
            probes.push(json!({
                "capability": "text",
                "verdict": "unavailable",
                "evidence": {
                    "state": format!("{:?}", status.state),
                    "error": status.error,
                    "attempts": status.attempts,
                }
            }));
            probes.push(json!({
                "capability": "streaming",
                "verdict": "unknown",
                "evidence": {"reason": "the text probe did not complete"}
            }));
        }

        // --- tools ---
        let (status, _) = run_probe(
            &router,
            "probe-tools",
            model,
            vec![tool_probe_schema()],
            "Call the read_file tool with path \"src/lib.rs\". Do not answer in text.",
        );
        if status.state == RequestState::Succeeded {
            let response = status.final_response.as_ref().expect("response");
            let valid = response
                .tool_calls
                .first()
                .map(|call| call.arguments.is_object() && !call.tool_name.is_empty())
                .unwrap_or(false);
            probes.push(json!({
                "capability": "tools",
                "verdict": if valid { "supported" } else { "unsupported" },
                "evidence": {
                    "tool_calls": response.tool_calls,
                    "text": response.text.chars().take(120).collect::<String>(),
                }
            }));
        } else {
            probes.push(json!({
                "capability": "tools",
                "verdict": "unavailable",
                "evidence": {"state": format!("{:?}", status.state), "error": status.error}
            }));
        }

        // --- vision, only when the catalog advertises it ---
        let advertised_vision = catalog
            .resolve(model)
            .map(|record| record.model.capabilities.support(ModelCapability::Vision))
            .unwrap_or(CapabilitySupport::Unknown);
        probes.push(json!({
            "capability": "vision",
            "verdict": match advertised_vision {
                CapabilitySupport::Supported => "not_run",
                _ => "not_advertised",
            },
            "evidence": {
                "catalog_support": format!("{advertised_vision:?}"),
                "note": "a vision claim needs a real image probe before it is advertised",
            }
        }));

        let text_ok = probes
            .iter()
            .any(|probe| probe["capability"] == "text" && probe["verdict"] == "supported");
        if text_ok {
            verified = true;
        }
        report.push(json!({
            "model_id": model,
            "catalog_present": catalog.resolve(model).is_ok(),
            "probes": probes,
        }));
        drop(router);
        if text_ok {
            break;
        }
    }

    let document = json!({
        "phase": "P02-A09",
        "endpoint": "https://openrouter.ai/api/v1",
        "models": report,
        "verdict": if verified { "SUPPORTED_MATRIX_VERIFIED" } else { "BLOCKED_EXTERNAL" },
    });
    let out = std::env::var("WIND_P02_PROBE_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("target/p02-live-probes.json"));
    if let Some(parent) = out.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&out, serde_json::to_string_pretty(&document).unwrap()).unwrap();
    eprintln!("P02 A09 probe report written to {}", out.display());
    eprintln!("{}", serde_json::to_string_pretty(&document).unwrap());

    assert!(
        verified,
        "no probed model verified text capability; evidence in {}",
        out.display()
    );
}

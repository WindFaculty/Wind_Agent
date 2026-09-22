//! P02 A03 helper — capture a real provider stream for the replay test.
//!
//! Opt-in (`#[ignore]`): requires `OPENROUTER_API_KEY` and network. The raw SSE
//! bytes are saved verbatim (the request carries no secrets, so the response
//! needs no redaction beyond the API key never being echoed). The default model
//! is the free `nex-agi/nex-n2.5-pro:free`; a paid model can be selected with
//! `WIND_P02_CAPTURE_MODEL` when a reasoning/tool stream needs one.

use std::time::Duration;

use serde_json::json;

/// Signals required from a clean capture: a reasoning delta, a tool-call delta
/// and a clean `[DONE]` without a mid-stream provider error.
fn stream_signals(raw: &str) -> (bool, bool, bool) {
    let mut reasoning = false;
    let mut tool = false;
    let mut done = false;
    let mut error = false;
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            done = true;
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if value.get("error").is_some() {
            error = true;
        }
        let Some(delta) = value.pointer("/choices/0/delta") else {
            continue;
        };
        for field in ["reasoning", "reasoning_content"] {
            if delta
                .get(field)
                .and_then(|value| value.as_str())
                .map(str::is_empty)
                .map(|empty| !empty)
                .unwrap_or(false)
            {
                reasoning = true;
            }
        }
        if delta.get("tool_calls").is_some() {
            tool = true;
        }
    }
    (reasoning, tool, done && !error)
}

#[test]
#[ignore = "live capture: requires OPENROUTER_API_KEY and network"]
fn p02_capture_live_stream_to_fixture() {
    let key = std::env::var("OPENROUTER_API_KEY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .expect("BLOCKED: OPENROUTER_API_KEY is not set");
    let model = std::env::var("WIND_P02_CAPTURE_MODEL")
        .unwrap_or_else(|_| "openrouter/nex-agi/nex-n2.5-pro:free".to_string());
    let provider_model = model
        .strip_prefix("openrouter/")
        .unwrap_or(&model)
        .to_string();

    let body = json!({
        "model": provider_model,
        "stream": true,
        "stream_options": {"include_usage": true},
        "max_tokens": 256,
        "messages": [
            {"role": "system", "content": "You are a coding agent. Think briefly, then use tools."},
            {"role": "user", "content": "Call the read_file tool with path \"src/lib.rs\". Do not answer in text."}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a UTF-8 file from the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"]
                }
            }
        }]
    });

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("capture runtime");
    // A free upstream can emit a mid-stream 504; accept only a clean stream
    // that finished with [DONE] and carried reasoning plus a tool call.
    let mut raw = String::new();
    let mut clean = false;
    for attempt in 1..=4 {
        let text = runtime.block_on(async {
            let client = reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .build()
                .expect("capture client");
            let response = client
                .post("https://openrouter.ai/api/v1/chat/completions")
                .header("Authorization", format!("Bearer {key}"))
                .header("Content-Type", "application/json")
                .header("User-Agent", "windagent-p02-capture/0.1")
                .json(&body)
                .send()
                .await
                .expect("capture request");
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            assert!(status.is_success(), "capture failed: {status}: {text}");
            assert!(
                !text.contains(&key),
                "the provider echoed the credential; refusing to save"
            );
            text
        });
        let (has_reasoning, has_tool, clean_done) = stream_signals(&text);
        clean = has_reasoning && has_tool && clean_done;
        eprintln!(
            "capture attempt {attempt}: bytes={} clean_done={clean_done} \
             reasoning={has_reasoning} tool_calls={has_tool}",
            text.len()
        );
        raw = text;
        if clean {
            break;
        }
        std::thread::sleep(Duration::from_secs(3));
    }

    let (has_reasoning, has_tool, _) = stream_signals(&raw);
    assert!(
        clean,
        "no clean captured stream after 4 attempts (done/reasoning/tool_calls required)"
    );
    let out = std::env::var("WIND_P02_CAPTURE_OUT")
        .unwrap_or_else(|_| "target/p02-captured-stream.sse".to_string());
    let out = std::path::PathBuf::from(out);
    if let Some(parent) = out.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&out, &raw).expect("write captured stream");
    eprintln!(
        "captured {} bytes to {} (reasoning={has_reasoning}, tool_calls={has_tool})",
        raw.len(),
        out.display()
    );
    assert!(
        has_tool,
        "the captured stream must contain a tool call for the A03 replay"
    );
    assert!(
        has_reasoning,
        "the captured stream must contain reasoning deltas for the A03 replay"
    );
}

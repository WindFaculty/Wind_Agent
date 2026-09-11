use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const API_BASE: &str = "https://openrouter.ai/api/v1";
const SMOKE_MODEL: &str = "openai/gpt-4o-mini";
const TOOL_MODEL: &str = "openai/gpt-4o-mini";
const REASONING_MODEL: &str = "openai/gpt-5-nano";

struct Check {
    id: &'static str,
    name: &'static str,
    passed: bool,
    detail: String,
    measurement: Value,
}

#[derive(Default)]
struct Assembler {
    content: String,
    reasoning: String,
    reasoning_details: u32,
    tool_calls: BTreeMap<usize, ToolCallAccumulator>,
    error: Option<Value>,
    done: bool,
    malformed: Option<String>,
    usage: Option<Value>,
    finish_reason: Option<String>,
}

#[derive(Default)]
struct ToolCallAccumulator {
    id: String,
    name: String,
    arguments: String,
}

impl Assembler {
    fn feed_chunk_text(&mut self, text: &str) {
        for line in text.lines() {
            self.feed_line(line.trim());
        }
    }

    fn feed_stream(&mut self, pending: &mut String) {
        while let Some(position) = pending.find('\n') {
            let line: String = pending.drain(..=position).collect();
            self.feed_line(line.trim_end_matches(['\r', '\n']).trim());
        }
    }

    fn flush_remainder(&mut self, pending: &mut String) {
        if !pending.trim().is_empty() {
            let line = pending.trim().to_string();
            self.feed_line(&line);
        }
        pending.clear();
    }

    fn feed_line(&mut self, line: &str) {
        if line.is_empty() || !line.starts_with("data:") {
            return;
        }
        let payload = line.trim_start_matches("data:").trim();
        if payload == "[DONE]" {
            self.done = true;
            return;
        }
        let value: Value = match serde_json::from_str(payload) {
            Ok(value) => value,
            Err(error) => {
                self.malformed = Some(format!("{error}: {}", &payload[..payload.len().min(120)]));
                return;
            }
        };
        if let Some(error) = value.get("error") {
            self.error = Some(error.clone());
            return;
        }
        if let Some(usage) = value.get("usage") {
            if !usage.is_null() {
                self.usage = Some(usage.clone());
            }
        }
        let Some(choice) = value
            .get("choices")
            .and_then(|choices| choices.as_array())
            .and_then(|choices| choices.first())
        else {
            return;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_string());
            if reason == "error" {
                self.error = Some(json!({"type": "finish_reason_error"}));
            }
        }
        let Some(delta) = choice.get("delta") else {
            return;
        };
        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            self.content.push_str(content);
        }
        if let Some(reasoning) = delta.get("reasoning").and_then(Value::as_str) {
            self.reasoning.push_str(reasoning);
        }
        if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
            self.reasoning_details += details.len() as u32;
        }
        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in tool_calls {
                let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let entry = self.tool_calls.entry(index).or_default();
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        entry.id = id.to_string();
                    }
                }
                if let Some(function) = call.get("function") {
                    if let Some(name) = function.get("name").and_then(Value::as_str) {
                        entry.name.push_str(name);
                    }
                    if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                        entry.arguments.push_str(arguments);
                    }
                }
            }
        }
    }
}

fn main() {
    let api_key = match std::env::var("OPENROUTER_API_KEY") {
        Ok(key) if !key.trim().is_empty() => key,
        _ => {
            println!("SP-06 provider spike: BLOCKED — OPENROUTER_API_KEY không có trong môi trường");
            println!("Không chạy live; chỉ ghi nhận fixture local để G03 dùng.");
            std::process::exit(2);
        }
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .expect("client");

    let mut checks = Vec::new();
    checks.push(check_catalog(&client));
    checks.push(check_live_text_stream(&client, &api_key));
    checks.push(check_live_tool_call(&client, &api_key));
    checks.push(check_live_reasoning(&client, &api_key));
    checks.push(check_live_cancel(&client, &api_key));
    checks.push(check_live_error(&client, &api_key));
    checks.push(check_local_fixture());

    let passed = checks.iter().filter(|check| check.passed).count();
    let total = checks.len();
    println!("\n== RESULT {passed}/{total} passed ==");
    for check in &checks {
        println!(
            "[{}] {} — {}",
            if check.passed { "PASS" } else { "FAIL" },
            check.id,
            check.detail
        );
    }

    let report = json!({
        "spike": "SP-06",
        "timestamp_unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(),
        "provider": "OpenRouter",
        "smoke_model": SMOKE_MODEL,
        "checks": checks.iter().map(|check| json!({
            "id": check.id, "name": check.name, "passed": check.passed,
            "detail": check.detail, "measurement": check.measurement,
        })).collect::<Vec<_>>(),
        "passed": passed,
        "total": total,
        "credential": "OPENROUTER_API_KEY từ môi trường; không log giá trị",
    });
    let evidence_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("evidence");
    fs::create_dir_all(&evidence_dir).unwrap();
    let out = evidence_dir.join("run.json");
    fs::write(&out, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("\nevidence: {}", out.display());
    if passed != total {
        std::process::exit(1);
    }
}

fn check_catalog(client: &reqwest::blocking::Client) -> Check {
    let response = client
        .get(format!("{API_BASE}/models"))
        .header("User-Agent", "windagent-sp06/0.1")
        .send();
    let (status, body) = match response {
        Ok(response) => {
            let status = response.status().as_u16();
            let body = response.text().unwrap_or_default();
            (status, body)
        }
        Err(error) => {
            return Check {
                id: "C1_CATALOG",
                name: "Đọc catalog model công khai từ nguồn chính thức",
                passed: false,
                detail: format!("request_failed: {error}"),
                measurement: json!({"error": error.to_string()}),
            }
        }
    };
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let models = parsed
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tool_models: Vec<&Value> = models
        .iter()
        .filter(|model| {
            model
                .get("supported_parameters")
                .and_then(Value::as_array)
                .map(|parameters| parameters.iter().any(|value| value == "tools"))
                .unwrap_or(false)
        })
        .collect();
    let find = |id: &str| models.iter().find(|model| model["id"] == id).cloned();
    let smoke = find(SMOKE_MODEL);
    let primary = find("anthropic/claude-sonnet-5");
    let fallback = find("openai/gpt-5.1");
    let candidate_summary = |model: &Option<Value>| -> Value {
        match model {
            Some(model) => json!({
                "id": model["id"],
                "context_length": model["context_length"],
                "prompt_price": model["pricing"]["prompt"],
                "completion_price": model["pricing"]["completion"],
                "tools": model["supported_parameters"]
                    .as_array()
                    .map(|parameters| parameters.iter().any(|value| value == "tools"))
                    .unwrap_or(false),
            }),
            None => json!(null),
        }
    };
    let passed = status == 200 && models.len() > 100 && tool_models.len() > 50 && smoke.is_some();
    Check {
        id: "C1_CATALOG",
        name: "Đọc catalog model công khai từ nguồn chính thức",
        passed,
        detail: format!(
            "status={status} models={} tool_models={} smoke_present={} primary_present={} fallback_present={}",
            models.len(),
            tool_models.len(),
            smoke.is_some(),
            primary.is_some(),
            fallback.is_some()
        ),
        measurement: json!({
            "status": status,
            "model_count": models.len(),
            "tool_model_count": tool_models.len(),
            "smoke_model": candidate_summary(&smoke),
            "primary_candidate": candidate_summary(&primary),
            "fallback_candidate": candidate_summary(&fallback),
        }),
    }
}

fn stream_request(
    client: &reqwest::blocking::Client,
    api_key: &str,
    _model: &str,
    body: Value,
) -> Result<reqwest::blocking::Response, String> {
    client
        .post(format!("{API_BASE}/chat/completions"))
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .map_err(|error| error.to_string())
}

fn check_live_text_stream(client: &reqwest::blocking::Client, api_key: &str) -> Check {
    let body = json!({
        "model": SMOKE_MODEL,
        "stream": true,
        "stream_options": {"include_usage": true},
        "max_tokens": 24,
        "messages": [{"role": "user", "content": "Reply with exactly: wind agent smoke ok"}]
    });
    let started = Instant::now();
    let mut response = match stream_request(client, api_key, SMOKE_MODEL, body) {
        Ok(response) => response,
        Err(error) => {
            return Check {
                id: "C2_LIVE_TEXT_STREAM",
                name: "Live text stream + usage",
                passed: false,
                detail: format!("request_failed: {error}"),
                measurement: json!({"error": error}),
            }
        }
    };
    let status = response.status().as_u16();
    let mut assembler = Assembler::default();
    let mut first_token_ms: Option<u128> = None;
    let mut chunks = 0u32;
    let mut buffer = [0u8; 4096];
    let mut pending = String::new();
    loop {
        match response.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                chunks += 1;
                pending.push_str(&String::from_utf8_lossy(&buffer[..read]));
                if first_token_ms.is_none() && pending.contains("data:") {
                    first_token_ms = Some(started.elapsed().as_millis());
                }
                assembler.feed_chunk_text(&pending);
                pending.clear();
            }
            Err(error) => {
                assembler.malformed = Some(format!("read error: {error}"));
                break;
            }
        }
    }
    assembler.flush_remainder(&mut pending);
    let text = assembler.content.trim().to_string();
    let passed = status == 200 && !text.is_empty() && assembler.error.is_none();
    Check {
        id: "C2_LIVE_TEXT_STREAM",
        name: "Live text stream + usage",
        passed,
        detail: format!(
            "status={status} chunks={chunks} first_token_ms={first_token_ms:?} text={text:?} usage={}",
            assembler.usage.is_some()
        ),
        measurement: json!({
            "status": status, "chunks": chunks, "first_token_ms": first_token_ms,
            "text": text, "usage": assembler.usage, "error": assembler.error,
            "done_marker": assembler.done, "malformed": assembler.malformed
        }),
    }
}

fn check_live_tool_call(client: &reqwest::blocking::Client, api_key: &str) -> Check {
    let body = json!({
        "model": TOOL_MODEL,
        "stream": true,
        "stream_options": {"include_usage": true},
        "max_tokens": 160,
        "messages": [{"role": "user", "content": "Call the get_weather tool for Hanoi. Do not answer in text."}],
        "tools": [{
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Get current weather for a city",
                "parameters": {
                    "type": "object",
                    "properties": {"city": {"type": "string"}},
                    "required": ["city"]
                }
            }
        }],
        "tool_choice": "auto"
    });
    let mut response = match stream_request(client, api_key, TOOL_MODEL, body) {
        Ok(response) => response,
        Err(error) => {
            return Check {
                id: "C3_LIVE_TOOL_CALL",
                name: "Live tool-call streaming fragments",
                passed: false,
                detail: format!("request_failed: {error}"),
                measurement: json!({"error": error}),
            }
        }
    };
    let status = response.status().as_u16();
    let mut assembler = Assembler::default();
    let mut buffer = [0u8; 4096];
    let mut pending = String::new();
    loop {
        match response.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                pending.push_str(&String::from_utf8_lossy(&buffer[..read]));
                assembler.feed_stream(&mut pending);
            }
            Err(error) => {
                assembler.malformed = Some(format!("read error: {error}"));
                break;
            }
        }
    }
    assembler.flush_remainder(&mut pending);
    let calls: Vec<Value> = assembler
        .tool_calls
        .values()
        .map(|call| {
            let arguments: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
            json!({"id": call.id, "name": call.name, "arguments_raw": call.arguments, "arguments": arguments})
        })
        .collect();
    let first = calls.first();
    let name_ok = first
        .and_then(|call| call["name"].as_str())
        .map(|name| name == "get_weather")
        .unwrap_or(false);
    let args_ok = first
        .map(|call| call["arguments"].is_object() && call["arguments"]["city"].is_string())
        .unwrap_or(false);
    let passed = status == 200 && name_ok && args_ok && assembler.error.is_none();
    Check {
        id: "C3_LIVE_TOOL_CALL",
        name: "Live tool-call streaming fragments",
        passed,
        detail: format!("status={status} calls={} name_ok={name_ok} args_ok={args_ok}", calls.len()),
        measurement: json!({
            "status": status, "calls": calls, "usage": assembler.usage,
            "error": assembler.error, "malformed": assembler.malformed
        }),
    }
}

fn check_live_reasoning(client: &reqwest::blocking::Client, api_key: &str) -> Check {
    let body = json!({
        "model": REASONING_MODEL,
        "stream": true,
        "stream_options": {"include_usage": true},
        "max_tokens": 700,
        "messages": [{"role": "user", "content": "What is 17 * 23? Reply with the number only."}]
    });
    let mut response = match stream_request(client, api_key, REASONING_MODEL, body) {
        Ok(response) => response,
        Err(error) => {
            return Check {
                id: "C7_LIVE_REASONING",
                name: "Reasoning model: reasoning tách khỏi content, budget tính cả reasoning",
                passed: false,
                detail: format!("request_failed: {error}"),
                measurement: json!({"error": error}),
            }
        }
    };
    let status = response.status().as_u16();
    let mut assembler = Assembler::default();
    let mut buffer = [0u8; 4096];
    let mut pending = String::new();
    loop {
        match response.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                pending.push_str(&String::from_utf8_lossy(&buffer[..read]));
                assembler.feed_stream(&mut pending);
            }
            Err(error) => {
                assembler.malformed = Some(format!("read error: {error}"));
                break;
            }
        }
    }
    assembler.flush_remainder(&mut pending);
    let content = assembler.content.trim().to_string();
    let reasoning_signal = assembler.reasoning_details > 0 || !assembler.reasoning.is_empty();
    let passed = status == 200 && !content.is_empty() && reasoning_signal && assembler.usage.is_some();
    Check {
        id: "C7_LIVE_REASONING",
        name: "Reasoning model: reasoning tách khỏi content, budget tính cả reasoning",
        passed,
        detail: format!(
            "status={status} content={content:?} reasoning_chars={} reasoning_details={} finish={:?} usage={}",
            assembler.reasoning.len(),
            assembler.reasoning_details,
            assembler.finish_reason,
            assembler.usage.is_some()
        ),
        measurement: json!({
            "status": status, "content": content,
            "reasoning_chars": assembler.reasoning.len(),
            "reasoning_details": assembler.reasoning_details,
            "finish_reason": assembler.finish_reason,
            "usage": assembler.usage, "error": assembler.error, "malformed": assembler.malformed
        }),
    }
}

fn check_live_cancel(client: &reqwest::blocking::Client, api_key: &str) -> Check {
    let body = json!({
        "model": SMOKE_MODEL,
        "stream": true,
        "max_tokens": 512,
        "messages": [{"role": "user", "content": "Count from 1 to 300, one number per line."}]
    });
    let mut response = match stream_request(client, api_key, SMOKE_MODEL, body) {
        Ok(response) => response,
        Err(error) => {
            return Check {
                id: "C4_LIVE_CANCEL",
                name: "Hủy stream sau token đầu (drop connection)",
                passed: false,
                detail: format!("request_failed: {error}"),
                measurement: json!({"error": error}),
            }
        }
    };
    let status = response.status().as_u16();
    let mut buffer = [0u8; 2048];
    let first_read = response.read(&mut buffer);
    let first_bytes = first_read.as_ref().map(|read| *read).unwrap_or(0);
    let started = Instant::now();
    drop(response);
    let drop_ms = started.elapsed().as_millis();
    let passed = status == 200 && first_bytes > 0 && drop_ms < 1000;
    Check {
        id: "C4_LIVE_CANCEL",
        name: "Hủy stream sau token đầu (drop connection)",
        passed,
        detail: format!("status={status} first_read_bytes={first_bytes} drop_ms={drop_ms}"),
        measurement: json!({
            "status": status, "first_read_bytes": first_bytes, "drop_ms": drop_ms,
            "note": "Hủy phía client; upstream có thể vẫn sinh thêm token — G03 cần cancel request riêng nếu provider hỗ trợ"
        }),
    }
}

fn check_live_error(client: &reqwest::blocking::Client, api_key: &str) -> Check {
    let body = json!({
        "model": "openrouter/definitely-not-a-real-model",
        "stream": true,
        "max_tokens": 8,
        "messages": [{"role": "user", "content": "hi"}]
    });
    match stream_request(client, api_key, "openrouter/definitely-not-a-real-model", body) {
        Ok(response) => {
            let status = response.status().as_u16();
            let text = response.text().unwrap_or_default();
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let shape_ok = parsed.get("error").is_some()
                || parsed
                    .get("choices")
                    .and_then(|choices| choices.as_array())
                    .map(|choices| !choices.is_empty())
                    .unwrap_or(false);
            let passed = (400..500).contains(&status) && shape_ok;
            Check {
                id: "C5_LIVE_ERROR",
                name: "Provider trả lỗi có cấu trúc cho model không hợp lệ",
                passed,
                detail: format!("status={status} shape_ok={shape_ok} body={text:.200}"),
                measurement: json!({"status": status, "body_excerpt": &text.chars().take(300).collect::<String>()}),
            }
        }
        Err(error) => Check {
            id: "C5_LIVE_ERROR",
            name: "Provider trả lỗi có cấu trúc cho model không hợp lệ",
            passed: false,
            detail: format!("transport_error: {error}"),
            measurement: json!({"error": error.to_string()}),
        },
    }
}

fn check_local_fixture() -> Check {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("provider")
        .join("scripted-sse")
        .join("scenarios.json");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let scenarios: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let list = scenarios
        .get("scenarios")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let run = |id: &str| -> Assembler {
        let mut assembler = Assembler::default();
        if let Some(scenario) = list.iter().find(|scenario| scenario["id"] == id) {
            if let Some(chunks) = scenario["chunks"].as_array() {
                for chunk in chunks {
                    if let Some(text) = chunk.as_str() {
                        assembler.feed_chunk_text(text);
                    }
                }
            }
        }
        assembler
    };

    let text_basic = run("text-basic");
    let tool_frag = run("tool-call-fragmented");
    let error_after = run("error-after-first-token");
    let malformed = run("malformed-json");

    let text_ok = text_basic.content == "Xin chào" && text_basic.error.is_none();
    let tool_ok = tool_frag
        .tool_calls
        .values()
        .next()
        .map(|call| {
            call.name == "fs.read"
                && serde_json::from_str::<Value>(&call.arguments)
                    .map(|value| value["path"] == "a.txt")
                    .unwrap_or(false)
        })
        .unwrap_or(false);
    let error_after_ok = error_after.content == "Partial" && error_after.error.is_some();
    let malformed_ok = malformed.malformed.is_some();

    let passed = text_ok && tool_ok && error_after_ok && malformed_ok && !list.is_empty();
    Check {
        id: "C6_LOCAL_FIXTURE",
        name: "Fixture SSE local cho CI: text/tool-fragment/error-after-token/malformed",
        passed,
        detail: format!(
            "scenarios={} text_ok={text_ok} tool_ok={tool_ok} error_after_ok={error_after_ok} malformed_ok={malformed_ok}",
            list.len()
        ),
        measurement: json!({
            "scenarios": list.len(), "text_ok": text_ok, "tool_ok": tool_ok,
            "error_after_ok": error_after_ok, "malformed_ok": malformed_ok
        }),
    }
}

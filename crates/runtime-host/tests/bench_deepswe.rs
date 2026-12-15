//! DeepSWE 1.1 bench runner: runs one task through the real WindAgent host
//! with the agent executing inside a G6 microVM (root-workload). Driven by
//! `tools/bench/deepswe.py`; ignored in normal test runs because it uses
//! the real provider keys, network and WHP.
//!
//! Env:
//!   DEEP_WS                  workspace (base snapshot dir, host side)
//!   DEEP_PROMPT_FILE         agent prompt file (absent = exec-only mode)
//!   DEEP_MODEL               provider/model (e.g. meta/muse-ember-1.1)
//!   DEEP_PROVIDER_BASE       custom provider base URL (registers provider)
//!   DEEP_PROVIDER_AUTH       provider auth ("bearer" reads CM WindAgentV2.Dev/<id>)
//!   DEEP_REGISTER_MODEL      present = register the model in the user catalog
//!   DEEP_FALLBACK_MODEL      provider/model used when DEEP_MODEL is rate-limited
//!                            or overloaded (routing fallback chain; the
//!                            provider must be built in, e.g. openrouter)
//!   DEEP_TIMEOUT_SECS        agent turn timeout (default 3600)
//!   DEEP_WALL_CAP_SECS       turn wall-clock cap (default 2 x DEEP_TIMEOUT_SECS)
//!   DEEP_PAUSE_ON_PROVIDER_WAIT  set 0 to disable the active-time clock (default on)
//!   DEEP_TURN_RETRIES        provider-error turn retries (default 6)
//!   DEEP_IMPORT_TIMEOUT_SECS vm/import timeout (default 900)
//!   DEEP_HOST_ENV            extra host process env, format K=V;K=V
//!   DEEP_SETUP_FILE          guest setup shell script (run in /tmp/work before prompt)
//!   DEEP_SETUP_TIMEOUT_SECS  setup exec timeout (default 1800)
//!   DEEP_EVAL_FILE           guest eval shell script (run after prompt/setup)
//!   DEEP_EVAL_TIMEOUT_SECS   eval exec timeout (default 1800)
//!   DEEP_OFFLINE_AFTER_SETUP present = vm/set_network offline after setup
//!   DEEP_IMPORT              present = vm/import into workspace at the end
//!   DEEP_VM_DATA_ROOT        VM data root (sessions live under it)
//!   DEEP_VM_RUNTIME_ROOT     nvx package root (root-workload variant)
//!   DEEP_VM_CPUS / DEEP_VM_RAM_MIB / DEEP_VM_SCRATCH_GIB / DEEP_VM_NETWORK
//!   DEEP_OUT                 output dir (windagent.json, session.jsonl, logs)

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{HostProcess, ProfileFixture};
use serde_json::{Value, json};
use windagent_vm::{
    ShareSpec, VmManager, VmNetworkPreset, VmRoot, VmSpec, saved::GUEST_WORK_TARGET,
};

fn env_str(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key}"))
}

fn opt_file(key: &str) -> Option<String> {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => {
            Some(std::fs::read_to_string(&v).unwrap_or_else(|e| panic!("read {key}={v}: {e}")))
        }
        _ => None,
    }
}

fn parse_secs(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn write_exec_outcome(out: &Path, label: &str, outcome: &windagent_vm::ExecOutcome) {
    let mut text = String::new();
    text.push_str(&format!(
        "== {label} exit={:?} timed_out={} rejected={} truncated={} elapsed_ms={} ==\n",
        outcome.exit_code,
        outcome.timed_out,
        outcome.rejected,
        outcome.truncated,
        outcome.duration.as_millis()
    ));
    text.push_str("--- stdout ---\n");
    text.push_str(&String::from_utf8_lossy(&outcome.stdout));
    text.push_str("\n--- stderr ---\n");
    text.push_str(&String::from_utf8_lossy(&outcome.stderr));
    std::fs::write(out, text).expect("write exec outcome");
}

fn write_windagent(out: &Path, result: &Value) {
    let _ = std::fs::write(
        out.join("windagent.json"),
        serde_json::to_vec_pretty(result).unwrap_or_default(),
    );
}

/// Chọn đích sao chép cho các tệp log phiên: tệp của phiên cha
/// (`<session_id>.jsonl`) thành `session.jsonl`, mọi tệp khác thành
/// `subagent-<stem>.jsonl` để log của sub-agent không ghi đè log cha.
/// Không tìm thấy tệp cha thì tệp đầu tiên (theo thứ tự đã sắp) giữ hành vi
/// cũ `session.jsonl`. Thuần theo danh sách đường dẫn để test được.
fn session_artifact_targets(files: &[PathBuf], session_id: &str) -> Vec<(PathBuf, String)> {
    let parent = files.iter().position(|path| {
        path.file_stem()
            .is_some_and(|stem| stem.to_string_lossy() == session_id)
    });
    files
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let dest = if Some(index) == parent || (parent.is_none() && index == 0) {
                "session.jsonl".to_string()
            } else {
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "unknown".to_string());
                format!("subagent-{stem}.jsonl")
            };
            (path.clone(), dest)
        })
        .collect()
}

/// Copies the parent session `*.jsonl`, sub-agent logs and host logs into
/// `DEEP_OUT` (best effort). The parent log is selected by `session_id`;
/// sub-agent logs go to `subagent-<stem>.jsonl` instead of overwriting it.
fn copy_artifacts(profile_root: &Path, out: &Path, session_id: &str) {
    let mut files: Vec<PathBuf> = walk(&profile_root.join("sessions"))
        .into_iter()
        .filter(|entry| entry.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    files.sort();
    if !files.is_empty()
        && !files.iter().any(|path| {
            path.file_stem()
                .is_some_and(|stem| stem.to_string_lossy() == session_id)
        })
    {
        eprintln!(
            "deepswe: không thấy log của phiên cha {session_id}.jsonl; \
             dùng tệp log đầu tiên làm session.jsonl"
        );
    }
    for (src, dest) in session_artifact_targets(&files, session_id) {
        let _ = std::fs::copy(&src, out.join(dest));
    }
    for log in walk(&profile_root.join("logs")) {
        let _ = std::fs::copy(&log, out.join("host.log"));
    }
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text.to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Parses `DEEP_HOST_ENV` (`K=V;K=V`); segments without `=` are skipped and
/// values may contain `=`.
fn parse_deep_host_env(value: Option<&str>) -> Vec<(String, String)> {
    let Some(value) = value else {
        return Vec::new();
    };
    value
        .split(';')
        .filter_map(|part| {
            let part = part.trim();
            let (key, val) = part.split_once('=')?;
            Some((key.trim().to_string(), val.to_string()))
        })
        .collect()
}

/// The active-time clock pauses on provider waits unless disabled with `0`.
fn pause_enabled(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

fn parse_jsonl_lines(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

/// Provider-wait seconds over parsed session JSONL lines (records carrying
/// `type`/`payload`, or flat payloads): first-byte latency beyond 15 s on
/// every finished model call, plus for `stop_reason == "error"` calls their
/// whole duration and the gap until the next `model_call_started`.
/// `extra_secs` is the harness's own retry back-off, added verbatim.
/// All timestamps are unix milliseconds.
fn provider_wait_secs(lines: &[Value], extra_secs: f64) -> f64 {
    let mut wait = extra_secs.max(0.0);
    let mut error_ended: Option<i64> = None;
    for line in lines {
        let payload = line.get("payload").unwrap_or(line);
        let type_name = line
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| payload.get("type").and_then(Value::as_str));
        match type_name {
            Some("model_call_finished") => {
                if let Some(first_byte_ms) = payload.get("first_byte_ms").and_then(Value::as_u64) {
                    wait += first_byte_ms.saturating_sub(15_000) as f64 / 1000.0;
                }
                if payload.get("stop_reason").and_then(Value::as_str) == Some("error")
                    && let (Some(started), Some(ended)) = (
                        payload.get("started").and_then(Value::as_i64),
                        payload.get("ended").and_then(Value::as_i64),
                    )
                {
                    wait += (ended - started).max(0) as f64 / 1000.0;
                    error_ended = Some(ended);
                }
            }
            Some("model_call_started") => {
                if let Some(ended) = error_ended.take()
                    && let Some(ts) = line
                        .get("ts")
                        .and_then(Value::as_i64)
                        .or_else(|| payload.get("ts").and_then(Value::as_i64))
                        .or_else(|| payload.get("started").and_then(Value::as_i64))
                {
                    wait += (ts - ended).max(0) as f64 / 1000.0;
                }
            }
            _ => {}
        }
    }
    wait
}

fn find_session_jsonl(profile_root: &Path, session_id: &str) -> Option<PathBuf> {
    let wanted = format!("{session_id}.jsonl");
    let candidates: Vec<PathBuf> = walk(&profile_root.join("sessions"))
        .into_iter()
        .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    candidates
        .iter()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy() == wanted)
        })
        .cloned()
        .or_else(|| candidates.into_iter().next())
}

fn provider_wait_from_disk(profile_root: &Path, session_id: &str, retry_backoff_secs: f64) -> f64 {
    let Some(path) = find_session_jsonl(profile_root, session_id) else {
        return retry_backoff_secs;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return retry_backoff_secs;
    };
    let text = String::from_utf8_lossy(&bytes);
    // The harness back-off sleep already lies inside the gap between the
    // failed call's end and the next model_call_started, which
    // provider_wait_secs counts; adding it again would double-count it.
    // Only a back-off still in progress (no next call yet) is missing; use
    // the larger of the two so that case is still covered.
    let from_log = provider_wait_secs(&parse_jsonl_lines(&text), 0.0);
    from_log.max(retry_backoff_secs)
}

#[derive(Debug, PartialEq)]
enum TurnFailure {
    Provider,
    MaxSteps,
    Other,
}

fn classify_turn_failure(error_text: &str) -> TurnFailure {
    if error_text.contains("Provider trả lỗi") {
        TurnFailure::Provider
    } else if error_text.contains("vượt quá số bước tối đa") {
        TurnFailure::MaxSteps
    } else {
        TurnFailure::Other
    }
}

/// Back-off before provider-error retry `retry_index` (0-based):
/// 60, 120, 240, 480, 600, 600, then 600 s.
fn provider_backoff_secs(retry_index: u32) -> u64 {
    const TABLE: [u64; 6] = [60, 120, 240, 480, 600, 600];
    TABLE[(retry_index.min(5)) as usize]
}

fn turn_failure_text(state: &Value) -> String {
    match state.get("error") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => state.to_string(),
    }
}

#[test]
#[ignore = "uses real Credential Manager keys, network and WHP (DeepSWE bench)"]
fn deepswe_bench_one() {
    let workspace = env_str("DEEP_WS");
    let model = env_str("DEEP_MODEL");
    let (provider, model_id) = model.split_once('/').expect("provider/model");
    let timeout = parse_secs("DEEP_TIMEOUT_SECS", 3600);
    let setup_timeout = parse_secs("DEEP_SETUP_TIMEOUT_SECS", 1800);
    let eval_timeout = parse_secs("DEEP_EVAL_TIMEOUT_SECS", 1800);
    let out = PathBuf::from(env_str("DEEP_OUT"));
    std::fs::create_dir_all(&out).expect("out dir");
    let data_root = PathBuf::from(env_str("DEEP_VM_DATA_ROOT"));
    let runtime_root = PathBuf::from(env_str("DEEP_VM_RUNTIME_ROOT"));
    let cpus: u64 = std::env::var("DEEP_VM_CPUS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let ram_mib: u64 = std::env::var("DEEP_VM_RAM_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8192);
    let scratch_gib: u64 = std::env::var("DEEP_VM_SCRATCH_GIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let network = std::env::var("DEEP_VM_NETWORK").unwrap_or_else(|_| "default".to_string());
    let offline_after_setup = std::env::var_os("DEEP_OFFLINE_AFTER_SETUP").is_some();
    let do_import = std::env::var_os("DEEP_IMPORT").is_some();
    let started_all = Instant::now();
    let prompt_present = std::env::var_os("DEEP_PROMPT_FILE").is_some();
    let pause_on = pause_enabled(std::env::var("DEEP_PAUSE_ON_PROVIDER_WAIT").ok().as_deref());
    let wall_cap_secs = parse_secs("DEEP_WALL_CAP_SECS", timeout.saturating_mul(2));
    let turn_retries_max = parse_secs("DEEP_TURN_RETRIES", 6);
    let host_env = parse_deep_host_env(std::env::var("DEEP_HOST_ENV").ok().as_deref());

    let profile = ProfileFixture::new();
    let catalog = profile.root().join("catalog");
    std::fs::create_dir_all(&catalog).expect("catalog dir");
    let register = std::env::var_os("DEEP_REGISTER_MODEL").is_some();
    let mut user_catalog = json!({ "models": [{
        "provider_id": provider, "model_id": model_id, "display_name": model_id,
        "context_window": 1_048_576, "max_output_tokens": 32_768,
        "supports_tools": true, "supports_reasoning": true,
    }]});
    let fallback = std::env::var("DEEP_FALLBACK_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let fallback_ref = fallback.as_deref().map(|value| {
        let (fb_provider, fb_model) = value.split_once('/').expect("fallback provider/model");
        json!({ "provider_id": fb_provider, "model_id": fb_model })
    });
    if let Some(reference) = &fallback_ref {
        user_catalog["models"]
            .as_array_mut()
            .expect("models")
            .push(json!({
                "provider_id": reference["provider_id"], "model_id": reference["model_id"],
                "display_name": reference["model_id"],
                "context_window": 1_048_576, "max_output_tokens": 32_768,
                "supports_tools": true, "supports_reasoning": true,
            }));
    }
    if let Ok(base_url) = std::env::var("DEEP_PROVIDER_BASE") {
        let auth = std::env::var("DEEP_PROVIDER_AUTH").unwrap_or_else(|_| "none".to_string());
        user_catalog["providers"] = json!([{
            "id": provider, "name": provider, "protocol": "openai_chat",
            "base_url": base_url, "auth": auth,
        }]);
    }
    if register {
        std::fs::write(catalog.join("models.user.json"), user_catalog.to_string())
            .expect("user catalog");
    }

    let mut result = json!({ "model": model, "phases": {} });
    write_windagent(&out, &result);
    // The phase sequence runs inside catch_unwind so a panic in any phase
    // still copies session/host artifacts and writes windagent.json below;
    // `profile` (temp dir) lives outside the closure so it outlives the copy.
    let mut run_body = || {
        let mut host_extra: Vec<(&str, String)> = vec![
            (
                "WINDAGENT_VM_DATA_ROOT",
                data_root.to_string_lossy().into_owned(),
            ),
            (
                "WINDAGENT_NVX_RUNTIME_ROOT",
                runtime_root.to_string_lossy().into_owned(),
            ),
        ];
        for (key, value) in &host_env {
            host_extra.push((key.as_str(), value.clone()));
        }
        let mut host = HostProcess::spawn_with_env_and_stderr(
            &profile,
            false,
            &host_extra,
            Some(&out.join("host.stderr.log")),
        );
        host.initialize();
        if let Some(reference) = &fallback_ref {
            // Preferred model first; the fallback takes calls while the
            // preferred one is rate-limited/overloaded or its breaker is open.
            let current = host.request("settings/get", json!({}));
            let mut settings = current["result"]["settings"].clone();
            settings["routing"] = json!({
                "free_first": false,
                "fallback_chain": [
                    { "provider_id": provider, "model_id": model_id },
                    reference,
                ],
                "breaker": { "failures": 3, "window_s": 60, "cooldown_s": 90 },
            });
            let updated = host.request("settings/update", json!({ "settings": settings }));
            assert!(
                updated.get("error").is_none(),
                "settings/update routing failed: {updated}"
            );
            result["fallback_model"] = json!(fallback);
        }
        let workspace_id = host.open_workspace(Path::new(&workspace));
        let created = host.request(
            "session/new",
            json!({
                "workspace_id": workspace_id,
                "model_ref": { "provider_id": provider, "model_id": model_id },
                "execution": "vm",
                "vm": {
                    "processors": cpus,
                    "ram_mib": ram_mib,
                    "scratch_gib": scratch_gib,
                    "root_workload": true,
                    "network": network,
                    "runtime_root": runtime_root.to_string_lossy(),
                    "data_root": data_root.to_string_lossy(),
                },
            }),
        );
        assert!(
            created.get("error").is_none(),
            "session/new (execution=vm) failed: {created}"
        );
        let session_id = created["result"]["session_id"]
            .as_str()
            .expect("session id")
            .to_string();
        result["session_id"] = json!(session_id);
        write_windagent(&out, &result);
        eprintln!("deepswe: session {session_id} created, waiting for VM running");

        let manager = VmManager::new(VmRoot::with_runtime_root(
            data_root.clone(),
            runtime_root.clone(),
        ));

        // Boot the VM deterministically now, mirroring runtime-host's
        // ensure_running (secure dirs -> stage workspace into work\ ->
        // manifest -> ensure_vm), so direct manager.exec setup can run before
        // the agent's first turn. The host's lazy ensure will find it running.
        let spec = VmSpec {
            processors: cpus.min(u64::from(u32::MAX)) as u32,
            memory_mib: ram_mib,
            scratch_gib,
            root_workload: true,
            network: VmNetworkPreset::parse(&network).unwrap_or_default(),
            scratch_template: std::env::var_os("DEEP_VM_SCRATCH_TEMPLATE").map(PathBuf::from),
            ..VmSpec::default()
        };
        let shares = vec![ShareSpec::new(
            manager
                .paths(&session_id)
                .expect("session paths")
                .work_dir(),
            GUEST_WORK_TARGET,
        )];
        let mut vm_status = Value::Null;
        {
            let paths = manager.paths(&session_id).expect("session paths");
            paths.create_dirs().expect("create session dirs");
            copy_tree(Path::new(&workspace), &paths.work_dir());
            manager
                .stage_manifest(&session_id, Path::new(&workspace))
                .expect("stage manifest");
            let st = manager
                .ensure_vm(&session_id, &spec, &shares)
                .expect("ensure_vm (boot root-workload VM)");
            eprintln!(
                "deepswe: VM ensured state={} pid={:?}",
                st.state.as_str(),
                st.pid
            );
        }

        // Poll vm/status until running (bounded).
        let poll_deadline = Instant::now() + Duration::from_secs(240);
        while Instant::now() < poll_deadline {
            let st = host
                .request_with_timeout(
                    "vm/status",
                    json!({ "session_id": session_id }),
                    Duration::from_secs(60),
                )
                .unwrap_or(Value::Null);
            vm_status = st.clone();
            if st["result"]["state"].as_str() == Some("running") {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        eprintln!("deepswe: vm status after poll: {vm_status}");
        result["vm_status_after_create"] = vm_status;
        write_windagent(&out, &result);

        // Stage workspace into the guest sandbox workdir before direct execs.
        match manager.sync_work_to_guest(&session_id) {
            Ok(o) => {
                result["phases"]["sync_work_to_guest"] = json!({
                    "exit": o.exit_code, "timed_out": o.timed_out,
                    "elapsed_ms": o.duration.as_millis(),
                });
            }
            Err(e) => {
                result["phases"]["sync_work_to_guest"] = json!({ "error": e.to_string() });
            }
        }
        write_windagent(&out, &result);

        let mut aborted = false;
        let mut setup_tree: Option<String> = None;
        if let Some(script) = opt_file("DEEP_SETUP_FILE") {
            let t0 = Instant::now();
            match manager.exec(
                &session_id,
                &script,
                "/tmp/work",
                Duration::from_secs(setup_timeout),
                &|| false,
            ) {
                Ok(o) => {
                    write_exec_outcome(&out.join("setup.out"), "setup", &o);
                    result["phases"]["setup"] = json!({
                        "exit": o.exit_code, "timed_out": o.timed_out,
                        "rejected": o.rejected, "truncated": o.truncated,
                        "elapsed_secs": t0.elapsed().as_secs_f64(),
                    });
                    if o.exit_code != Some(0) {
                        aborted = true;
                    }
                }
                Err(e) => {
                    result["phases"]["setup"] = json!({ "error": e.to_string() });
                    aborted = true;
                }
            }
        }
        result["aborted_after_setup"] = json!(aborted);
        write_windagent(&out, &result);

        // Baseline for the guest patch: the post-setup git tree, captured before
        // the prompt so the later diff holds only the agent's changes.
        if !aborted && prompt_present {
            match manager.exec(
                &session_id,
                "export GIT_INDEX_FILE=/tmp/.bench-setup-index; rm -f \"$GIT_INDEX_FILE\"; git add -A >/dev/null 2>&1; git write-tree",
                "/tmp/work",
                Duration::from_secs(300),
                &|| false,
            ) {
                Ok(o) => {
                    let stdout = String::from_utf8_lossy(&o.stdout);
                    let tree = stdout
                        .split_whitespace()
                        .last()
                        .filter(|t| t.len() >= 7 && t.bytes().all(|b| b.is_ascii_hexdigit()))
                        .map(str::to_string);
                    result["phases"]["setup_tree"] = json!({
                        "tree": tree.clone(),
                        "exit": o.exit_code,
                        "timed_out": o.timed_out,
                        "truncated": o.truncated,
                    });
                    setup_tree = tree;
                }
                Err(e) => {
                    result["phases"]["setup_tree"] = json!({ "error": e.to_string() });
                }
            }
            write_windagent(&out, &result);
        }

        if !aborted && offline_after_setup {
            // Reboot into the offline preset via the manager (same scratch and
            // work share; overlay-upper contents persist). The vm/set_network
            // RPC proved unreliable here (internal error, VM left stopped).
            let stopped = manager.stop(&session_id, Duration::from_secs(120));
            result["phases"]["offline_stop"] = json!({
                "ok": stopped.is_ok(),
                "error": stopped.err().map(|e| e.to_string()),
            });
            let mut offline_spec = spec.clone();
            offline_spec.network = VmNetworkPreset::Offline;
            std::thread::sleep(Duration::from_secs(3));
            // The stopped VM leaves reserved output files (openvmm.log,
            // outcome.json, ...) in vm\ with the old process's ACLs; nvx
            // reserves them create-new on spawn, so clear vm\ files first.
            let vm_dir = manager.paths(&session_id).map(|p| p.vm_dir()).ok();
            let clear_vm_dir = |vm_dir: &Option<PathBuf>| {
                if let Some(dir) = vm_dir
                    && let Ok(entries) = std::fs::read_dir(dir)
                {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
            };
            clear_vm_dir(&vm_dir);
            let mut boot_attempt = manager.ensure_vm(&session_id, &offline_spec, &shares);
            for attempt in 2..=6u32 {
                if boot_attempt.is_ok() {
                    break;
                }
                clear_vm_dir(&vm_dir);
                eprintln!("deepswe: offline boot attempt {attempt} failed, retrying after pause");
                std::thread::sleep(Duration::from_secs(5));
                boot_attempt = manager.ensure_vm(&session_id, &offline_spec, &shares);
            }
            match boot_attempt {
                Ok(st) => {
                    result["phases"]["offline_boot"] = json!({
                        "state": st.state.as_str(), "pid": st.pid,
                    });
                    // node_modules installed during setup lives in /tmp/work and
                    // is excluded from work-share sync, so a reboot loses it;
                    // TS setup scripts archive every node_modules dir into one
                    // tar under /work/.windagent-cache (older ones copied the
                    // top-level dir to /work) — restore it here.
                    match manager.exec(
                        &session_id,
                        "if [ -f /work/.windagent-cache/node_modules.tar ]; then \
                         tar -xf /work/.windagent-cache/node_modules.tar -C /tmp/work; \
                         else cp -a /work/node_modules /tmp/work/ 2>/dev/null || true; fi",
                        "/tmp/work",
                        Duration::from_secs(600),
                        &|| false,
                    ) {
                        Ok(o) => {
                            result["phases"]["restore_node_modules"] = json!({
                                "exit": o.exit_code, "timed_out": o.timed_out,
                            });
                        }
                        Err(e) => {
                            result["phases"]["restore_node_modules"] =
                                json!({ "error": e.to_string() });
                        }
                    }
                }
                Err(e) => {
                    result["phases"]["offline_boot"] = json!({ "error": e.to_string() });
                    aborted = true;
                    result["aborted_after_offline"] = json!(true);
                }
            }
        }

        let mut permissions = 0u32;
        let mut turn_state = Value::Null;
        let mut agent_elapsed = 0.0f64;
        if !aborted && let Some(prompt) = opt_file("DEEP_PROMPT_FILE") {
            let started = Instant::now();
            let wall_cap_deadline = started + Duration::from_secs(wall_cap_secs);
            // Retry failed turns with a continuation prompt inside the same
            // session; workspace state persists across turns. Provider errors
            // retry with a growing back-off, max-steps failures at most 4 times,
            // anything else never (see classify_turn_failure).
            let mut state = Value::String("timeout".into());
            let mut attempt = 0u32;
            let mut provider_retries = 0u32;
            let mut maxstep_retries = 0u32;
            let mut turn_failures: Vec<String> = Vec::new();
            let mut retry_backoff_secs = 0.0f64;
            let mut timeout_reason: Option<&'static str> = None;
            'attempts: loop {
                attempt += 1;
                let text = if attempt == 1 {
                    prompt.clone()
                } else {
                    "Your previous turn was interrupted. \
                     First run `git status` and `git diff --stat` to see what is \
                     already done, and do not re-read files you already studied \
                     unless needed. Then continue implementing, run the tests \
                     and commit. \
                     When you are done, reply with a one-paragraph summary of the change."
                        .to_string()
                };
                let turn_id = host.prompt(&session_id, &text);
                let mut last_copy = Instant::now();
                // Wait in ~15 s slices so the active-time clock can re-read
                // provider waits from the live session log and extend the
                // deadline (never past the wall cap); artifacts are copied
                // every 60 s while waiting.
                'wait: loop {
                    let wait_secs = if pause_on {
                        provider_wait_from_disk(profile.root(), &session_id, retry_backoff_secs)
                    } else {
                        0.0
                    };
                    let active_deadline = started
                        + Duration::from_secs(timeout)
                        + Duration::from_secs_f64(wait_secs.clamp(0.0, 86_400.0));
                    let deadline = active_deadline.min(wall_cap_deadline);
                    let now = Instant::now();
                    if now >= deadline {
                        timeout_reason = Some(if wall_cap_deadline <= active_deadline {
                            "wall_cap"
                        } else {
                            "active_limit"
                        });
                        break 'wait;
                    }
                    let slice = Duration::from_secs(15).min(deadline - now);
                    let wait_t0 = Instant::now();
                    let Some(message) =
                        host.wait_for_session_update(&session_id, slice, |update| {
                            update["type"] == "permission_requested"
                                || update["type"] == "turn_completed"
                        })
                    else {
                        if wait_t0.elapsed() < Duration::from_secs(1) {
                            // Host stdout closed early; do not spin to the deadline.
                            timeout_reason = Some("active_limit");
                            break 'wait;
                        }
                        if last_copy.elapsed() >= Duration::from_secs(60) {
                            copy_artifacts(profile.root(), &out, &session_id);
                            last_copy = Instant::now();
                            let pw = provider_wait_from_disk(
                                profile.root(),
                                &session_id,
                                retry_backoff_secs,
                            );
                            let wall = started.elapsed().as_secs_f64();
                            result["provider_wait_secs"] = json!(pw);
                            result["wall_secs"] = json!(wall);
                            result["active_secs"] = json!((wall - pw).max(0.0));
                            result["timeout_reason"] = Value::Null;
                            write_windagent(&out, &result);
                        }
                        continue 'wait;
                    };
                    let update = &message["params"]["update"];
                    if update["type"] == "permission_requested" {
                        permissions += 1;
                        let _ = host.request_with_timeout(
                            "permission/respond",
                            json!({
                                "request_id": update["request_id"],
                                "approval_token": update["approval_token"],
                                "decision": "allow_once",
                            }),
                            Duration::from_secs(60),
                        );
                        continue 'wait;
                    }
                    if update["turn_id"].as_str() == Some(turn_id.as_str()) {
                        state = update.clone();
                        break 'wait;
                    }
                }
                result["turn_attempts"] = json!(attempt);
                let failed = state.get("state").and_then(Value::as_str) == Some("failed");
                if !failed {
                    break 'attempts;
                }
                let error_text = turn_failure_text(&state);
                turn_failures.push(error_text.clone());
                result["turn_failures"] = json!(turn_failures);
                let backoff = match classify_turn_failure(&error_text) {
                    TurnFailure::Provider if u64::from(provider_retries) < turn_retries_max => {
                        let backoff = provider_backoff_secs(provider_retries);
                        provider_retries += 1;
                        backoff
                    }
                    TurnFailure::MaxSteps if maxstep_retries < 4 => {
                        maxstep_retries += 1;
                        60
                    }
                    _ => break 'attempts,
                };
                // A retry must be able to start before the effective limit:
                // the wall cap when the clock pauses on provider waits, else
                // the plain turn timeout.
                let limit = if pause_on {
                    wall_cap_deadline
                } else {
                    started + Duration::from_secs(timeout)
                };
                if Instant::now() + Duration::from_secs(backoff) >= limit {
                    break 'attempts;
                }
                eprintln!(
                    "deepswe: turn attempt {attempt} failed ({error_text}); backing off {backoff}s and retrying"
                );
                retry_backoff_secs += backoff as f64;
                result["retry_backoff_secs"] = json!(retry_backoff_secs);
                write_windagent(&out, &result);
                let mut remaining = backoff;
                while remaining > 0 {
                    let chunk = remaining.min(60);
                    std::thread::sleep(Duration::from_secs(chunk));
                    remaining -= chunk;
                    copy_artifacts(profile.root(), &out, &session_id);
                }
                // Reset for the next attempt (only reached when retrying).
                state = Value::String("timeout".into());
                timeout_reason = None;
            }
            agent_elapsed = started.elapsed().as_secs_f64();
            if state == Value::String("timeout".into()) {
                let _ = host.request_with_timeout(
                    "session/cancel",
                    json!({ "session_id": session_id }),
                    Duration::from_secs(30),
                );
            }
            result["turn_attempts"] = json!(attempt);
            result["turn_failures"] = json!(turn_failures);
            result["retry_backoff_secs"] = json!(retry_backoff_secs);
            let provider_wait =
                provider_wait_from_disk(profile.root(), &session_id, retry_backoff_secs);
            result["provider_wait_secs"] = json!(provider_wait);
            result["wall_secs"] = json!(agent_elapsed);
            result["active_secs"] = json!((agent_elapsed - provider_wait).max(0.0));
            result["timeout_reason"] = if state == Value::String("timeout".into()) {
                json!(timeout_reason.unwrap_or("active_limit"))
            } else {
                Value::Null
            };
            turn_state = state;
        }
        result["turn"] = turn_state;
        result["agent_elapsed_secs"] = json!(agent_elapsed);
        result["permissions_allowed"] = json!(permissions);
        write_windagent(&out, &result);

        // Guest patch: sync host-side edits into the guest, then diff the index
        // against the post-setup tree so committed agent changes are kept even
        // when the later vm/import fails.
        if !aborted && prompt_present {
            match manager.sync_work_to_guest(&session_id) {
                Ok(o) => {
                    result["phases"]["sync_work_to_guest"] = json!({
                        "exit": o.exit_code, "timed_out": o.timed_out,
                        "elapsed_ms": o.duration.as_millis(),
                    });
                }
                Err(e) => {
                    result["phases"]["sync_work_to_guest"] = json!({ "error": e.to_string() });
                }
            }
            write_windagent(&out, &result);
            let base = setup_tree.clone().unwrap_or_else(|| "swe-base".to_string());
            // A throwaway index keeps the agent's own index untouched.
            let script = format!(
                "export GIT_INDEX_FILE=/tmp/.bench-patch-index; rm -f \"$GIT_INDEX_FILE\"; git add -A >/dev/null 2>&1; git diff --cached --binary {base}"
            );
            match manager.exec(
                &session_id,
                &script,
                "/tmp/work",
                Duration::from_secs(300),
                &|| false,
            ) {
                Ok(o) => {
                    let mut patch = o.stdout.clone();
                    let mut phase = json!({
                        "exit": o.exit_code,
                        "bytes": patch.len(),
                        "timed_out": o.timed_out,
                        "truncated": o.truncated,
                        "base": base,
                    });
                    if o.truncated {
                        // Exec output was cut at the collect ceiling; re-run the
                        // diff into the /work share and read the file host-side.
                        let redirect = format!(
                            "export GIT_INDEX_FILE=/tmp/.bench-patch-index; rm -f \"$GIT_INDEX_FILE\"; git add -A >/dev/null 2>&1; git diff --cached --binary {base} > /work/.windagent-guest.patch"
                        );
                        match manager.exec(
                            &session_id,
                            &redirect,
                            "/tmp/work",
                            Duration::from_secs(300),
                            &|| false,
                        ) {
                            Ok(ro) => {
                                phase["redirect_exit"] = json!(ro.exit_code);
                                let redirect_ok = ro.exit_code == Some(0) && !ro.timed_out;
                                if let Ok(paths) = manager.paths(&session_id) {
                                    let host_patch =
                                        paths.work_dir().join(".windagent-guest.patch");
                                    if redirect_ok && let Ok(bytes) = std::fs::read(&host_patch) {
                                        // The file holds the whole diff, so the
                                        // patch is no longer truncated.
                                        patch = bytes;
                                        phase["truncated"] = json!(false);
                                        phase["rescued_from_file"] = json!(true);
                                    }
                                    let _ = std::fs::remove_file(&host_patch);
                                }
                            }
                            Err(e) => phase["redirect_error"] = json!(e.to_string()),
                        }
                    }
                    let _ = std::fs::write(out.join("guest.patch"), &patch);
                    phase["bytes"] = json!(patch.len());
                    result["phases"]["guest_patch"] = phase;
                }
                Err(e) => {
                    result["phases"]["guest_patch"] =
                        json!({ "error": e.to_string(), "base": base });
                }
            }
            write_windagent(&out, &result);
        }

        if !aborted && let Some(script) = opt_file("DEEP_EVAL_FILE") {
            let t0 = Instant::now();
            match manager.exec(
                &session_id,
                &script,
                "/tmp/work",
                Duration::from_secs(eval_timeout),
                &|| false,
            ) {
                Ok(o) => {
                    write_exec_outcome(&out.join("eval.out"), "eval", &o);
                    result["phases"]["eval"] = json!({
                        "exit": o.exit_code, "timed_out": o.timed_out,
                        "rejected": o.rejected, "truncated": o.truncated,
                        "elapsed_secs": t0.elapsed().as_secs_f64(),
                    });
                }
                Err(e) => {
                    result["phases"]["eval"] = json!({ "error": e.to_string() });
                }
            }
        }
        write_windagent(&out, &result);

        if do_import {
            let _ = manager.sync_guest_to_work(&session_id);
            let import_timeout = parse_secs("DEEP_IMPORT_TIMEOUT_SECS", 900);
            result["phases"]["vm_import"] = match host.request_with_timeout(
                "vm/import",
                json!({ "session_id": session_id }),
                Duration::from_secs(import_timeout),
            ) {
                Some(imported) => imported,
                None => json!({ "error": "timeout", "secs": import_timeout }),
            };
            write_windagent(&out, &result);
        }

        result["phases"]["vm_delete_keep_data"] = match host.request_with_timeout(
            "vm/delete",
            json!({ "session_id": session_id, "delete_data": false }),
            Duration::from_secs(120),
        ) {
            Some(deleted) => deleted,
            None => json!({ "error": "timeout", "secs": 120u64 }),
        };
        write_windagent(&out, &result);
        eprintln!("deepswe: deleting VM (keep data) before host shutdown");
        std::thread::sleep(Duration::from_secs(2));
        result["phases"]["shutdown"] = match host.shutdown_with_timeout(Duration::from_secs(120)) {
            Some(status) => json!({ "exit": status.code() }),
            None => json!({ "error": "timeout", "secs": 120u64 }),
        };
        let _ = manager.kill(&session_id);
        write_windagent(&out, &result);
    };
    let harness_panic = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut run_body))
    {
        Ok(()) => None,
        Err(payload) => Some(panic_message(&payload)),
    };
    if let Some(message) = harness_panic {
        eprintln!("deepswe: harness panic caught: {message}");
        result["harness_panic"] = json!(message);
        // The VM manager lived inside the closure; a panic before its final
        // kill would leave openvmm running, so kill the session's VM here.
        if let Some(sid) = result["session_id"].as_str() {
            let manager = VmManager::new(VmRoot::with_runtime_root(
                data_root.clone(),
                runtime_root.clone(),
            ));
            let killed = manager.kill(sid);
            result["phases"]["panic_vm_kill"] = json!({ "ok": killed.is_ok() });
        }
    }
    copy_artifacts(
        profile.root(),
        &out,
        result["session_id"].as_str().unwrap_or(""),
    );
    result["total_elapsed_secs"] = json!(started_all.elapsed().as_secs_f64());
    write_windagent(&out, &result);
    eprintln!("deepswe: {result}");
}

/// Recursive copy workspace -> work\, skipping heavy generated dirs that the
/// product sync also excludes. Existing files in dst (e.g. gateway config
/// written at attach time) are kept unless overwritten by the same path.
fn copy_tree(src: &Path, dst: &Path) {
    let entries = match std::fs::read_dir(src) {
        Ok(e) => e,
        Err(_) => return,
    };
    let _ = std::fs::create_dir_all(dst);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "node_modules" || name_str == "target" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        match std::fs::symlink_metadata(&from) {
            Ok(md) if md.is_dir() => copy_tree(&from, &to),
            Ok(_) => {
                let _ = std::fs::copy(&from, &to);
            }
            Err(_) => {}
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Unit tests for the pure harness logic (no VM, no network)
// ---------------------------------------------------------------------------

fn finished_line(started: i64, ended: i64, first_byte_ms: Option<u64>, stop_reason: &str) -> Value {
    let mut payload = json!({ "started": started, "ended": ended, "stop_reason": stop_reason });
    if let Some(first_byte_ms) = first_byte_ms {
        payload["first_byte_ms"] = json!(first_byte_ms);
    }
    json!({ "type": "model_call_finished", "ts": ended, "payload": payload })
}

fn started_line(ts: i64) -> Value {
    json!({ "type": "model_call_started", "ts": ts, "payload": { "call_id": "c1" } })
}

fn approx(got: f64, expected: f64) {
    assert!(
        (got - expected).abs() < 0.001,
        "got {got}, expected {expected}"
    );
}

#[test]
fn provider_wait_counts_first_byte_excess_only() {
    let lines = vec![
        finished_line(0, 5_000, Some(20_000), "end_turn"),
        finished_line(0, 5_000, Some(10_000), "end_turn"),
        finished_line(0, 5_000, None, "end_turn"),
    ];
    approx(provider_wait_secs(&lines, 0.0), 5.0);
}

#[test]
fn provider_wait_counts_error_duration_and_gap() {
    // first-byte excess 25 s + error duration 30 s + gap 60 s + back-off 10 s.
    let lines = vec![
        finished_line(1_000, 31_000, Some(40_000), "error"),
        started_line(91_000),
    ];
    approx(provider_wait_secs(&lines, 10.0), 125.0);
}

#[test]
fn provider_wait_gap_only_after_error() {
    let lines = vec![
        // No gap after a successful call, however long the pause was.
        finished_line(0, 10_000, None, "end_turn"),
        started_line(60_000),
        // Error duration counts even without a following started line.
        finished_line(1_000, 31_000, None, "error"),
    ];
    approx(provider_wait_secs(&lines, 0.0), 30.0);
}

#[test]
fn provider_wait_empty_lines_keep_backoff() {
    approx(provider_wait_secs(&[], 42.0), 42.0);
    approx(provider_wait_secs(&[], -5.0), 0.0);
}

#[test]
fn deep_host_env_parsing() {
    assert!(parse_deep_host_env(None).is_empty());
    assert_eq!(
        parse_deep_host_env(Some("A=1;B=x=y;;C=")),
        vec![
            ("A".to_string(), "1".to_string()),
            ("B".to_string(), "x=y".to_string()),
            ("C".to_string(), String::new()),
        ]
    );
    assert!(parse_deep_host_env(Some("bad")).is_empty());
}

#[test]
fn pause_and_retry_policy() {
    assert!(pause_enabled(None));
    assert!(!pause_enabled(Some("0")));
    assert!(!pause_enabled(Some(" 0 ")));
    assert!(pause_enabled(Some("1")));

    assert_eq!(
        classify_turn_failure("Provider trả lỗi: 500"),
        TurnFailure::Provider
    );
    assert_eq!(
        classify_turn_failure("Đã vượt quá số bước tối đa (8)."),
        TurnFailure::MaxSteps
    );
    assert_eq!(classify_turn_failure("boom"), TurnFailure::Other);

    assert_eq!(provider_backoff_secs(0), 60);
    assert_eq!(provider_backoff_secs(1), 120);
    assert_eq!(provider_backoff_secs(2), 240);
    assert_eq!(provider_backoff_secs(3), 480);
    assert_eq!(provider_backoff_secs(4), 600);
    assert_eq!(provider_backoff_secs(9), 600);
}

#[test]
fn session_artifact_targets_keep_parent_log() {
    // Sub-agent đi qua trước/sau đều không được chiếm `session.jsonl`.
    let files = vec![
        PathBuf::from("sessions/child-a.jsonl"),
        PathBuf::from("sessions/parent-1.jsonl"),
        PathBuf::from("sessions/child-b.jsonl"),
    ];
    assert_eq!(
        session_artifact_targets(&files, "parent-1"),
        vec![
            (files[0].clone(), "subagent-child-a.jsonl".to_string()),
            (files[1].clone(), "session.jsonl".to_string()),
            (files[2].clone(), "subagent-child-b.jsonl".to_string()),
        ]
    );
}

#[test]
fn session_artifact_targets_fall_back_to_first_file() {
    let files = vec![
        PathBuf::from("sessions/first.jsonl"),
        PathBuf::from("sessions/second.jsonl"),
    ];
    assert_eq!(
        session_artifact_targets(&files, "missing-parent"),
        vec![
            (files[0].clone(), "session.jsonl".to_string()),
            (files[1].clone(), "subagent-second.jsonl".to_string()),
        ]
    );
    assert!(session_artifact_targets(&[], "anything").is_empty());
}

#[test]
fn copy_artifacts_puts_parent_log_in_session_jsonl() {
    let base = std::env::temp_dir().join(format!("wa-bench-copy-artifacts-{}", std::process::id()));
    let sessions = base.join("profile").join("sessions");
    let out = base.join("out");
    std::fs::create_dir_all(&sessions).expect("sessions dir");
    std::fs::create_dir_all(&out).expect("out dir");
    std::fs::write(sessions.join("parent-9.jsonl"), "PARENT\n").expect("write parent");
    std::fs::write(sessions.join("child-9.jsonl"), "CHILD\n").expect("write child");

    copy_artifacts(&base.join("profile"), &out, "parent-9");

    assert_eq!(
        std::fs::read_to_string(out.join("session.jsonl")).expect("session.jsonl"),
        "PARENT\n"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("subagent-child-9.jsonl")).expect("subagent log"),
        "CHILD\n"
    );
    let _ = std::fs::remove_dir_all(&base);
}

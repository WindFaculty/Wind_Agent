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
//!   DEEP_TIMEOUT_SECS        agent turn timeout (default 3600)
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

fn instant_left(deadline: Instant) -> u64 {
    deadline.saturating_duration_since(Instant::now()).as_secs()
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

    let profile = ProfileFixture::new();
    let catalog = profile.root().join("catalog");
    std::fs::create_dir_all(&catalog).expect("catalog dir");
    let register = std::env::var_os("DEEP_REGISTER_MODEL").is_some();
    let mut user_catalog = json!({ "models": [{
        "provider_id": provider, "model_id": model_id, "display_name": model_id,
        "context_window": 1_048_576, "max_output_tokens": 32_768,
        "supports_tools": true, "supports_reasoning": true,
    }]});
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

    let mut host = HostProcess::spawn_with_env(
        &profile,
        false,
        &[
            (
                "WINDAGENT_VM_DATA_ROOT",
                data_root.to_string_lossy().into_owned(),
            ),
            (
                "WINDAGENT_NVX_RUNTIME_ROOT",
                runtime_root.to_string_lossy().into_owned(),
            ),
        ],
    );
    host.initialize();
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
        let st = host.request("vm/status", json!({ "session_id": session_id }));
        vm_status = st.clone();
        if st["result"]["state"].as_str() == Some("running") {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    eprintln!("deepswe: vm status after poll: {vm_status}");
    let mut result = json!({
        "session_id": session_id,
        "model": model,
        "vm_status_after_create": vm_status,
        "phases": {},
    });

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

    let mut aborted = false;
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
            if let Some(dir) = vm_dir {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let _ = std::fs::remove_file(&p);
                        }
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
                // TS setup scripts also copy it to /work — restore it here.
                match manager.exec(
                    &session_id,
                    "cp -a /work/node_modules /tmp/work/ 2>/dev/null || true",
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
    if !aborted {
        if let Some(prompt) = opt_file("DEEP_PROMPT_FILE") {
            let started = Instant::now();
            let deadline_global = started + Duration::from_secs(timeout);
            // Retry failed turns (e.g. provider stream idle timeout) with a
            // continuation prompt inside the same overall task deadline;
            // session and workspace state persist across turns.
            let mut state = Value::String("timeout".into());
            let mut attempt = 0u32;
            loop {
                attempt += 1;
                let text = if attempt == 1 {
                    prompt.clone()
                } else {
                    "Continue working on the task from where you left off. \
                     Previous progress is preserved in the workspace. \
                     When you are done, reply with a one-paragraph summary of the change."
                        .to_string()
                };
                let turn_id = host.prompt(&session_id, &text);
                let deadline = deadline_global;
                state = Value::String("timeout".into());
                while Instant::now() < deadline {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let Some(message) = host.wait_for_session_update(&session_id, left, |update| {
                        update["type"] == "permission_requested"
                            || update["type"] == "turn_completed"
                    }) else {
                        break;
                    };
                    let update = &message["params"]["update"];
                    if update["type"] == "permission_requested" {
                        permissions += 1;
                        host.request(
                            "permission/respond",
                            json!({
                                "request_id": update["request_id"],
                                "approval_token": update["approval_token"],
                                "decision": "allow_once",
                            }),
                        );
                        continue;
                    }
                    if update["turn_id"].as_str() == Some(turn_id.as_str()) {
                        state = update.clone();
                        break;
                    }
                }
                result["turn_attempts"] = json!(attempt);
                let failed = state.get("state").and_then(Value::as_str) == Some("failed");
                if failed && attempt < 3 && instant_left(deadline_global) > 180 {
                    eprintln!(
                        "deepswe: turn attempt {attempt} failed ({state}); backing off 60s and retrying"
                    );
                    std::thread::sleep(Duration::from_secs(60));
                    continue;
                }
                break;
            }
            agent_elapsed = started.elapsed().as_secs_f64();
            if state == Value::String("timeout".into()) {
                let _ = host.request("session/cancel", json!({ "session_id": session_id }));
            }
            turn_state = state;
        }
    }
    result["turn"] = turn_state;
    result["agent_elapsed_secs"] = json!(agent_elapsed);
    result["permissions_allowed"] = json!(permissions);

    if !aborted {
        if let Some(script) = opt_file("DEEP_EVAL_FILE") {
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
    }

    if do_import {
        let _ = manager.sync_guest_to_work(&session_id);
        let imported = host.request("vm/import", json!({ "session_id": session_id }));
        result["phases"]["vm_import"] = imported;
    }

    let deleted = host.request(
        "vm/delete",
        json!({ "session_id": session_id, "delete_data": false }),
    );
    result["phases"]["vm_delete_keep_data"] = deleted;
    eprintln!("deepswe: deleting VM (keep data) before host shutdown");
    std::thread::sleep(Duration::from_secs(2));
    let _ = host.shutdown();
    let _ = manager.kill(&session_id);

    for entry in walk(&profile.root().join("sessions")) {
        if entry.extension().is_some_and(|e| e == "jsonl") {
            let _ = std::fs::copy(&entry, out.join("session.jsonl"));
        }
    }
    for log in walk(&profile.root().join("logs")) {
        let _ = std::fs::copy(&log, out.join("host.log"));
    }
    result["total_elapsed_secs"] = json!(started_all.elapsed().as_secs_f64());
    std::fs::write(
        out.join("windagent.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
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

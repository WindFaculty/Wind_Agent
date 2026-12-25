//! Tests for the API v4 bridge against a fake host process: a copy of this
//! test binary named `fixture-<mode>.exe` speaks the same length-prefixed
//! frames as the real host, with no window and no Tauri runtime.

#[allow(dead_code)]
#[path = "../src/api_bridge.rs"]
mod api_bridge;
#[allow(dead_code)]
#[path = "../src/sidecar.rs"]
mod sidecar;

use api_bridge::{
    ApiBridge, BridgeOutput, BridgeOutputSink, MAX_FRAME_BYTES, SHELL_IDS, ShellEvent,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
use windagent_api_v4::ns::event::{EventSubscribe, EventSubscribeParams};

fn main() {
    let executable = std::env::current_exe().expect("current exe");
    if let Some(mode) = executable
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.strip_prefix("fixture-"))
    {
        run_fixture(mode);
        return;
    }
    // cargo-nextest asks every test binary which tests it holds.
    if std::env::args().any(|arg| arg == "--list") {
        if !std::env::args().any(|arg| arg == "--ignored") {
            println!("api_bridge: test");
        }
        return;
    }
    tauri::async_runtime::block_on(async {
        frames_keep_order_and_large_messages_round_trip().await;
        println!("PASS frames_keep_order_and_large_messages_round_trip");
        host_death_reports_closed_and_reopen_starts_a_new_process().await;
        println!("PASS host_death_reports_closed_and_reopen_starts_a_new_process");
        close_label_and_shutdown_all_stop_only_their_hosts().await;
        println!("PASS close_label_and_shutdown_all_stop_only_their_hosts");
        shutdown_all_waits_a_bounded_time_then_kills_a_deaf_host().await;
        println!("PASS shutdown_all_waits_a_bounded_time_then_kills_a_deaf_host");
        the_shell_shares_the_connection_unseen().await;
        println!("PASS the_shell_shares_the_connection_unseen");
        a_missing_host_is_an_error_at_once().await;
        println!("PASS a_missing_host_is_an_error_at_once");
        an_unreadable_frame_ends_the_connection_and_the_host().await;
        println!("PASS an_unreadable_frame_ends_the_connection_and_the_host");
        a_killed_app_takes_its_host_along().await;
        println!("PASS a_killed_app_takes_its_host_along");
    });
}

// -- Fake host ---------------------------------------------------------------

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

/// The fake host: echoes each request as an event followed by a response, or
/// misbehaves according to its mode:
/// - `echo`: answers in order; exits after replying to `system.shutdown`.
/// - `big`: like `echo`, and each response carries a 1 MiB blob.
/// - `die`: exits right after reading its first frame.
/// - `die-once`: dies on the first start (remembered in `--state-file`), then
///   behaves like `echo`, so reopening gets a working host.
/// - `shared`: like `echo`, with real answers to subscriptions and the topic
///   `overview`; the answer to anything else repeats its parameters.
/// - `deaf`: never exits on `system.shutdown`; keeps reading frames.
/// - `oversized`: announces a frame far above the limit.
/// - `garbled`: sends a frame that is not text.
/// - `stubborn`: never reads, so not even a closed pipe ends it.
/// - `app`: not a host but the app: opens the host given as `--host`.
fn run_fixture(mode: &str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(path) = arg_value(&args, "--pid-file") {
        let _ = fs::write(path, std::process::id().to_string());
    }
    match mode {
        "app" => run_app(&args),
        "stubborn" => std::thread::sleep(Duration::from_secs(60)),
        _ => {}
    }
    let marker_file = arg_value(&args, "--marker-file");
    let state_file = arg_value(&args, "--state-file");
    let mut mode = mode.to_string();
    if mode == "die-once" {
        let first_start = state_file
            .as_ref()
            .is_none_or(|path| !Path::new(path).exists());
        if first_start {
            if let Some(path) = &state_file {
                let _ = fs::write(path, "started");
            }
            mode = "die".to_string();
        } else {
            mode = "echo".to_string();
        }
    }

    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();

    if mode == "die" {
        let _ = read_blocking_frame(&mut input);
        std::process::exit(3);
    }

    if mode == "oversized" || mode == "garbled" {
        let _ = read_blocking_frame(&mut input);
        let (length, body) = match mode.as_str() {
            "oversized" => (u32::MAX, [b'x'; 2]),
            _ => (2, [0xC3, 0x28]),
        };
        let _ = output.write_all(&length.to_le_bytes());
        let _ = output.write_all(&body);
        let _ = output.flush();
    }

    let mut seq = 0u64;
    while let Some(body) = read_blocking_frame(&mut input) {
        let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let id = message.get("id").and_then(Value::as_u64).unwrap_or(0);
        if method == "system.shutdown" {
            if let Some(path) = &marker_file {
                let _ = fs::write(path, "shutdown");
            }
            if mode == "deaf" {
                continue;
            }
            write_blocking_frame(
                &mut output,
                &json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            );
            return;
        }
        seq += 1;
        write_blocking_frame(
            &mut output,
            &json!({
                "jsonrpc": "2.0",
                "method": "event",
                "params": {
                    "topic": if mode == "shared" { "overview" } else { "system" },
                    "epoch": "e1",
                    "seq": seq,
                    "type": "test",
                    "data": { "seq": seq },
                },
            }),
        );
        let mut result = json!({ "seq": seq, "bytes": body.len() });
        if mode == "big" {
            result["blob"] = json!("x".repeat(1_048_576));
        }
        if mode == "shared" {
            result = if method == "event.subscribe" {
                json!({ "topics": [] })
            } else {
                message["params"].clone()
            };
        }
        write_blocking_frame(
            &mut output,
            &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        );
    }
}

fn run_app(args: &[String]) {
    let host = PathBuf::from(arg_value(args, "--host").expect("--host"));
    let pid_file = arg_value(args, "--host-pid-file").expect("--host-pid-file");
    tauri::async_runtime::block_on(async {
        let bridge = ApiBridge::new(host, vec!["--pid-file".to_string(), pid_file]);
        let (_, sink) = recorder();
        bridge.open("main", sink).await.expect("open");
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
}

fn read_blocking_frame(input: &mut impl Read) -> Option<Vec<u8>> {
    let mut length = [0u8; 4];
    input.read_exact(&mut length).ok()?;
    let mut body = vec![0u8; u32::from_le_bytes(length) as usize];
    input.read_exact(&mut body).ok()?;
    Some(body)
}

fn write_blocking_frame(output: &mut impl Write, value: &Value) {
    let body = serde_json::to_vec(value).expect("encode fixture frame");
    let _ = output.write_all(&(body.len() as u32).to_le_bytes());
    let _ = output.write_all(&body);
    let _ = output.flush();
}

// -- Test helpers ------------------------------------------------------------

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        for _ in 0..15 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A copy of this binary named `fixture-<mode>.exe`.
fn fixture_exe(dir: &TempDir, mode: &str) -> PathBuf {
    let source = std::env::current_exe().expect("current exe");
    let target = dir.path().join(format!("fixture-{mode}.exe"));
    fs::copy(&source, &target).expect("copy fixture");
    target
}

fn fixture_args(dir: &TempDir, extra: &[&str]) -> Vec<String> {
    let pid_file = dir.path().join("host.pid");
    let marker_file = dir.path().join("shutdown.marker");
    let mut args = vec![
        "--pid-file".to_string(),
        pid_file.to_string_lossy().into_owned(),
        "--marker-file".to_string(),
        marker_file.to_string_lossy().into_owned(),
        "--state-file".to_string(),
        dir.path().join("state").to_string_lossy().into_owned(),
    ];
    args.extend(extra.iter().map(|arg| (*arg).to_string()));
    args
}

fn recorder() -> (Arc<Mutex<Vec<BridgeOutput>>>, BridgeOutputSink) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink_seen = Arc::clone(&seen);
    let sink: BridgeOutputSink = Arc::new(move |output| {
        if let Ok(mut outputs) = sink_seen.lock() {
            outputs.push(output);
        }
        true
    });
    (seen, sink)
}

async fn wait_for(
    seen: &Arc<Mutex<Vec<BridgeOutput>>>,
    predicate: impl Fn(&[BridgeOutput]) -> bool,
) -> Vec<BridgeOutput> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        {
            let outputs = seen.lock().expect("outputs lock");
            if predicate(&outputs) {
                return outputs.clone();
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out; saw {:?}",
            seen.lock().expect("outputs lock")
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn frames(outputs: &[BridgeOutput]) -> Vec<Value> {
    outputs
        .iter()
        .filter_map(|output| match output {
            BridgeOutput::Frame(text) => Some(serde_json::from_str(text).expect("frame json")),
            BridgeOutput::Closed(_) => None,
        })
        .collect()
}

fn closed_reasons(outputs: &[BridgeOutput]) -> Vec<String> {
    outputs
        .iter()
        .filter_map(|output| match output {
            BridgeOutput::Closed(reason) => Some(reason.clone()),
            BridgeOutput::Frame(_) => None,
        })
        .collect()
}

async fn wait_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "no pid file at {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    windagent_platform::job::is_process_alive(pid)
}

#[cfg(not(windows))]
fn is_process_alive(_pid: u32) -> bool {
    false
}

async fn wait_dead(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_process_alive(pid) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!is_process_alive(pid), "fixture pid {pid} is still alive");
}

// -- Tests -------------------------------------------------------------------

async fn frames_keep_order_and_large_messages_round_trip() {
    let dir = TempDir::new("windagent-api-order");
    let exe = fixture_exe(&dir, "big");
    let bridge = ApiBridge::new(exe, fixture_args(&dir, &[]));
    let (seen, sink) = recorder();
    let id = bridge.open("main", sink).await.expect("open");
    let pid = wait_pid(&dir.path().join("host.pid")).await;

    let big_text = "y".repeat(1_048_576);
    bridge
        .send(
            id,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
        )
        .expect("send 1");
    bridge
        .send(
            id,
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "system.health",
                "params": { "blob": big_text },
            }),
        )
        .expect("send 2 (1 MiB)");
    bridge
        .send(
            id,
            json!({ "jsonrpc": "2.0", "id": 3, "method": "system.health", "params": {} }),
        )
        .expect("send 3");
    // One byte over the frame limit is refused before it reaches the host.
    let too_big = "z".repeat(MAX_FRAME_BYTES);
    assert!(bridge
        .send(id, json!({ "jsonrpc": "2.0", "id": 4, "method": "system.health", "params": { "blob": too_big } }))
        .is_err());

    let outputs = wait_for(&seen, |outputs| outputs.len() >= 6).await;
    let received = frames(&outputs);
    assert_eq!(received.len(), 6, "event and response for each request");
    let mut responses = Vec::new();
    for (index, pair) in received.chunks(2).enumerate() {
        let n = index + 1;
        assert_eq!(pair[0]["method"], "event", "{pair:?}");
        assert_eq!(pair[0]["params"]["seq"], json!(n));
        assert_eq!(pair[1]["id"], json!(n));
        assert_eq!(pair[1]["result"]["seq"], json!(n));
        responses.push(pair[1].clone());
    }
    assert!(
        responses[1]["result"]["bytes"].as_u64().unwrap_or(0) > 1_048_576,
        "the 1 MiB request reached the host whole"
    );
    let blob = responses[2]["result"]["blob"]
        .as_str()
        .expect("1 MiB response blob");
    assert_eq!(blob.len(), 1_048_576);
    assert!(
        outputs
            .iter()
            .all(|output| matches!(output, BridgeOutput::Frame(_)))
    );

    bridge.close(id).await;
    wait_dead(pid).await;
    assert_eq!(
        fs::read_to_string(dir.path().join("shutdown.marker")).expect("shutdown marker"),
        "shutdown",
        "close must send system.shutdown"
    );
    assert_eq!(
        closed_reasons(&wait_for(&seen, |_| true).await),
        Vec::<String>::new()
    );
    assert!(
        bridge
            .send(
                id,
                json!({ "jsonrpc": "2.0", "id": 9, "method": "system.health", "params": {} })
            )
            .is_err()
    );
}

async fn host_death_reports_closed_and_reopen_starts_a_new_process() {
    let dir = TempDir::new("windagent-api-death");
    let exe = fixture_exe(&dir, "die-once");
    let bridge = ApiBridge::new(exe, fixture_args(&dir, &[]));
    let (seen, sink) = recorder();
    let first_id = bridge.open("main", sink).await.expect("open");
    let first_pid = wait_pid(&dir.path().join("host.pid")).await;

    bridge
        .send(
            first_id,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
        )
        .expect("send before crash");
    let outputs = wait_for(&seen, |outputs| !closed_reasons(outputs).is_empty()).await;
    assert_eq!(closed_reasons(&outputs), vec!["Host đã dừng bất ngờ."]);
    wait_dead(first_pid).await;
    assert!(
        bridge
            .send(
                first_id,
                json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} })
            )
            .is_err()
    );

    // Drop the dead host's pid file first so the next one read is the new host's.
    let pid_path = dir.path().join("host.pid");
    let _ = fs::remove_file(&pid_path);
    let (seen2, sink2) = recorder();
    let second_id = bridge.open("main", sink2).await.expect("reopen");
    assert_ne!(second_id, first_id, "a reopen uses a new connection id");
    let second_pid = wait_pid(&pid_path).await;
    assert_ne!(second_pid, first_pid, "a reopen spawns a fresh process");
    bridge
        .send(
            second_id,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
        )
        .expect("send after reopen");
    let outputs = wait_for(&seen2, |outputs| outputs.len() >= 2).await;
    assert_eq!(frames(&outputs)[1]["result"]["seq"], json!(1));
    bridge.close(second_id).await;
    wait_dead(second_pid).await;
}

async fn close_label_and_shutdown_all_stop_only_their_hosts() {
    let dir = TempDir::new("windagent-api-labels");
    let exe = fixture_exe(&dir, "echo");
    let bridge = ApiBridge::new(exe, fixture_args(&dir, &[]));
    let (main_seen, main_sink) = recorder();
    let (other_seen, other_sink) = recorder();
    let main_id = bridge.open("main", main_sink).await.expect("open main");
    let other_id = bridge.open("other", other_sink).await.expect("open other");

    bridge
        .send(
            main_id,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
        )
        .expect("send main");
    bridge
        .send(
            other_id,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
        )
        .expect("send other");
    wait_for(&main_seen, |outputs| outputs.len() >= 2).await;
    wait_for(&other_seen, |outputs| outputs.len() >= 2).await;

    // A window reload only ends the connections of that window.
    bridge.close_label("main").await;
    assert!(
        bridge
            .send(
                main_id,
                json!({ "jsonrpc": "2.0", "id": 2, "method": "system.health", "params": {} })
            )
            .is_err()
    );
    assert!(closed_reasons(&wait_for(&main_seen, |_| true).await).is_empty());

    bridge
        .send(
            other_id,
            json!({ "jsonrpc": "2.0", "id": 2, "method": "system.health", "params": {} }),
        )
        .expect("the other window still works");
    let outputs = wait_for(&other_seen, |outputs| outputs.len() >= 4).await;
    assert_eq!(frames(&outputs)[3]["result"]["seq"], json!(2));

    // App exit stops the remaining host the same way.
    bridge.shutdown_all().await;
    assert!(
        bridge
            .send(
                other_id,
                json!({ "jsonrpc": "2.0", "id": 3, "method": "system.health", "params": {} })
            )
            .is_err()
    );
    let pid = wait_pid(&dir.path().join("host.pid")).await;
    wait_dead(pid).await;
    assert_eq!(
        fs::read_to_string(dir.path().join("shutdown.marker")).expect("shutdown marker"),
        "shutdown"
    );
}

async fn shutdown_all_waits_a_bounded_time_then_kills_a_deaf_host() {
    let dir = TempDir::new("windagent-api-deaf");
    let exe = fixture_exe(&dir, "deaf");
    let deadline = Duration::from_millis(500);
    let bridge = ApiBridge::with_shutdown_deadline(exe, fixture_args(&dir, &[]), deadline);
    let (seen, sink) = recorder();
    let id = bridge.open("main", sink).await.expect("open");
    let pid = wait_pid(&dir.path().join("host.pid")).await;
    bridge
        .send(
            id,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
        )
        .expect("send");
    wait_for(&seen, |outputs| outputs.len() >= 2).await;

    let started = Instant::now();
    bridge.shutdown_all().await;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= deadline,
        "did not wait for the host: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "waited too long for a host that ignores shutdown: {elapsed:?}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("shutdown.marker")).expect("shutdown marker"),
        "shutdown",
        "system.shutdown must be sent before terminating"
    );
    wait_dead(pid).await;
    assert!(closed_reasons(&wait_for(&seen, |_| true).await).is_empty());
}

async fn the_shell_shares_the_connection_unseen() {
    let dir = TempDir::new("windagent-api-shared");
    let exe = fixture_exe(&dir, "shared");
    let heard = Arc::new(Mutex::new(Vec::new()));
    let ear = Arc::clone(&heard);
    let bridge = ApiBridge::new(exe, fixture_args(&dir, &[])).with_shell(Arc::new(move |event| {
        ear.lock().expect("heard").push(match event {
            ShellEvent::Ready(id) => format!("ready {id}"),
            ShellEvent::Topic(id, frame) => {
                format!("{} {id} {}", frame.topic, frame.seq.get())
            }
            ShellEvent::Ended(id) => format!("ended {id}"),
        });
    }));
    let (seen, sink) = recorder();
    let id = bridge.open("main", sink).await.expect("open");
    let send = |number: u64, method: &str, params: Value| {
        bridge.send(
            id,
            json!({ "jsonrpc": "2.0", "id": number, "method": method, "params": params }),
        )
    };

    // Event 1: nobody in the shell listens yet.
    send(1, "system.handshake", json!({})).expect("handshake");
    wait_for(&seen, |outputs| outputs.len() >= 2).await;
    assert_eq!(*heard.lock().expect("heard"), [format!("ready {id}")]);

    // Events 2 and 3 come with the two requests of the shell.
    bridge
        .subscribe(id, &["overview"])
        .await
        .expect("subscribe");
    let answer = bridge
        .request::<EventSubscribe>(id, &EventSubscribeParams { topics: Vec::new() })
        .await
        .expect("a second request");
    assert!(answer.topics.is_empty());

    // The WebView stops listening; the shell does not. Event 4.
    send(
        2,
        "event.unsubscribe",
        json!({ "topics": ["overview", "system"] }),
    )
    .expect("unsubscribe");
    let outputs = wait_for(&seen, |outputs| outputs.len() >= 6).await;
    let received = frames(&outputs);
    assert_eq!(
        received.last().expect("answer")["result"]["topics"],
        json!(["system"])
    );
    assert!(
        received
            .iter()
            .filter_map(|frame| frame["id"].as_u64())
            .eq([1, 2]),
        "the WebView only gets its own answers: {received:?}"
    );
    assert!(send(SHELL_IDS, "system.health", json!({})).is_err());

    bridge.close(id).await;
    assert_eq!(
        *heard.lock().expect("heard"),
        [
            format!("ready {id}"),
            format!("overview {id} 2"),
            format!("overview {id} 3"),
            format!("overview {id} 4"),
            format!("ended {id}"),
        ]
    );
    assert!(bridge.subscribe(id, &["overview"]).await.is_err());
}

async fn a_missing_host_is_an_error_at_once() {
    let dir = TempDir::new("windagent-api-missing");
    let bridge = ApiBridge::new(dir.path().join("no-host.exe"), Vec::new());
    let (seen, sink) = recorder();
    let error = bridge.open("main", sink).await.expect_err("no host");
    assert!(error.starts_with("Không khởi động được host"), "{error}");
    assert!(seen.lock().expect("outputs lock").is_empty());
}

async fn an_unreadable_frame_ends_the_connection_and_the_host() {
    for mode in ["oversized", "garbled"] {
        let dir = TempDir::new("windagent-api-unreadable");
        let bridge = ApiBridge::new(fixture_exe(&dir, mode), fixture_args(&dir, &[]));
        let (seen, sink) = recorder();
        let id = bridge.open("main", sink).await.expect("open");
        let pid = wait_pid(&dir.path().join("host.pid")).await;
        bridge
            .send(
                id,
                json!({ "jsonrpc": "2.0", "id": 1, "method": "system.health", "params": {} }),
            )
            .expect("send");
        let outputs = wait_for(&seen, |outputs| !closed_reasons(outputs).is_empty()).await;
        assert_eq!(
            outputs,
            vec![BridgeOutput::Closed(
                "Host gửi một khung không đọc được.".to_string()
            )],
            "{mode}"
        );
        wait_dead(pid).await;
    }
}

/// Nothing gets to run in an app that is killed: only its Job Object can stop a
/// host that does not notice the closed pipe.
async fn a_killed_app_takes_its_host_along() {
    let dir = TempDir::new("windagent-api-killed");
    let host_pid = dir.path().join("host.pid");
    let mut app = std::process::Command::new(fixture_exe(&dir, "app"))
        .arg("--host")
        .arg(fixture_exe(&dir, "stubborn"))
        .arg("--host-pid-file")
        .arg(&host_pid)
        .spawn()
        .expect("start the app");
    let pid = wait_pid(&host_pid).await;
    assert!(is_process_alive(pid));
    app.kill().expect("kill the app");
    app.wait().expect("reap the app");
    wait_dead(pid).await;
}

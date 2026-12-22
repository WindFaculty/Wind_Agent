//! `codegraph/*` through the real host process.

#![cfg(windows)]

mod common;

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{HostProcess, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn run(program: &str, args: &[&str], directory: &Path) -> String {
    let output = Command::new(program)
        .args(args)
        .current_dir(directory)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .expect(program);
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn start(profile: &ProfileFixture) -> HostProcess {
    let mut host = HostProcess::spawn(profile);
    let response = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "e2e", "version": "0.1.0" },
            "requested_capabilities": ["workspace", "codegraph"],
        }),
    );
    assert!(response.get("error").is_none(), "{response}");
    host
}

fn result(host: &mut HostProcess, method: &str, params: Value) -> Value {
    let response = host.request(method, params);
    assert!(response.get("error").is_none(), "{method}: {response}");
    response["result"].clone()
}

fn wait_ready(host: &mut HostProcess, workspace: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let params = json!({ "workspace_id": workspace });
        let status = result(host, "codegraph/status", params);
        if status["state"] == "ready" {
            return status;
        }
        assert!(Instant::now() < deadline, "never ready: {status}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The next `codegraph_changed` that names `file`.
fn wait_changed(host: &mut HostProcess, file: &str) {
    let found = host.wait_for(Duration::from_secs(10), |message| {
        let update = &message["params"]["update"];
        update["type"] == "codegraph_changed"
            && update["changed_files"]
                .as_array()
                .is_some_and(|files| files.iter().any(|f| f == file))
    });
    assert!(found.is_some(), "no change published for {file}");
}

#[test]
fn queries_run_on_the_indexed_workspace_and_follow_edits() {
    let workspace = WorkspaceFixture::new(&[
        (
            "src/lib.rs",
            "pub mod store;\n\npub fn handle() {\n    store::save();\n}\n",
        ),
        ("src/store.rs", "pub fn save() {}\n"),
    ]);
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "base",
        ],
    ] {
        run("git", args, workspace.path());
    }
    let profile = ProfileFixture::new();
    let mut host = start(&profile);
    let id = host.open_workspace(workspace.path());
    let status = wait_ready(&mut host, &id);
    assert_eq!(status["semantic"], "idle");
    assert_eq!(status["languages"][0]["files"], 2);

    let map = result(&mut host, "codegraph/map", json!({ "workspace_id": id }));
    assert_eq!(map["files"].as_array().map(Vec::len), Some(2));
    let hits = result(
        &mut host,
        "codegraph/search",
        json!({ "workspace_id": id, "query": "save" }),
    );
    assert_eq!(hits["hits"][0]["node"]["symbol_id"], "src/store.rs#save");
    let inspect = result(
        &mut host,
        "codegraph/inspect",
        json!({ "workspace_id": id, "target": "src/store.rs#save" }),
    );
    assert_eq!(inspect["incoming_total"], 1);
    let neighbors = result(
        &mut host,
        "codegraph/neighbors",
        json!({ "workspace_id": id, "target": "src/lib.rs#handle", "direction": "out" }),
    );
    assert_eq!(
        neighbors["edges"][0]["to"]["symbol_id"],
        "src/store.rs#save"
    );
    let flow = result(
        &mut host,
        "codegraph/flow",
        json!({ "workspace_id": id, "entry": "src/lib.rs#handle" }),
    );
    assert_eq!(flow["steps"][0]["node"]["name"], "save");
    let clean = result(&mut host, "codegraph/impact", json!({ "workspace_id": id }));
    assert_eq!(clean["total"], 0);

    workspace.write(
        "src/store.rs",
        "pub fn save() {\n    let _changed = 1;\n}\n",
    );
    wait_changed(&mut host, "src/store.rs");
    let impact = result(&mut host, "codegraph/impact", json!({ "workspace_id": id }));
    assert!(
        impact["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|i| i["node"]["name"] == "handle")),
        "{impact}"
    );

    let unknown = host.request(
        "codegraph/inspect",
        json!({ "workspace_id": id, "target": "src/store.rs#sav" }),
    );
    assert_eq!(
        unknown["error"]["data"]["code"], "invalid_params",
        "{unknown}"
    );
}

#[test]
fn impact_without_targets_works_in_a_folder_of_a_repository_without_commits() {
    let repository = WorkspaceFixture::new(&[
        ("outer.rs", "pub fn outer() {}\n"),
        (
            "app/src/lib.rs",
            "pub fn save() {}\npub fn handle() {\n    save();\n}\n",
        ),
    ]);
    run("git", &["init", "-q"], repository.path());
    run("git", &["add", "."], repository.path());
    let profile = ProfileFixture::new();
    let mut host = start(&profile);
    let id = host.open_workspace(&repository.path().join("app"));
    wait_ready(&mut host, &id);

    let impact = result(&mut host, "codegraph/impact", json!({ "workspace_id": id }));

    let changed: Vec<_> = impact["changed"]
        .as_array()
        .expect("changed")
        .iter()
        .map(|node| node["file"].as_str().expect("file"))
        .collect();
    assert!(!changed.is_empty(), "{impact}");
    assert!(changed.iter().all(|file| *file == "src/lib.rs"), "{impact}");
}

/// The whole path of a type check, on a crate small enough to be cheap. Needs
/// rust-analyzer and the 8 GB of free memory the host insists on.
#[test]
#[ignore = "runs rust-analyzer"]
fn a_type_check_settles_calls_that_names_cannot() {
    let workspace = WorkspaceFixture::new(&[
        // The toolchain of this repository, which has the component.
        ("rust-toolchain.toml", "[toolchain]\nchannel = \"1.97.1\"\n"),
        (
            "Cargo.toml",
            "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "src/lib.rs",
            "pub struct A;\nimpl A {\n    pub fn save(&self) {}\n}\npub struct B;\nimpl B {\n    pub fn save(&self) {}\n}\npub fn pick() -> Vec<B> {\n    vec![B]\n}\npub fn run() {\n    for item in pick() {\n        item.save();\n    }\n}\n",
        ),
    ]);
    let profile = ProfileFixture::new();
    let mut host = start(&profile);
    let id = host.open_workspace(workspace.path());
    wait_ready(&mut host, &id);
    let params = json!({ "workspace_id": id });
    let calls = |host: &mut HostProcess| {
        let params = json!({ "workspace_id": id, "target": "src/lib.rs#run", "direction": "out" });
        let edges = result(host, "codegraph/neighbors", params)["edges"].clone();
        edges
            .as_array()
            .expect("edges")
            .iter()
            .filter(|edge| edge["to"]["name"] == "save")
            .cloned()
            .collect::<Vec<_>>()
    };
    println!("by syntax: {:?}", calls(&mut host));

    let answer = result(&mut host, "codegraph/semantic_refresh", params.clone());
    let message = result(&mut host, "codegraph/status", params.clone())["message"].clone();
    assert_eq!(answer["semantic"], "running", "{message}");
    let deadline = Instant::now() + Duration::from_secs(240);
    let status = loop {
        let status = result(&mut host, "codegraph/status", params.clone());
        if status["semantic"] != "running" {
            break status;
        }
        assert!(Instant::now() < deadline, "still running: {status}");
        std::thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(status["semantic"], "ready", "{status}");

    let edges = calls(&mut host);
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0]["to"]["symbol_id"], "src/lib.rs#B.save");
    assert_eq!(edges[0]["basis"], "semantic");
    let cache = std::fs::read_dir(profile.root().join("codegraph"))
        .expect("cache folder")
        .filter_map(Result::ok)
        .any(|entry| entry.path().join("semantic.json").is_file());
    assert!(cache, "the result was not saved");
}

fn percentiles(mut times: Vec<Duration>) -> String {
    times.sort();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100];
    format!("p50 {:?}, p95 {:?}", at(50), at(95))
}

fn host_memory_mib(profile: &ProfileFixture) -> String {
    let marker = profile.root().file_name().expect("name").to_string_lossy();
    let script = format!(
        "Get-CimInstance Win32_Process -Filter \"Name='windagent-runtime-host.exe'\" | \
         Where-Object {{ $_.CommandLine -like '*{marker}*' }} | ForEach-Object {{ \
         $p = Get-Process -Id $_.ProcessId; \
         '{{0:N0}} MiB working set, {{1:N0}} MiB private' -f ($p.WorkingSet64/1MB), ($p.PrivateMemorySize64/1MB) }}"
    );
    run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        profile.root(),
    )
    .trim()
    .to_string()
}

/// `WINDAGENT_CG_COPY=<throwaway git clone> cargo test --release
/// -p windagent-runtime-host --test codegraph_rpc -- --ignored --nocapture`.
/// `WINDAGENT_CG_SEMANTIC=1` adds a real rust-analyzer run (minutes, 8 GB).
#[test]
#[ignore = "needs WINDAGENT_CG_COPY, a throwaway checkout that gets edited"]
fn measure_the_host_on_a_real_repository() {
    let copy =
        std::path::PathBuf::from(std::env::var("WINDAGENT_CG_COPY").expect("WINDAGENT_CG_COPY"));
    let profile = ProfileFixture::new();
    let mut host = start(&profile);
    let id = host.open_workspace(&copy);
    println!("memory before indexing: {}", host_memory_mib(&profile));

    let started = Instant::now();
    let status = wait_ready(&mut host, &id);
    println!("first scan: {:?}", started.elapsed());
    println!("status: edges {}, {}", status["edges"], status["languages"]);
    println!("memory after indexing: {}", host_memory_mib(&profile));

    let listed = run("git", &["ls-files", "crates/*/src/*.rs"], &copy);
    let files: Vec<&str> = listed.lines().step_by(7).take(30).collect();
    let mut saves = Vec::new();
    for (n, file) in files.iter().enumerate() {
        let path = copy.join(file);
        let mut text = std::fs::read_to_string(&path).expect("read");
        text.push_str(&format!("\nfn probe_{n}() {{}}\n"));
        let started = Instant::now();
        std::fs::write(&path, text).expect("save");
        wait_changed(&mut host, file);
        saves.push(started.elapsed());
    }
    println!(
        "save to new graph ({} saves): {}",
        saves.len(),
        percentiles(saves)
    );

    let target = "crates/workspace/src/watcher.rs";
    let queries = [
        ("map", json!({ "workspace_id": id })),
        ("search", json!({ "workspace_id": id, "query": "emit" })),
        ("inspect", json!({ "workspace_id": id, "target": target })),
        (
            "neighbors",
            json!({ "workspace_id": id, "target": target, "direction": "both", "depth": 2 }),
        ),
        (
            "flow",
            json!({ "workspace_id": id, "entry": format!("{target}#start") }),
        ),
        ("impact", json!({ "workspace_id": id })),
    ];
    for (name, params) in queries {
        let mut times = Vec::new();
        for _ in 0..20 {
            let started = Instant::now();
            result(&mut host, &format!("codegraph/{name}"), params.clone());
            times.push(started.elapsed());
            // Past the stat interval now and then, as real use would be.
            std::thread::sleep(Duration::from_millis(300));
        }
        println!("{name}: {}", percentiles(times));
    }
    println!("memory after queries: {}", host_memory_mib(&profile));

    if std::env::var("WINDAGENT_CG_SEMANTIC").is_err() {
        return;
    }
    let started = Instant::now();
    let answer = result(
        &mut host,
        "codegraph/semantic_refresh",
        json!({ "workspace_id": id }),
    );
    println!("semantic_refresh: {answer}");
    let status = loop {
        let status = result(&mut host, "codegraph/status", json!({ "workspace_id": id }));
        if status["semantic"] != "running" {
            break status;
        }
        std::thread::sleep(Duration::from_secs(5));
    };
    println!("type check: {:?}: {status}", started.elapsed());
    std::thread::sleep(Duration::from_secs(3));
    let status = wait_ready(&mut host, &id);
    println!(
        "after: semantic {}, files {}, {}",
        status["semantic"], status["semantic_files"], status["languages"]
    );
    println!("memory after type check: {}", host_memory_mib(&profile));
}

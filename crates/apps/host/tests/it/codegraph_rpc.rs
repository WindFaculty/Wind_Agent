//! `code.graph.*` through the real host process.

#![cfg(windows)]

use crate::common;

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture};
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

fn start(profile: &ProfileFixture) -> Client {
    Client::open(profile).0
}

fn open_and_subscribe(client: &mut Client, path: &Path) -> String {
    let id = client.open_workspace(path);
    client.subscribe(&[&format!("workspace:{id}")]);
    id
}

fn result(client: &mut Client, method: &str, params: Value) -> Value {
    client.call(method, params)
}

fn wait_ready(client: &mut Client, workspace: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let params = json!({ "workspace_id": workspace });
        let status = result(client, "code.graph.status", params);
        if status["state"] == "ready" {
            return status;
        }
        assert!(Instant::now() < deadline, "never ready: {status}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The next `code_graph.changed` that names `file`.
fn wait_changed(client: &mut Client, workspace: &str, file: &str) {
    let topic = format!("workspace:{workspace}");
    client.event_where_within(
        &topic,
        "code_graph.changed",
        Duration::from_secs(10),
        |data| {
            data["changed_files"]
                .as_array()
                .is_some_and(|files| files.iter().any(|f| f == file))
        },
    );
}

fn wait_job(client: &mut Client, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let job = result(client, "job.get", json!({ "job_id": job_id }));
        if job["state"] != "running" && job["state"] != "queued" {
            return job;
        }
        assert!(Instant::now() < deadline, "job still running: {job}");
        std::thread::sleep(Duration::from_millis(50));
    }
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
    let mut client = start(&profile);
    let id = open_and_subscribe(&mut client, workspace.path());
    let status = wait_ready(&mut client, &id);
    assert_eq!(status["semantic"], "idle");
    assert_eq!(status["languages"][0]["files"], 2);

    let map = result(&mut client, "code.graph.map", json!({ "workspace_id": id }));
    assert_eq!(map["files"].as_array().map(Vec::len), Some(2));
    let hits = result(
        &mut client,
        "code.graph.search",
        json!({ "workspace_id": id, "query": "save" }),
    );
    assert_eq!(hits["hits"][0]["node"]["symbol_id"], "src/store.rs#save");
    let inspect = result(
        &mut client,
        "code.graph.inspect",
        json!({ "workspace_id": id, "target": "src/store.rs#save" }),
    );
    assert_eq!(inspect["incoming_total"], 1);
    let neighbors = result(
        &mut client,
        "code.graph.neighbors",
        json!({ "workspace_id": id, "target": "src/lib.rs#handle", "direction": "out" }),
    );
    assert_eq!(
        neighbors["edges"][0]["to"]["symbol_id"],
        "src/store.rs#save"
    );
    let flow = result(
        &mut client,
        "code.graph.flow",
        json!({ "workspace_id": id, "entry": "src/lib.rs#handle" }),
    );
    assert_eq!(flow["steps"][0]["node"]["name"], "save");
    let clean = result(
        &mut client,
        "code.graph.impact",
        json!({ "workspace_id": id }),
    );
    assert_eq!(clean["total"], 0);

    workspace.write(
        "src/store.rs",
        "pub fn save() {\n    let _changed = 1;\n}\n",
    );
    wait_changed(&mut client, &id, "src/store.rs");
    let impact = result(
        &mut client,
        "code.graph.impact",
        json!({ "workspace_id": id }),
    );
    assert!(
        impact["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|i| i["node"]["name"] == "handle")),
        "{impact}"
    );

    let unknown = client.error(
        "code.graph.inspect",
        json!({ "workspace_id": id, "target": "src/store.rs#sav" }),
    );
    assert_eq!(unknown["code"], "invalid_params", "{unknown}");
    client.close();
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
    let mut client = start(&profile);
    let id = client.open_workspace(&repository.path().join("app"));
    wait_ready(&mut client, &id);

    let impact = result(
        &mut client,
        "code.graph.impact",
        json!({ "workspace_id": id }),
    );

    let changed: Vec<_> = impact["changed"]
        .as_array()
        .expect("changed")
        .iter()
        .map(|node| node["file"].as_str().expect("file"))
        .collect();
    assert!(!changed.is_empty(), "{impact}");
    assert!(changed.iter().all(|file| *file == "src/lib.rs"), "{impact}");
    client.close();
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
    let mut client = start(&profile);
    let id = client.open_workspace(workspace.path());
    wait_ready(&mut client, &id);
    let params = json!({ "workspace_id": id });
    let calls = |client: &mut Client| {
        let params = json!({ "workspace_id": id, "target": "src/lib.rs#run", "direction": "out" });
        let edges = result(client, "code.graph.neighbors", params)["edges"].clone();
        edges
            .as_array()
            .expect("edges")
            .iter()
            .filter(|edge| edge["to"]["name"] == "save")
            .cloned()
            .collect::<Vec<_>>()
    };
    println!("by syntax: {:?}", calls(&mut client));

    let accepted = result(&mut client, "code.graph.refresh", params.clone());
    let job_id = accepted["job_id"].as_str().expect("job id");
    let job = wait_job(&mut client, job_id);
    assert_eq!(job["state"], "succeeded", "{job}");
    let message = result(&mut client, "code.graph.status", params.clone())["message"].clone();
    assert_eq!(job["result"]["semantic"], "running", "{message}");
    let deadline = Instant::now() + Duration::from_secs(240);
    let status = loop {
        let status = result(&mut client, "code.graph.status", params.clone());
        if status["semantic"] != "running" {
            break status;
        }
        assert!(Instant::now() < deadline, "still running: {status}");
        std::thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(status["semantic"], "ready", "{status}");

    let edges = calls(&mut client);
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0]["to"]["symbol_id"], "src/lib.rs#B.save");
    assert_eq!(edges[0]["basis"], "semantic");
    let cache = std::fs::read_dir(profile.root().join("codegraph"))
        .expect("cache folder")
        .filter_map(Result::ok)
        .any(|entry| entry.path().join("semantic.json").is_file());
    assert!(cache, "the result was not saved");
    client.close();
}

#[test]
fn manifests_connect_crates_and_editing_one_rebuilds() {
    // Folder names say nothing about crate names: only the manifests do.
    let manifest = |depends: &str| {
        format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\n{depends}")
    };
    let workspace = WorkspaceFixture::new(&[
        ("one/Cargo.toml", &manifest("")),
        (
            "one/src/lib.rs",
            "pub fn handle() {\n    stock::save();\n}\n",
        ),
        (
            "two/Cargo.toml",
            "[package]\nname = \"stock\"\nversion = \"0.1.0\"\n",
        ),
        ("two/src/lib.rs", "pub fn save() {}\n"),
    ]);
    let profile = ProfileFixture::new();
    let mut client = start(&profile);
    let id = open_and_subscribe(&mut client, workspace.path());
    wait_ready(&mut client, &id);
    // `(target, status)` of the calls out of `handle`.
    let callees = |client: &mut Client| {
        let params =
            json!({ "workspace_id": id, "target": "one/src/lib.rs#handle", "direction": "out" });
        result(client, "code.graph.neighbors", params)["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .map(|edge| {
                let target = edge["to"]["symbol_id"].as_str().unwrap_or_default();
                let status = edge["status"].as_str().unwrap_or_default();
                (target.to_string(), status.to_string())
            })
            .collect::<Vec<_>>()
    };
    // Without the dependency the call cannot reach the other crate.
    assert_eq!(callees(&mut client), []);

    workspace.write(
        "one/Cargo.toml",
        &manifest("stock = { path = \"../two\" }\n"),
    );
    wait_changed(&mut client, &id, "one/Cargo.toml");

    let save = ("two/src/lib.rs#save".to_string(), "resolved".to_string());
    assert_eq!(callees(&mut client), [save]);
    client.close();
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
/// -p windagent-runtime-host --test it codegraph_rpc:: -- --ignored --nocapture`.
/// `WINDAGENT_CG_SEMANTIC=1` adds a real rust-analyzer run (minutes, 8 GB).
#[test]
#[ignore = "needs WINDAGENT_CG_COPY, a throwaway checkout that gets edited"]
fn measure_the_host_on_a_real_repository() {
    let copy =
        std::path::PathBuf::from(std::env::var("WINDAGENT_CG_COPY").expect("WINDAGENT_CG_COPY"));
    let profile = ProfileFixture::new();
    let mut client = start(&profile);
    let id = open_and_subscribe(&mut client, &copy);
    println!("memory before indexing: {}", host_memory_mib(&profile));

    let started = Instant::now();
    let status = wait_ready(&mut client, &id);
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
        wait_changed(&mut client, &id, file);
        saves.push(started.elapsed());
    }
    println!(
        "save to new graph ({} saves): {}",
        saves.len(),
        percentiles(saves)
    );

    let target = "crates/domains/workspace/core/src/watcher.rs";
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
            result(&mut client, &format!("code.graph.{name}"), params.clone());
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
    let accepted = result(
        &mut client,
        "code.graph.refresh",
        json!({ "workspace_id": id }),
    );
    let job = wait_job(&mut client, accepted["job_id"].as_str().expect("job id"));
    println!("semantic_refresh: {job}");
    let status = loop {
        let status = result(
            &mut client,
            "code.graph.status",
            json!({ "workspace_id": id }),
        );
        if status["semantic"] != "running" {
            break status;
        }
        std::thread::sleep(Duration::from_secs(5));
    };
    println!("type check: {:?}: {status}", started.elapsed());
    std::thread::sleep(Duration::from_secs(3));
    let status = wait_ready(&mut client, &id);
    println!(
        "after: semantic {}, files {}, {}",
        status["semantic"], status["semantic_files"], status["languages"]
    );
    println!("memory after type check: {}", host_memory_mib(&profile));
}

/// Private memory of the host of this profile, in MiB, now and at its peak.
fn memory_of(pid: &str) -> (u64, u64) {
    let script = format!(
        "$p = Get-Process -Id {pid}; '{{0}} {{1}}' -f [int]($p.PrivateMemorySize64/1MB), \
         [int]($p.PeakPagedMemorySize64/1MB)"
    );
    let text = run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        Path::new("."),
    );
    let mut numbers = text.split_whitespace().filter_map(|n| n.parse().ok());
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0))
}

fn host_pid(profile: &ProfileFixture) -> String {
    let marker = profile.root().file_name().expect("name").to_string_lossy();
    let script = format!(
        "(Get-CimInstance Win32_Process -Filter \"Name='windagent-runtime-host.exe'\" | \
         Where-Object {{ $_.CommandLine -like '*{marker}*' }}).ProcessId"
    );
    run(
        "powershell",
        &["-NoProfile", "-Command", &script],
        profile.root(),
    )
    .trim()
    .to_string()
}

/// Sizes and latencies on any checkout, without writing to it:
/// `WINDAGENT_CG_READONLY=<repo> cargo test --release -p windagent-runtime-host
/// --test it codegraph_rpc::measure_a_repository -- --ignored --nocapture`
#[test]
#[ignore = "needs WINDAGENT_CG_READONLY"]
fn measure_a_repository_without_writing_to_it() {
    const GIVE_UP_MIB: u64 = 6_000;
    let repository = std::env::var("WINDAGENT_CG_READONLY").expect("WINDAGENT_CG_READONLY");
    let profile = ProfileFixture::new();
    let mut client = start(&profile);
    let id = client.open_workspace(Path::new(&repository));
    let pid = host_pid(&profile);
    let params = json!({ "workspace_id": id });

    let started = Instant::now();
    let status = loop {
        let status = result(&mut client, "code.graph.status", params.clone());
        if status["state"] != "indexing" {
            break status;
        }
        let (now, peak) = memory_of(&pid);
        assert!(now < GIVE_UP_MIB, "gave up at {now} MiB (peak {peak})");
        assert!(started.elapsed() < Duration::from_secs(600), "too slow");
        std::thread::sleep(Duration::from_millis(250));
    };
    let (now, peak) = memory_of(&pid);
    println!(
        "first scan: {:?}, state {}",
        started.elapsed(),
        status["state"]
    );
    println!("memory: {now} MiB private, peak {peak}");
    println!(
        "edges {}, skipped {}, message {}, build {} ms",
        status["edges"], status["skipped_total"], status["message"], status["last_index_ms"]
    );
    println!("languages: {}", status["languages"]);

    let response = client.reply("code.graph.map", params.clone());
    let map = &response["result"];
    println!(
        "map: {} bytes, {} of {} files, {} links, truncated {}, error {}",
        map.to_string().len(),
        map["files"].as_array().map_or(0, Vec::len),
        map["files_total"],
        map["links"].as_array().map_or(0, Vec::len),
        map["truncated"],
        response["error"]["data"]["code"]
    );
    let target = map["files"][0]["path"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| {
            let hits = result(
                &mut client,
                "code.graph.search",
                json!({ "workspace_id": id, "query": "config" }),
            );
            hits["hits"][0]["node"]["file"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        });
    let queries = [
        ("map", params.clone()),
        ("search", json!({ "workspace_id": id, "query": "config" })),
        ("inspect", json!({ "workspace_id": id, "target": target })),
        (
            "neighbors",
            json!({ "workspace_id": id, "target": target, "direction": "both", "depth": 2 }),
        ),
        ("impact", json!({ "workspace_id": id })),
    ];
    for (name, params) in queries {
        let mut times = Vec::new();
        let mut bytes = 0;
        for _ in 0..12 {
            let started = Instant::now();
            let response = client.reply(&format!("code.graph.{name}"), params.clone());
            times.push(started.elapsed());
            bytes = bytes.max(response.to_string().len());
            std::thread::sleep(Duration::from_millis(1100));
        }
        println!("{name}: {}, largest {bytes} bytes", percentiles(times));
    }
    let (now, peak) = memory_of(&pid);
    println!("memory after queries: {now} MiB private, peak {peak}");
}

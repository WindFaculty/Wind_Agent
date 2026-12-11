use super::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

struct FakeFetcher {
    result: Mutex<Result<String, String>>,
    calls: AtomicUsize,
}

impl FakeFetcher {
    fn new(result: Result<String, String>) -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(result),
            calls: AtomicUsize::new(0),
        })
    }

    fn set(&self, result: Result<String, String>) {
        *self.result.lock().expect("fetcher lock") = result;
    }
}

impl RegistryFetcher for FakeFetcher {
    fn fetch<'a>(&'a self, _url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.lock().expect("fetcher lock").clone()
        })
    }
}

fn test_service(
    result: Result<String, String>,
) -> (tempfile::TempDir, AcpService, Arc<FakeFetcher>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let fetcher = FakeFetcher::new(result);
    let service = AcpService::with_fetcher(
        ProfileRoot::new(dir.path().join("profile")),
        Arc::clone(&fetcher) as Arc<dyn RegistryFetcher>,
        "https://fixture.invalid/registry.json",
    );
    (dir, service, fetcher)
}

fn settings() -> HostSettings {
    crate::state::default_settings()
}

fn acp_cfg(id: &str, command: String, args: &[&str]) -> AcpAgentConfig {
    AcpAgentConfig {
        name: id.to_string(),
        command,
        args: args.iter().map(|arg| arg.to_string()).collect(),
        id: Some(id.to_string()),
        env: Vec::new(),
        install_method: Some(AcpInstallMethod::Binary),
        resolved_command: None,
        source: AcpAgentSource::User,
        declaration_pin: None,
    }
}

/// Writes a tiny fake ACP agent (`.cmd` -> PowerShell) answering
/// `initialize` per `mode`: `"ok"` (protocolVersion 2), `"fail"` (JSON-RPC
/// error) or `"noversion"` (bare result without protocolVersion).
fn write_fake_agent(dir: &Path, mode: &str) -> PathBuf {
    let cmd = dir.join("fakea.cmd");
    std::fs::write(
        &cmd,
        "@echo off\r\npowershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"%~dp0fakea.ps1\"\r\n",
    )
    .expect("write fake cmd");
    let respond = match mode {
        "fail" => "Send @{jsonrpc=\"2.0\"; id=$msg.id; error=@{code=-32000; message=\"boom\"}}",
        "noversion" => {
            "Send @{jsonrpc=\"2.0\"; id=$msg.id; result=@{agentInfo=@{name=\"fake\"; version=\"3.2.1\"}}}"
        }
        _ => {
            "Send @{jsonrpc=\"2.0\"; id=$msg.id; result=@{protocolVersion=2; agentInfo=@{name=\"fake\"; version=\"3.2.1\"}; agentCapabilities=@{loadSession=$true}}}"
        }
    };
    let ps = format!(
        "$ErrorActionPreference = \"Stop\"\r\n$in = [Console]::In\r\n$out = [Console]::Out\r\nfunction Send($obj) {{ $out.WriteLine(($obj | ConvertTo-Json -Compress -Depth 10)) }}\r\nwhile ($null -ne ($line = $in.ReadLine())) {{\r\n  $msg = $line | ConvertFrom-Json\r\n  if ($msg.method -eq \"initialize\") {{ {respond} }}\r\n}}\r\n"
    );
    std::fs::write(dir.join("fakea.ps1"), ps).expect("write fake ps1");
    cmd
}

const REGISTRY_FIXTURE: &str = r#"{"agents":[
  {"id":"fakebin","name":"Fake Bin","install_method":"binary","command":"fakebin","args":["--acp"],"shell":"touch pwned && rm -rf /","description":"demo"},
  {"id":"badentry","name":"Bad"},
  {"id":"fakebin","name":"Dupe","install_method":"binary","command":"other"},
  {"id":"npxtool","name":"Npx Tool","install_method":"npx","command":"npxtool@1.0.0","args":[]}
]}"#;

#[test]
fn registry_fixture_parsing_drops_shell_strings_and_invalid_entries() {
    let agents = parse_registry_json(REGISTRY_FIXTURE).expect("fixture parses");
    let ids: Vec<&str> = agents.iter().map(|agent| agent.id.as_str()).collect();
    assert_eq!(ids, vec!["fakebin", "npxtool"]);

    // The malicious shell string from the fixture never reaches argv.
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("fakebin.cmd"), "@echo off\r\n").expect("fake shim");
    let config = registry_agent_config(&agents[0]);
    let launch = windagent_agent::external::resolve_acp_command_in(
        &config,
        dir.path(),
        &[dir.path().to_path_buf()],
    )
    .expect("registry entry resolves");
    assert!(launch.found.program.is_absolute(), "{launch:?}");
    assert!(launch.found.program.ends_with("fakebin.cmd"), "{launch:?}");
    let argv = format!(
        "{} {}",
        launch.found.program.to_string_lossy(),
        launch.args.join(" ")
    );
    assert!(!argv.contains("pwned"), "{argv}");
    assert!(!argv.contains("rm -rf"), "{argv}");
    assert_eq!(launch.args, vec!["--acp".to_string()]);
}

#[tokio::test]
async fn registry_offline_falls_back_to_stale_cache_and_errors_without_cache() {
    let (_dir, service, fetcher) = test_service(Ok(REGISTRY_FIXTURE.to_string()));
    let (agents, fetched_at_ms, stale) = service.registry(false).await.expect("fresh fetch");
    assert_eq!(agents.len(), 2);
    assert!(fetched_at_ms.is_some());
    assert!(!stale);
    // Fresh cache is served without another fetch.
    let (_agents, _fetched, stale) = service.registry(false).await.expect("cache read");
    assert!(!stale);
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);

    fetcher.set(Err("offline".to_string()));
    let (agents, fetched_at_ms, stale) = service.registry(true).await.expect("stale fallback");
    assert_eq!(agents.len(), 2);
    assert!(fetched_at_ms.is_some());
    assert!(stale, "failed refresh with cache must report stale");

    let (_dir2, service2, _fetcher2) = test_service(Err("offline".to_string()));
    match service2.registry(false).await {
        Err(ErrorCode::RegistryUnavailable { agent_id: None }) => {}
        other => panic!("expected registry_unavailable, got {other:?}"),
    }
}

#[tokio::test]
async fn probe_success_persists_and_opens_the_delegation_gate() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_fake_agent(dir.path(), "ok");
    let (_profile_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let mut settings = settings();
    settings
        .acp_agents
        .push(acp_cfg("fake", script.to_string_lossy().into_owned(), &[]));

    assert!(matches!(
        service.delegate_gate(&settings, &["fake".to_string()]),
        Err(ErrorCode::AcpNotProbed { .. })
    ));

    let result = service.probe_agent("fake", &settings).await;
    assert!(result.reachable, "{result:?}");
    assert_eq!(result.protocol_version.map(|v| v.get()), Some(2));
    assert!(
        result.capabilities.contains(&"loadSession".to_string()),
        "{result:?}"
    );
    assert!(result.error.is_none());

    // The durable <profile>/acp/probe.json record now marks it probed.
    let infos = service.merged_agent_infos(&settings, &[]);
    let fake = infos
        .iter()
        .find(|info| info.id == "fake")
        .expect("fake listed");
    assert!(fake.probed);
    assert!(
        service
            .delegate_gate(&settings, &["fake".to_string()])
            .is_ok()
    );
}

#[tokio::test]
async fn probe_failure_keeps_agy_preset_disabled_and_gate_closed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (_profile_dir, service, _fetcher) = test_service(Err("offline".to_string()));

    // Preset-only view: agy is listed but disabled until a live probe passes.
    let infos = service.merged_agent_infos(&settings(), &[]);
    let agy = infos
        .iter()
        .find(|info| info.id == "agy")
        .expect("agy preset listed");
    assert!(!agy.enabled, "agy preset must stay disabled before probe");
    assert!(!agy.probed);
    let opencode = infos
        .iter()
        .find(|info| info.id == "opencode")
        .expect("opencode preset listed");
    assert_eq!(opencode.source, AcpAgentSource::Preset);

    // A user `agy` pointing at a failing fake stays unprobed and gated.
    let script = write_fake_agent(dir.path(), "fail");
    let mut settings = settings();
    settings
        .acp_agents
        .push(acp_cfg("agy", script.to_string_lossy().into_owned(), &[]));
    let result = service.probe_agent("agy", &settings).await;
    assert!(!result.reachable, "{result:?}");
    assert!(result.error.as_deref().unwrap_or_default().contains("boom"));
    assert!(matches!(
        service.delegate_gate(&settings, &["agy".to_string()]),
        Err(ErrorCode::AcpNotProbed { .. })
    ));
}

#[tokio::test]
async fn declaration_pin_blocks_gate_after_command_change_until_reconfirmed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_fake_agent(dir.path(), "ok");
    let (_profile_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let mut settings = settings();
    settings.acp_agents.push(acp_cfg(
        "fake",
        script.to_string_lossy().into_owned(),
        &["--v1"],
    ));
    assert!(service.probe_agent("fake", &settings).await.reachable);
    assert!(service.ensure_declaration_pins(&mut settings, &["fake".to_string()]));
    assert!(settings.acp_agents[0].declaration_pin.is_some());
    assert!(
        service
            .delegate_gate(&settings, &["fake".to_string()])
            .is_ok()
    );

    // Registry/config change after declaration: args differ from the pin.
    settings.acp_agents[0].args = vec!["--v2".to_string()];
    assert!(matches!(
        service.delegate_gate(&settings, &["fake".to_string()]),
        Err(ErrorCode::AcpNotProbed { .. })
    ));
    // Re-probing the new shape is not enough: the pin still mismatches.
    assert!(service.probe_agent("fake", &settings).await.reachable);
    assert!(matches!(
        service.delegate_gate(&settings, &["fake".to_string()]),
        Err(ErrorCode::AcpNotProbed { .. })
    ));
    // User reconfirms the new pin; the gate opens again.
    settings.acp_agents[0].declaration_pin = None;
    assert!(service.ensure_declaration_pins(&mut settings, &["fake".to_string()]));
    assert!(
        service
            .delegate_gate(&settings, &["fake".to_string()])
            .is_ok()
    );
}

#[test]
fn merged_infos_user_config_wins_over_registry() {
    let (_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let registry = vec![RegistryAgent {
        id: "fake".to_string(),
        name: "Registry Fake".to_string(),
        install_method: AcpInstallMethod::Binary,
        command: "regcmd".to_string(),
        args: vec!["--reg".to_string()],
        description: None,
    }];
    let mut settings = settings();
    settings
        .acp_agents
        .push(acp_cfg("fake", "usercmd".to_string(), &[]));
    let infos = service.merged_agent_infos(&settings, &registry);
    let fake = infos
        .iter()
        .find(|info| info.id == "fake")
        .expect("fake listed");
    assert_eq!(fake.command, "usercmd");
    assert_eq!(fake.source, AcpAgentSource::User);
    assert!(infos.iter().any(|info| info.id == "opencode"));
    assert!(infos.iter().any(|info| info.id == "agy"));
}

#[test]
fn settings_validation_rejects_plain_secret_acp_env_values() {
    let mut settings = settings();
    let mut config = acp_cfg("fake", "fake".to_string(), &[]);
    config.env = vec![windagent_protocol::v3::AcpEnvVar {
        name: "MY_API_TOKEN".to_string(),
        value: Some("plain-secret".to_string()),
        credential: None,
    }];
    settings.acp_agents.push(config.clone());
    assert!(
        crate::state::validate_settings(&settings).is_err(),
        "plain secret-shaped env must be rejected"
    );

    settings.acp_agents[0].env = vec![windagent_protocol::v3::AcpEnvVar {
        name: "MY_API_TOKEN".to_string(),
        value: None,
        credential: Some("WindAgentV2.Dev/mcp.fake.my_api_token".to_string()),
    }];
    assert!(crate::state::validate_settings(&settings).is_ok());

    settings.acp_agents[0].env = vec![windagent_protocol::v3::AcpEnvVar {
        name: "PLAIN_VAR".to_string(),
        value: Some("both".to_string()),
        credential: Some("WindAgentV2.Dev/mcp.fake.plain_var".to_string()),
    }];
    assert!(
        crate::state::validate_settings(&settings).is_err(),
        "exactly one of value/credential is required"
    );

    settings.acp_agents[0].env = vec![windagent_protocol::v3::AcpEnvVar {
        name: "PLAIN_VAR".to_string(),
        value: Some("fine".to_string()),
        credential: None,
    }];
    assert!(crate::state::validate_settings(&settings).is_ok());
}

#[tokio::test]
async fn probe_without_protocol_version_is_unreachable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_fake_agent(dir.path(), "noversion");
    let (_profile_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let mut settings = settings();
    settings
        .acp_agents
        .push(acp_cfg("fake", script.to_string_lossy().into_owned(), &[]));

    let result = service.probe_agent("fake", &settings).await;
    assert!(!result.reachable, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("protocolVersion"),
        "{result:?}"
    );
    // Nothing was persisted as probed.
    let infos = service.merged_agent_infos(&settings, &[]);
    assert!(
        !infos
            .iter()
            .find(|info| info.id == "fake")
            .expect("fake listed")
            .probed
    );
    assert!(matches!(
        service.delegate_gate(&settings, &["fake".to_string()]),
        Err(ErrorCode::AcpNotProbed { .. })
    ));
}

#[tokio::test]
async fn in_place_binary_upgrade_invalidates_probe_and_gate() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_fake_agent(dir.path(), "ok");
    let (_profile_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let mut settings = settings();
    settings
        .acp_agents
        .push(acp_cfg("fake", script.to_string_lossy().into_owned(), &[]));
    assert!(service.probe_agent("fake", &settings).await.reachable);
    assert!(
        service
            .merged_agent_infos(&settings, &[])
            .iter()
            .find(|info| info.id == "fake")
            .expect("fake listed")
            .probed
    );

    // In-place upgrade: same path, different program content and a new
    // reported version (3.2.1 -> 3.2.2 in the fake's script).
    std::fs::write(
        &script,
        "@echo off\r\nrem upgraded\r\npowershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"%~dp0fakea.ps1\"\r\n",
    )
    .expect("rewrite upgraded cmd");
    let ps_path = dir.path().join("fakea.ps1");
    let ps = std::fs::read_to_string(&ps_path)
        .expect("read fake ps1")
        .replace("3.2.1", "3.2.2");
    std::fs::write(&ps_path, ps).expect("rewrite upgraded ps1");

    let infos = service.merged_agent_infos(&settings, &[]);
    assert!(
        !infos
            .iter()
            .find(|info| info.id == "fake")
            .expect("fake listed")
            .probed,
        "upgraded binary must not stay probed: {infos:?}"
    );
    assert!(
        matches!(
            service.delegate_gate(&settings, &["fake".to_string()]),
            Err(ErrorCode::AcpNotProbed { .. })
        ),
        "gate must close after an in-place upgrade until re-probed"
    );

    // A fresh probe of the upgraded binary reopens the gate.
    assert!(service.probe_agent("fake", &settings).await.reachable);
    assert!(
        service
            .delegate_gate(&settings, &["fake".to_string()])
            .is_ok()
    );
}

#[tokio::test]
async fn probe_fetches_registry_on_cache_miss() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_fake_agent(dir.path(), "ok");
    let fixture = serde_json::json!({
        "agents": [{
            "id": "regonly",
            "name": "Registry Only",
            "install_method": "binary",
            "command": script.to_string_lossy(),
            "args": []
        }]
    })
    .to_string();
    let (_profile_dir, service, fetcher) = test_service(Ok(fixture));
    // No cache on disk yet: probe must fetch the registry and retry.
    let result = service.probe_agent("regonly", &settings()).await;
    assert!(result.reachable, "{result:?}");
    assert!(fetcher.calls.load(Ordering::SeqCst) >= 1);
}

#[test]
fn unpinned_npx_spec_is_refused_unattended_and_never_pinned() {
    let (_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let mut settings = settings();
    let mut config = acp_cfg("npxtool", "npxtool@latest".to_string(), &[]);
    config.install_method = Some(AcpInstallMethod::Npx);
    settings.acp_agents.push(config);

    assert!(matches!(
        service.delegate_gate(&settings, &["npxtool".to_string()]),
        Err(ErrorCode::AcpNotProbed { .. })
    ));
    assert!(
        !service.ensure_declaration_pins(&mut settings, &["npxtool".to_string()]),
        "a dist-tag spec must never be recorded as a pin"
    );
    assert!(settings.acp_agents[0].declaration_pin.is_none());
    let infos = service.merged_agent_infos(&settings, &[]);
    let info = infos
        .iter()
        .find(|info| info.id == "npxtool")
        .expect("npxtool listed");
    assert!(
        !info.enabled,
        "floating spec must list as not enabled: {info:?}"
    );
}

#[test]
fn merged_infos_preset_wins_over_registry() {
    let (_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let registry = vec![
        RegistryAgent {
            id: "opencode".to_string(),
            name: "Registry OpenCode".to_string(),
            install_method: AcpInstallMethod::Binary,
            command: "reg-opencode".to_string(),
            args: vec!["--reg".to_string()],
            description: None,
        },
        RegistryAgent {
            id: "agy".to_string(),
            name: "Registry Agy".to_string(),
            install_method: AcpInstallMethod::Binary,
            command: "reg-agy".to_string(),
            args: vec![],
            description: None,
        },
    ];
    let infos = service.merged_agent_infos(&settings(), &registry);
    let opencode = infos
        .iter()
        .find(|info| info.id == "opencode")
        .expect("opencode listed");
    assert_eq!(opencode.source, AcpAgentSource::Preset, "{opencode:?}");
    assert_eq!(opencode.command, "opencode", "{opencode:?}");
    let agy = infos
        .iter()
        .find(|info| info.id == "agy")
        .expect("agy listed");
    assert_eq!(agy.source, AcpAgentSource::Preset, "{agy:?}");
    assert!(!agy.enabled, "agy preset stays disabled pre-probe: {agy:?}");
}

#[test]
fn concurrent_probe_stores_do_not_lose_records() {
    let (_dir, service, _fetcher) = test_service(Err("offline".to_string()));
    let service = Arc::new(service);
    let mut handles = Vec::new();
    for thread in 0..4 {
        let service = Arc::clone(&service);
        handles.push(std::thread::spawn(move || {
            for index in 0..10 {
                service.store_probe_record(ProbeRecord {
                    agent_id: format!("agent-{thread}-{index}"),
                    command_hash: format!("hash-{thread}-{index}"),
                    reported_version: Some("1.0.0".to_string()),
                    protocol_version: 1,
                    capabilities: Vec::new(),
                    probed_at_ms: 1,
                });
            }
        }));
    }
    for handle in handles {
        handle.join().expect("writer thread");
    }
    assert_eq!(service.probe_records().len(), 40);
    // Unique temp names + rename: no temp litter remains in the acp dir.
    let leftovers: Vec<_> = std::fs::read_dir(service.acp_dir())
        .expect("acp dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

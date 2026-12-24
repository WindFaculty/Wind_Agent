//! PH13: external ACP workers (`codex`, `claude_code`, `acp:<name>`) through
//! the real host binary with a PowerShell fake ACP agent (no real agent, no
//! network, no window). The fixture answers ACP stdio and calls the real
//! `windagent-orch` MCP child (`windagent-runtime-host --mcp-orch`).

mod common;

use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, error_code, tool, wait_until,
};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    AcpAgentConfig, AcpAgentSource, AcpInstallMethod, BackgroundSettings, Budget, BudgetPeriod,
    BudgetScope, CompanySettings, HostPermissionMode, HostSettings, OrchestrationSettings, SafeU64,
};

// ---------------------------------------------------------------------------
// Fake ACP agent (PowerShell, ACP stdio + MCP child)
// ---------------------------------------------------------------------------

const FAKE_ACP_PS: &str = r##"param(
  [string]$Mode = "done",
  [string]$Log = "",
  [string]$Options = "none",
  [string]$PidFile = "",
  [string]$StateFile = "",
  [string]$FileName = "from-acp.txt"
)
$ErrorActionPreference = "Continue"
$in = [Console]::In
$out = [Console]::Out
$script:logWriter = $null
if ($Log -ne "") {
  try {
    $fs = [System.IO.File]::Open($Log, [System.IO.FileMode]::Append, [System.IO.FileAccess]::Write, [System.IO.FileShare]::ReadWrite)
    $script:logWriter = New-Object System.IO.StreamWriter($fs, (New-Object System.Text.UTF8Encoding($false)))
    $script:logWriter.AutoFlush = $true
  } catch { $script:logWriter = $null }
}
function Log([string]$line) {
  if ($null -ne $script:logWriter) {
    try { $script:logWriter.WriteLine($line); $script:logWriter.Flush() } catch {}
  }
}
function Send($obj) {
  $out.WriteLine(($obj | ConvertTo-Json -Depth 12 -Compress))
  $out.Flush()
}
$script:cwd = ""
$script:mcp = $null
$script:sessionId = "sess_fake"
$script:promptCount = 0
$script:fileName = $FileName
if ($Mode -eq "stall" -or $Mode -eq "stall_once") {
  if ($PidFile -ne "") { Set-Content -Path $PidFile -Value ([string]$PID) }
}
if ($Mode -eq "eof_without_done") {
  [Console]::Error.WriteLine("fake-acp stderr boom")
}

function Invoke-Mcp([string]$toolName, $arguments) {
  if ($null -eq $script:mcp) { Log "MCP_MISSING"; return $null }
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = [string]$script:mcp.command
  $argsList = @()
  foreach ($a in $script:mcp.args) { $argsList += ('"' + [string]$a + '"') }
  $psi.Arguments = ($argsList -join ' ')
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.CreateNoWindow = $true
  if ($script:cwd -ne "") { $psi.WorkingDirectory = $script:cwd }
  foreach ($e in $script:mcp.env) { $psi.EnvironmentVariables[[string]$e.name] = [string]$e.value }
  $proc = [System.Diagnostics.Process]::Start($psi)
  $proc.StandardInput.WriteLine('{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"fake-acp","version":"1.0"}}}')
  $proc.StandardInput.Flush()
  $initLine = $proc.StandardOutput.ReadLine()
  Log ("MCP_INIT " + $initLine)
  $proc.StandardInput.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}')
  $proc.StandardInput.Flush()
  $proc.StandardInput.WriteLine('{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}')
  $proc.StandardInput.Flush()
  $toolsLine = $proc.StandardOutput.ReadLine()
  Log ("MCP_TOOLS " + $toolsLine)
  $call = @{ jsonrpc = "2.0"; id = 3; method = "tools/call"; params = @{ name = $toolName; arguments = $arguments } }
  $proc.StandardInput.WriteLine(($call | ConvertTo-Json -Depth 12 -Compress))
  $proc.StandardInput.Flush()
  $respLine = $proc.StandardOutput.ReadLine()
  Log ("MCP_CALL " + $toolName + " " + $respLine)
  try { $proc.StandardInput.Close() } catch {}
  try { if (-not $proc.HasExited) { $proc.Kill() } } catch {}
  return $respLine
}

function Request-Permission($id, $toolCall) {
  $opts = @(
    @{ optionId = "allow"; kind = "allow_once"; name = "Allow" },
    @{ optionId = "reject"; kind = "reject_once"; name = "Reject" }
  )
  Send @{ jsonrpc = "2.0"; id = $id; method = "session/request_permission"; params = @{ sessionId = $script:sessionId; toolCall = $toolCall; options = $opts } }
  while ($true) {
    $line2 = $in.ReadLine()
    if ($null -eq $line2) { return "eof" }
    $m2 = $line2 | ConvertFrom-Json
    if ($null -eq $m2.method) {
      if ($m2.id -eq $id) {
        $outcome = [string]$m2.result.outcome.outcome
        if ($outcome -eq "selected") { return ("selected:" + [string]$m2.result.outcome.optionId) }
        return "cancelled"
      }
      continue
    }
    if ($m2.method -eq "session/cancel") { Log "CANCEL"; return "cancelled" }
  }
}

function Finish-Done($msgId, [string]$summary) {
  if ($script:cwd -ne "") {
    Set-Content -Path (Join-Path $script:cwd $script:fileName) -Value "from acp" -Encoding ASCII
  }
  $null = Invoke-Mcp "note" @{ note = "dang chay" }
  $null = Invoke-Mcp "done" @{ outcome = "succeeded"; summary = $summary; files_modified = @($script:fileName) }
  Send @{ jsonrpc = "2.0"; id = $msgId; result = @{ stopReason = "end_turn" } }
}

while ($null -ne ($line = $in.ReadLine())) {
  Log ("RECV " + ($line -replace "[\r\n]+", " "))
  try { $msg = $line | ConvertFrom-Json } catch { Log ("BAD_JSON " + $line); continue }
  if ($null -eq $msg.method) { continue }
  $method = [string]$msg.method
  if ($method -eq "initialize") {
    Log "INIT"
    $auth = @()
    if ($Mode -eq "auth_required") { $auth = @(@{ id = "login"; name = "Login" }) }
    Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ protocolVersion = 1; agentInfo = @{ name = "fake-acp"; version = "1.0.0" }; agentCapabilities = @{}; authMethods = $auth } }
  } elseif ($method -eq "authenticate") {
    Log "AUTHENTICATE"
    Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{} }
  } elseif ($method -eq "session/new") {
    $script:cwd = [string]$msg.params.cwd
    if ($null -ne $msg.params.mcpServers -and @($msg.params.mcpServers).Count -gt 0) {
      $script:mcp = @($msg.params.mcpServers)[0]
    }
    $mcpJson = ""
    if ($null -ne $script:mcp) { $mcpJson = ($script:mcp | ConvertTo-Json -Depth 8 -Compress) }
    Log ("NEW cwd=" + $script:cwd + " mcp=" + $mcpJson)
    if ($Mode -eq "auth_required") {
      Send @{ jsonrpc = "2.0"; id = $msg.id; error = @{ code = -32000; message = "authentication required: login first" } }
    } else {
      $configOptions = @()
      if ($Options -eq "model_effort") {
        $configOptions = @(
          @{ id = "model"; name = "Model"; type = "enum"; options = @(@{ value = "free-model"; name = "Free" }, @{ value = "other-model"; name = "Other" }); currentValue = "other-model" },
          @{ id = "effort"; name = "Effort"; type = "enum"; options = @(@{ value = "low"; name = "Low" }, @{ value = "high"; name = "High" }); currentValue = "low" }
        )
      }
      Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ sessionId = $script:sessionId; modes = @{ availableModes = @(@{ id = "build"; name = "Build" }, @{ id = "plan"; name = "Plan" }); currentModeId = "plan" }; configOptions = $configOptions } }
    }
  } elseif ($method -eq "session/set_mode") {
    Log ("MODE " + [string]$msg.params.modeId)
    Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{} }
  } elseif ($method -eq "session/set_config_option") {
    Log ("CONFIG " + [string]$msg.params.configId + "=" + [string]$msg.params.value)
    Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{} }
  } elseif ($method -eq "session/cancel") {
    Log "CANCEL"
  } elseif ($method -eq "session/prompt") {
    $script:promptCount++
    $text = ""
    if (@($msg.params.prompt).Count -gt 0) { $text = [string]@($msg.params.prompt)[0].text }
    Log ("PROMPT " + $script:promptCount + " " + ($text -replace "[\r\n]+", " "))
    Log ("ENV_TARGET " + [string]$env:CARGO_TARGET_DIR)
    Send @{ jsonrpc = "2.0"; method = "session/update"; params = @{ sessionId = $script:sessionId; update = @{ sessionUpdate = "agent_message_chunk"; content = @{ type = "text"; text = "fake-acp running" } } } }
    if ($Mode -eq "stall" -or ($Mode -eq "stall_once" -and -not (Test-Path $StateFile))) {
      if ($Mode -eq "stall_once") { Set-Content -Path $StateFile -Value "stalled" }
      Start-Sleep -Seconds 120
      Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
    } elseif ($Mode -eq "eof_without_done") {
      exit 3
    } elseif ($Mode -eq "exit_without_done") {
      Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
    } elseif ($Mode -eq "clean_end") {
      Log "CLEAN_END"
      Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
    } elseif ($Mode -eq "permission_delete" -or $Mode -eq "permission_execute" -or $Mode -eq "permission_hard_deny") {
      $targetPath = Join-Path $script:cwd "delete-me.txt"
      if ($Mode -eq "permission_delete") {
        $toolCall = @{ toolCallId = ("perm-" + $script:promptCount); title = "Delete temp file"; kind = "delete"; status = "pending"; locations = @(@{ path = $targetPath }); rawInput = @{ path = $targetPath } }
      } elseif ($Mode -eq "permission_execute") {
        $toolCall = @{ toolCallId = ("perm-" + $script:promptCount); title = "Run tests"; kind = "execute"; status = "pending"; locations = @(); rawInput = @{ command = "cargo test" } }
      } else {
        $toolCall = @{ toolCallId = ("perm-" + $script:promptCount); title = "Delete git config"; kind = "delete"; status = "pending"; locations = @(@{ path = (Join-Path $script:cwd ".git\config") }); rawInput = @{} }
      }
      $outcome = Request-Permission (9000 + $script:promptCount) $toolCall
      Log ("PERM " + $script:promptCount + " " + $outcome)
      if ($outcome -eq "selected:allow") {
        if ($Mode -eq "permission_hard_deny") {
          Log "HARD_DENY_ALLOWED"
          Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
        } else {
          Finish-Done $msg.id "ACP permission granted. Nothing left. Done."
        }
      } else {
        Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
      }
    } elseif ($Mode -eq "ask_then_done") {
      if ($script:promptCount -eq 1) {
        $null = Invoke-Mcp "ask" @{ question = "A hay B?"; options = @("A", "B") }
        Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
      } else {
        $null = Invoke-Mcp "done" @{ outcome = "succeeded"; summary = "ACP worker finished after answer. Nothing left. Done."; files_modified = @() }
        Send @{ jsonrpc = "2.0"; id = $msg.id; result = @{ stopReason = "end_turn" } }
      }
    } else {
      Finish-Done $msg.id ("ACP worker done. Wrote " + $script:fileName + ". Nothing left.")
    }
  } elseif ($null -ne $msg.id) {
    Send @{ jsonrpc = "2.0"; id = $msg.id; error = @{ code = -32601; message = ("unknown method " + $method) } }
  }
}
"##;

fn write_fake_agent_script(dir: &Path) {
    fs::create_dir_all(dir).expect("fixture dir");
    fs::write(dir.join("fake_acp.ps1"), FAKE_ACP_PS).expect("write fake ps1");
}

fn fake_agent_config(
    dir: &Path,
    name: &str,
    mode: &str,
    options: &str,
    log: &Path,
    pid_file: &Path,
    state_file: &Path,
) -> AcpAgentConfig {
    write_fake_agent_script(dir);
    let cmd = dir.join(format!("{name}.cmd"));
    let content = format!(
        "@echo off\r\npowershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"%~dp0fake_acp.ps1\" -Mode {mode} -Log \"{}\" -Options {options} -PidFile \"{}\" -StateFile \"{}\" -FileName \"from-{name}.txt\"\r\n",
        log.display(),
        pid_file.display(),
        state_file.display()
    );
    fs::write(&cmd, content).expect("write fake cmd");
    AcpAgentConfig {
        name: name.to_string(),
        command: cmd.to_string_lossy().into_owned(),
        args: Vec::new(),
        id: Some(name.to_string()),
        env: Vec::new(),
        install_method: Some(AcpInstallMethod::Binary),
        resolved_command: None,
        source: AcpAgentSource::User,
        declaration_pin: None,
    }
}

// ---------------------------------------------------------------------------
// Host helpers
// ---------------------------------------------------------------------------

fn write_settings(
    profile: &ProfileFixture,
    agents: Vec<AcpAgentConfig>,
    external_workers_enabled: bool,
    timeout_secs: Option<u64>,
) {
    let mut settings: HostSettings = windagent_runtime_host::base::settings::default_settings();
    settings.host_permission_mode = Some(HostPermissionMode::Ask);
    settings.acp_agents = agents;
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        min_free_disk_gb: SafeU64::new(0),
        external_workers_enabled,
        ..Default::default()
    });
    if let Some(secs) = timeout_secs {
        settings.background = Some(BackgroundSettings {
            per_run_timeout_secs: SafeU64::new(secs),
            ..Default::default()
        });
    }
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn set_mock_credentials(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock-coord", "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (HostProcess, String, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_mock_credentials(&mut host);
    let workspace_id = host.open_workspace(workspace);
    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert!(created.get("error").is_none(), "{created}");
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    (host, session_id, workspace_id)
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let status = command.status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
}

fn plan_one(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    title: &str,
) -> (String, String) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "PH13 ACP test", "tasks": [{ "key": "a", "title": title, "spec": "Do the task." }] }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    let run_id = single_run_id(host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let task_id = detail["result"]["tasks"][0]["id"]
        .as_str()
        .expect("task id")
        .to_string();
    (run_id, task_id)
}

fn wait_for_run(
    host: &mut HostProcess,
    run_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let result = response["result"].clone();
        if predicate(&result) {
            return result;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for run {run_id}: {result}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn prompt_and_maybe_allow(
    host: &mut HostProcess,
    coord: &str,
    text: &str,
    expect_permission: bool,
    decision: &str,
) {
    host.prompt(coord, text);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut answered = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let message = host
            .wait_for(remaining, |message| {
                if message.get("method").and_then(Value::as_str) != Some("session/update")
                    || message["params"]["session_id"].as_str() != Some(coord)
                {
                    return false;
                }
                let kind = message["params"]["update"]["type"].as_str().unwrap_or("");
                kind == "permission_requested" || kind == "turn_completed"
            })
            .unwrap_or_else(|| {
                panic!(
                    "turn did not complete after prompt {text:?}; updates={:?}",
                    host.session_updates(coord)
                )
            });
        let update = &message["params"]["update"];
        if update["type"] == "permission_requested" {
            assert!(expect_permission, "unexpected permission request: {update}");
            assert_eq!(update["category"], "external_agent", "{update}");
            let response = host.request(
                "permission/respond",
                json!({
                    "request_id": update["request_id"],
                    "approval_token": update["approval_token"],
                    "decision": decision,
                }),
            );
            assert!(response.get("error").is_none(), "{response}");
            answered += 1;
            continue;
        }
        break;
    }
    if expect_permission {
        assert!(
            answered >= 1,
            "expected an ExternalAgent permission request"
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn start_external(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    task_id: &str,
    agent: &str,
    model_ref: Option<&str>,
    effort: Option<&str>,
    expect_permission: bool,
    decision: &str,
) {
    let mut params = json!({
        "task_id": task_id,
        "agent": agent,
        "isolation": "worktree"
    });
    if let Some(model) = model_ref {
        params["model_ref"] = json!(model);
    }
    if let Some(effort) = effort {
        params["effort"] = json!(effort);
    }
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool("orch_start", params)]),
            MockStep::Text("started".to_string()),
        ],
    );
    prompt_and_maybe_allow(host, coord, "start", expect_permission, decision);
}

fn host_log_text(profile: &ProfileFixture) -> String {
    let mut text = String::new();
    if let Ok(entries) = fs::read_dir(profile.root().join("logs")) {
        for entry in entries.flatten() {
            if let Ok(content) = fs::read_to_string(entry.path()) {
                text.push_str(&content);
            }
        }
    }
    text
}

fn read_log(log: &Path) -> String {
    fs::read_to_string(log).unwrap_or_default()
}

/// Waits until the fixture log contains every needle (lines are flushed by
/// the fixture; the host may observe `done` before the last fixture line is
/// written, so log assertions must poll instead of reading once).
fn wait_log_contains(log: &Path, needles: &[&str], timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let text = read_log(log);
        if needles.iter().all(|needle| text.contains(needle)) {
            return text;
        }
        if Instant::now() >= deadline {
            panic!(
                "fixture log {} missing {needles:?}; got: {text}",
                log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn process_alive(pid: &str) -> bool {
    let mut command = std::process::Command::new("tasklist");
    command
        .creation_flags(0x08000000)
        .args(["/FI", &format!("PID eq {pid}"), "/NH"]);
    let output = command.output().expect("tasklist");
    String::from_utf8_lossy(&output.stdout).contains(pid)
}

fn probe(host: &mut HostProcess, agent_id: &str) {
    let response = host.request("acp/agents/probe", json!({ "agent_id": agent_id }));
    assert_eq!(
        response["result"]["reachable"], true,
        "probe {agent_id} failed: {response}"
    );
}

fn debug_token(host: &mut HostProcess, dispatch_id: &str) -> (String, String) {
    let response = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": dispatch_id }),
    );
    assert!(response.get("error").is_none(), "{response}");
    (
        response["result"]["endpoint"].as_str().unwrap().to_string(),
        response["result"]["token"].as_str().unwrap().to_string(),
    )
}

// ---------------------------------------------------------------------------
// F13-1: done via MCP -> merge worktree, ChangeSet, coordinator wake, token
// ---------------------------------------------------------------------------

#[test]
fn f13_1_acp_worker_done_via_mcp_merges_worktree_and_wakes_coordinator() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("fake.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "done",
        "none",
        &log,
        &pid,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP task");
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    let (_endpoint, token) = debug_token(&mut host, &dispatch_id);

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "completed"
    });
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["worker"]["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert!(
        dispatch["changeset_id"].is_string(),
        "worktree ChangeSet missing: {detail}"
    );
    assert_eq!(
        dispatch["files_modified"],
        json!(["from-fake-acp.txt"]),
        "{detail}"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("from-fake-acp.txt"))
            .unwrap()
            .trim(),
        "from acp"
    );
    // Task note from MCP `note`.
    let detail_tasks = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(detail_tasks["result"]["tasks"][0]["note"], "dang chay");

    // Coordinator woken by worker_done.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken: {}",
        mock_coord.requests().len()
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let list = messages["result"]["messages"].as_array().expect("messages");
    let done = list
        .iter()
        .find(|message| message["kind"] == "worker_done")
        .expect("worker_done mail");
    assert_eq!(done["from"], "agent:acp:fake-acp", "{done}");
    assert_eq!(done["dispatch_id"], dispatch_id.as_str(), "{done}");

    // Fixture saw the MCP launch config, used only ask/note/done, never
    // authenticated, and built into the host-owned target dir.
    let log_text = wait_log_contains(
        &log,
        &["MCP_CALL done", "MODE build", "ENV_TARGET"],
        Duration::from_secs(10),
    );
    assert!(log_text.contains("INIT"), "{log_text}");
    assert!(!log_text.contains("AUTHENTICATE"), "{log_text}");
    assert!(log_text.contains("NEW cwd="), "{log_text}");
    assert!(log_text.contains("windagent-orch"), "{log_text}");
    assert!(log_text.contains("--mcp-orch"), "{log_text}");
    assert!(log_text.contains("WINDAGENT_ORCH_TOKEN"), "{log_text}");
    assert!(log_text.contains("MCP_TOOLS"), "{log_text}");
    assert!(
        log_text.contains("\"ask\"")
            && log_text.contains("\"note\"")
            && log_text.contains("\"done\""),
        "{log_text}"
    );
    assert!(log_text.contains("MCP_CALL note"), "{log_text}");
    assert!(log_text.contains("MCP_CALL done"), "{log_text}");
    assert!(log_text.contains("MODE build"), "{log_text}");
    let target = profile
        .root()
        .join("orchestration")
        .join("targets")
        .join(&dispatch_id);
    assert!(
        log_text.contains(&format!("ENV_TARGET {}", target.display())),
        "target env mismatch: {log_text}"
    );
    assert!(!target.exists(), "target dir must be cleaned after done");

    // Worktree discarded (the runner retries after terminating the ACP
    // process whose cwd was inside the worktree); ChangeSet recorded.
    let worktrees = profile.root().join("worktrees");
    assert!(
        wait_until(Duration::from_secs(10), || {
            fs::read_dir(&worktrees)
                .map(|entries| entries.flatten().next().is_none())
                .unwrap_or(true)
        }),
        "worktree not discarded: {:?}",
        fs::read_dir(&worktrees)
            .map(|entries| entries.flatten().collect::<Vec<_>>())
            .unwrap_or_default()
    );
    let list = host.request("changeset/list", json!({ "workspace_id": workspace_id }));
    let changesets = list["result"]["changesets"].as_array().expect("changesets");
    assert_eq!(changesets.len(), 1, "{list}");

    // Token revoked, never in run.get or host log.
    let after = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": dispatch_id }),
    );
    assert!(
        matches!(error_code(&after), "stale_dispatch" | "policy_denied"),
        "{after}"
    );
    let run_json = serde_json::to_string(&detail).unwrap();
    assert!(!run_json.contains(&token));
    let host_log = host_log_text(&profile);
    assert!(!host_log.contains(&token), "token leaked into host log");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-2: model/effort config options + unsupported option log
// ---------------------------------------------------------------------------

#[test]
fn f13_2_model_and_effort_apply_only_when_advertised() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log_opt = fixture_dir.path().join("opt.log");
    let log_none = fixture_dir.path().join("none.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let cfg_opt = fake_agent_config(
        fixture_dir.path(),
        "fake-opt",
        "done",
        "model_effort",
        &log_opt,
        &pid,
        &state,
    );
    let cfg_none = fake_agent_config(
        fixture_dir.path(),
        "fake-none",
        "done",
        "none",
        &log_none,
        &pid,
        &state,
    );
    write_settings(&profile, vec![cfg_opt, cfg_none], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-opt");
    probe(&mut host, "fake-none");
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "PH13 options", "tasks": [
                    { "key": "a", "title": "With options", "spec": "Do A." },
                    { "key": "b", "title": "Without options", "spec": "Do B." }
                ] }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(&coord, "plan");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let run_id = single_run_id(&mut host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let tasks: HashMap<String, String> = detail["result"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["title"].as_str().unwrap().to_string(),
                task["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![
                tool(
                    "orch_start",
                    json!({
                        "task_id": tasks["With options"],
                        "agent": "acp:fake-opt",
                        "model_ref": "opencode/free-model",
                        "effort": "high",
                        "isolation": "worktree"
                    }),
                ),
                tool(
                    "orch_start",
                    json!({
                        "task_id": tasks["Without options"],
                        "agent": "acp:fake-none",
                        "model_ref": "opencode/free-model",
                        "effort": "high",
                        "isolation": "worktree"
                    }),
                ),
            ]),
            MockStep::Text("started both".to_string()),
        ],
    );
    // First external use in the coordinator session asks once for the batch.
    prompt_and_maybe_allow(&mut host, &coord, "start both", true, "allow_once");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(90), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches
                    .iter()
                    .all(|dispatch| dispatch["state"] == "completed")
        })
    });
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    let opt_log = wait_log_contains(
        &log_opt,
        &[
            "CONFIG model=free-model",
            "CONFIG effort=high",
            "MCP_CALL done",
        ],
        Duration::from_secs(10),
    );
    assert!(opt_log.contains("CONFIG model=free-model"), "{opt_log}");
    assert!(opt_log.contains("CONFIG effort=high"), "{opt_log}");
    let none_log = wait_log_contains(&log_none, &["MCP_CALL done"], Duration::from_secs(10));
    assert!(!none_log.contains("CONFIG "), "{none_log}");
    let host_log = host_log_text(&profile);
    assert!(
        host_log.contains("orch_worker_option_unsupported"),
        "{host_log}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-3: ask -> WaitingAnswer -> coordinator answer -> done
// ---------------------------------------------------------------------------

#[test]
fn f13_3_ask_then_answer_wakes_worker_and_finishes() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("ask.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "ask_then_done",
        "none",
        &log,
        &pid,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP ask");
    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_id,
                    "agent": "acp:fake-acp",
                    "isolation": "worktree"
                }),
            )]),
            MockStep::Text("started".to_string()),
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::Text("replied".to_string()),
            MockStep::Text("noted".to_string()),
        ],
    );
    prompt_and_maybe_allow(&mut host, &coord, "start", true, "allow_once");
    // The worker asks and ends its turn: WaitingAnswer wakes the coordinator.
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator not woken by ACP question: {}",
        mock_coord.requests().len()
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let question = messages["result"]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("question mail")
        .clone();
    assert_eq!(question["from"], "agent:acp:fake-acp", "{question}");
    assert_eq!(question["dispatch_id"], dispatch_id.as_str(), "{question}");
    let question_id = question["id"].as_str().unwrap().to_string();
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "A" }),
    )]);
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "completed"
    });
    assert_eq!(detail["dispatches"][0]["worker"]["state"], "succeeded");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let log_text = read_log(&log);
            log_text.contains("PROMPT 1 ")
                && log_text.contains("PROMPT 2 ")
                && log_text.contains("MCP_CALL done")
        }),
        "fixture log missing prompts/done: {}",
        read_log(&log)
    );
    let log_text = read_log(&log);
    let prompt2 = log_text
        .lines()
        .find(|line| line.starts_with("PROMPT 2 "))
        .unwrap_or("");
    assert!(
        prompt2.contains("A"),
        "answer missing from wake prompt: {prompt2}"
    );
    assert!(log_text.contains("MCP_CALL done"), "{log_text}");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-4: exit without done / EOF without done -> failed + last message
// ---------------------------------------------------------------------------

#[test]
fn f13_4_exit_or_eof_without_done_fails_with_last_message() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log_exit = fixture_dir.path().join("exit.log");
    let log_eof = fixture_dir.path().join("eof.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let cfg_exit = fake_agent_config(
        fixture_dir.path(),
        "fake-exit",
        "exit_without_done",
        "none",
        &log_exit,
        &pid,
        &state,
    );
    let cfg_eof = fake_agent_config(
        fixture_dir.path(),
        "fake-eof",
        "eof_without_done",
        "none",
        &log_eof,
        &pid,
        &state,
    );
    write_settings(&profile, vec![cfg_exit, cfg_eof], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-exit");
    probe(&mut host, "fake-eof");
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "objective": "PH13 exit", "tasks": [
                    { "key": "a", "title": "Exit", "spec": "Exit without done." },
                    { "key": "b", "title": "Eof", "spec": "Close stdout." }
                ] }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(&coord, "plan");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let run_id = single_run_id(&mut host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let tasks: HashMap<String, String> = detail["result"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["title"].as_str().unwrap().to_string(),
                task["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![
                tool(
                    "orch_start",
                    json!({
                        "task_id": tasks["Exit"],
                        "agent": "acp:fake-exit",
                        "isolation": "worktree"
                    }),
                ),
                tool(
                    "orch_start",
                    json!({
                        "task_id": tasks["Eof"],
                        "agent": "acp:fake-eof",
                        "isolation": "worktree"
                    }),
                ),
            ]),
            MockStep::Text("started both".to_string()),
        ],
    );
    prompt_and_maybe_allow(&mut host, &coord, "start both", true, "allow_once");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(90), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 2
                && dispatches
                    .iter()
                    .all(|dispatch| dispatch["state"] == "failed")
        })
    });
    let by_title = |title: &str| -> Value {
        let task_id = &tasks[title];
        detail["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|dispatch| dispatch["task_id"] == task_id.as_str())
            .cloned()
            .expect("dispatch")
    };
    let exit = by_title("Exit");
    assert_eq!(exit["worker"]["state"], "failed", "{exit}");
    let exit_summary = exit["summary"].as_str().unwrap_or("");
    assert!(
        exit_summary.contains("ended turn without done")
            && exit_summary.contains("fake-acp running"),
        "{exit_summary}"
    );
    let eof = by_title("Eof");
    assert_eq!(eof["worker"]["state"], "failed", "{eof}");
    let eof_summary = eof["summary"].as_str().unwrap_or("");
    assert!(
        eof_summary.contains("exited without done") && eof_summary.contains("fake-acp stderr boom"),
        "{eof_summary}"
    );
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    assert_eq!(detail["tasks"][1]["state"], "ready", "{detail}");
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let done_count = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .count();
    assert_eq!(done_count, 2, "{messages}");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-5: stop terminates the ACP process and settles `stopped`
// ---------------------------------------------------------------------------

#[test]
fn f13_5_stop_terminates_process_and_settles_stopped() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("stall.log");
    let pid_file = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "stall",
        "none",
        &log,
        &pid_file,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP stop");
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    assert!(
        wait_until(Duration::from_secs(30), || pid_file.exists()),
        "fixture did not reach session/prompt"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    assert!(process_alive(&pid), "fixture process {pid} not alive");
    let stopped = host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": dispatch_id, "request_id": "stop-acp-1" }),
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    assert_eq!(
        stopped["result"]["dispatch"]["state"], "failed",
        "{stopped}"
    );
    assert_eq!(
        stopped["result"]["dispatch"]["worker"]["state"], "stopped",
        "{stopped}"
    );
    assert!(
        wait_until(Duration::from_secs(10), || !process_alive(&pid)),
        "ACP process {pid} still alive after stop"
    );
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(detail["result"]["tasks"][0]["state"], "ready");
    let after = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": dispatch_id }),
    );
    assert!(
        matches!(error_code(&after), "stale_dispatch" | "policy_denied"),
        "{after}"
    );
    let target = profile
        .root()
        .join("orchestration")
        .join("targets")
        .join(&dispatch_id);
    assert!(!target.exists(), "target dir must be cleaned after stop");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-6: launch failures -> dispatch failed + worker_done mail with clear reason
// ---------------------------------------------------------------------------

#[test]
fn f13_6_launch_failures_are_clear_and_reported_to_coordinator() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("auth.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let cfg_auth = fake_agent_config(
        fixture_dir.path(),
        "fake-auth",
        "auth_required",
        "none",
        &log,
        &pid,
        &state,
    );
    let cfg_missing = AcpAgentConfig {
        name: "fake-missing".to_string(),
        command: fixture_dir
            .path()
            .join("does-not-exist.exe")
            .to_string_lossy()
            .into_owned(),
        args: Vec::new(),
        id: Some("fake-missing".to_string()),
        env: Vec::new(),
        install_method: Some(AcpInstallMethod::Binary),
        resolved_command: None,
        source: AcpAgentSource::User,
        declaration_pin: None,
    };
    let cfg_unprobed = fake_agent_config(
        fixture_dir.path(),
        "fake-unprobed",
        "done",
        "none",
        &fixture_dir.path().join("unprobed.log"),
        &pid,
        &state,
    );
    write_settings(
        &profile,
        vec![cfg_auth, cfg_missing, cfg_unprobed],
        true,
        None,
    );
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-auth");
    // fake-missing: probe fails (not installed), so it is never probed.
    let missing_probe = host.request("acp/agents/probe", json!({ "agent_id": "fake-missing" }));
    assert_eq!(
        missing_probe["result"]["reachable"], false,
        "{missing_probe}"
    );
    // fake-unprobed is intentionally not probed.
    let (run_id, _task_id) = plan_one(&mut host, &coord, &mock_coord, "Launch failures");
    // We need three separate tasks; add two more.
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({ "tasks": [
                    { "key": "b", "title": "Auth", "spec": "Auth fails." },
                    { "key": "c", "title": "Unprobed", "spec": "Not probed." }
                ] }),
            )]),
            MockStep::Text("planned more".to_string()),
        ],
    );
    host.prompt(&coord, "plan more");
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let tasks: HashMap<String, String> = detail["result"]["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["title"].as_str().unwrap().to_string(),
                task["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    // Start all three; first external use asks once.
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![
                tool(
                    "orch_start",
                    json!({ "task_id": tasks["Launch failures"], "agent": "acp:fake-missing", "isolation": "worktree" }),
                ),
                tool(
                    "orch_start",
                    json!({ "task_id": tasks["Auth"], "agent": "acp:fake-auth", "isolation": "worktree" }),
                ),
                tool(
                    "orch_start",
                    json!({ "task_id": tasks["Unprobed"], "agent": "acp:fake-unprobed", "isolation": "worktree" }),
                ),
            ]),
            MockStep::Text("started three".to_string()),
        ],
    );
    prompt_and_maybe_allow(&mut host, &coord, "start three", true, "allow_once");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(90), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 3
                && dispatches
                    .iter()
                    .all(|dispatch| dispatch["state"] == "failed")
        })
    });
    let summary_for = |title: &str| -> String {
        let task_id = &tasks[title];
        detail["dispatches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|dispatch| dispatch["task_id"] == task_id.as_str())
            .and_then(|dispatch| dispatch["summary"].as_str())
            .unwrap_or("")
            .to_string()
    };
    let missing = summary_for("Launch failures");
    assert!(missing.contains("chưa được cài đặt"), "{missing}");
    let auth = summary_for("Auth");
    assert!(
        auth.contains("chưa đăng nhập") && auth.contains("authentication required"),
        "{auth}"
    );
    let unprobed = summary_for("Unprobed");
    assert!(unprobed.contains("chưa được probe"), "{unprobed}");
    let auth_log = wait_log_contains(&log, &["NEW cwd="], Duration::from_secs(10));
    assert!(auth_log.contains("INIT"), "{auth_log}");
    assert!(!auth_log.contains("AUTHENTICATE"), "{auth_log}");
    // Coordinator was woken for the three failed workers.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 6),
        "coordinator was not woken for launch failures: {}",
        mock_coord.requests().len()
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let done_count = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .count();
    assert_eq!(done_count, 3, "{messages}");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-7: host kill (Job kill-on-close) -> restart start_unknown -> abandon -> retry
// ---------------------------------------------------------------------------

#[test]
fn f13_7_restart_marks_unknown_kills_process_and_retry_succeeds() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("stall_once.log");
    let pid_file = fixture_dir.path().join("fake.pid");
    let state_file = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "stall_once",
        "none",
        &log,
        &pid_file,
        &state_file,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP restart");
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let old_dispatch = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    assert!(
        wait_until(Duration::from_secs(30), || pid_file.exists()),
        "fixture did not stall"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    assert!(process_alive(&pid), "fixture process {pid} not alive");
    // Hard kill the host: the Job Object kill-on-close must kill the ACP process.
    host.kill();
    drop(host);
    assert!(
        wait_until(Duration::from_secs(10), || !process_alive(&pid)),
        "ACP process {pid} survived host death (Job kill-on-close failed)"
    );
    // Restart on the same profile: reconcile marks start_unknown + status mail.
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_mock_credentials(&mut host);
    script_from(
        &mock_coord,
        vec![MockStep::Text("noted unknown".to_string())],
    );
    assert!(
        wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 5),
        "coordinator was not woken after restart: {}",
        mock_coord.requests().len()
    );
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(30), |detail| {
        detail["dispatches"][0]["worker"]["state"] == "start_unknown"
    });
    assert_eq!(detail["dispatches"][0]["state"], "dispatched", "{detail}");
    let debug = host.request(
        "debug/orch_worker_token",
        json!({ "dispatch_id": old_dispatch }),
    );
    assert!(
        debug.get("error").is_some(),
        "token must be revoked: {debug}"
    );
    let abandon = host.request(
        "orch/worker.abandon",
        json!({ "dispatch_id": old_dispatch, "request_id": "abandon-acp-1" }),
    );
    assert!(abandon.get("error").is_none(), "{abandon}");
    assert_eq!(abandon["result"]["dispatch"]["state"], "failed");
    assert_eq!(
        abandon["result"]["dispatch"]["worker"]["state"],
        "abandoned"
    );
    // Retry: the fixture sees the state file and completes this time.
    let retried = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": old_dispatch, "request_id": "retry-acp-1" }),
    );
    assert!(retried.get("error").is_none(), "{retried}");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 2 && dispatches[1]["state"] == "completed"
        })
    });
    assert_eq!(
        detail["dispatches"][1]["worker"]["state"], "succeeded",
        "{detail}"
    );
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert_eq!(
        detail["dispatches"][1]["retry_of"],
        old_dispatch.as_str(),
        "{detail}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-8: PH10 wall-clock timeout while stalled -> failed + process killed
// ---------------------------------------------------------------------------

#[test]
fn f13_8_timeout_fails_worker_and_kills_process() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("stall.log");
    let pid_file = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "stall",
        "none",
        &log,
        &pid_file,
        &state,
    );
    write_settings(&profile, vec![config], true, Some(10));
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP timeout");
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
            && detail["dispatches"][0]["worker"]["state"] == "ready"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    assert!(
        wait_until(Duration::from_secs(30), || pid_file.exists()),
        "fixture did not stall"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(30), |detail| {
        detail["dispatches"][0]["state"] == "failed"
    });
    let summary = detail["dispatches"][0]["summary"].as_str().unwrap_or("");
    assert!(
        summary.contains("timeout: per-run timeout 10s exceeded"),
        "{summary}"
    );
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "failed",
        "{detail}"
    );
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    assert!(
        wait_until(Duration::from_secs(10), || !process_alive(&pid)),
        "ACP process {pid} still alive after timeout"
    );
    let target = profile
        .root()
        .join("orchestration")
        .join("targets")
        .join(&dispatch_id);
    assert!(!target.exists(), "target dir must be cleaned after timeout");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-9: coordinator policy (first-use ask / deny) + external_workers_enabled
// ---------------------------------------------------------------------------

#[test]
fn f13_9_external_start_policy_and_external_workers_flag() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("policy.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "done",
        "none",
        &log,
        &pid,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP policy");
    // First external start denied by the user: no dispatch is created and the
    // claim is released so the next start asks again.
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "deny",
    );
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(
        detail["result"]["dispatches"].as_array().map(Vec::len),
        Some(0),
        "{detail}"
    );
    // Second start asks again (claim released) and is allowed -> completes.
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 1 && dispatches[0]["state"] == "completed"
        })
    });
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    // Let the coordinator wake turn for worker_done finish before prompting.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken by worker_done: {}",
        mock_coord.requests().len()
    );
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));

    // external_workers_enabled=false -> orch_start rejects external agents
    // with a clear policy error and creates no dispatch.
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"]["external_workers_enabled"] = json!(false);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({ "task_id": task_id, "agent": "acp:fake-acp", "isolation": "worktree" }),
            )]),
            MockStep::Text("done".to_string()),
        ],
    );
    // First use was already allowed in this session, so no permission prompt.
    prompt_and_maybe_allow(&mut host, &coord, "start disabled", false, "allow_once");
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(
        detail["result"]["dispatches"].as_array().map(Vec::len),
        Some(1),
        "no new dispatch when external workers are disabled: {detail}"
    );
    // The tool error is visible in the coordinator history.
    let updates = host.session_updates(&coord);
    let text = serde_json::to_string(&updates).unwrap();
    assert!(
        text.contains("external workers are disabled"),
        "missing policy error: {text}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-10: ACP delete in worktree -> PH11 approval -> coordinator allow (G7) ->
// retry with a new toolCallId -> allow_once -> done
// ---------------------------------------------------------------------------

#[test]
fn f13_10_delete_in_worktree_coordinator_approves_and_worker_retries() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("perm.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "permission_delete",
        "none",
        &log,
        &pid,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP delete");
    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({ "task_id": task_id, "agent": "acp:fake-acp", "isolation": "worktree" }),
            )]),
            MockStep::Text("started".to_string()),
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::Text("replied".to_string()),
            MockStep::Text("noted".to_string()),
        ],
    );
    prompt_and_maybe_allow(&mut host, &coord, "start", true, "allow_once");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    // The worker's permission request created a PH11 approval + approval mail.
    assert!(
        wait_until(Duration::from_secs(30), || {
            let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
            messages["result"]["messages"]
                .as_array()
                .is_some_and(|list| list.iter().any(|m| m["kind"] == "approval"))
        }),
        "approval mail not created"
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let approval = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "approval")
        .expect("approval mail")
        .clone();
    assert_eq!(approval["from"], "system", "{approval}");
    assert_eq!(approval["dispatch_id"], dispatch_id.as_str(), "{approval}");
    assert_eq!(approval["to"], format!("run:{run_id}"), "{approval}");
    let approval_id = approval["id"].as_str().unwrap().to_string();
    let inbox = host.request("approvals/list", json!({}));
    let entries = inbox["result"]["approvals"].as_array().expect("approvals");
    assert_eq!(entries.len(), 1, "{inbox}");
    assert_eq!(entries[0]["dispatch_id"], dispatch_id.as_str(), "{inbox}");
    assert_eq!(entries[0]["category"], "delete", "{inbox}");
    assert_eq!(
        host.request(
            "debug/set_test_safety_verdict",
            json!({ "verdict": "allow" })
        )["error"],
        Value::Null
    );
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken by the approval mail: {}",
        mock_coord.requests().len()
    );
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": approval_id, "body": "ok xóa", "decision": "allow" }),
    )]);
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "completed"
    });
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "succeeded",
        "{detail}"
    );
    let log_text = wait_log_contains(
        &log,
        &["PERM 1 cancelled", "PERM 2 selected:allow", "MCP_CALL done"],
        Duration::from_secs(10),
    );
    assert!(log_text.contains("PERM 1 cancelled"), "{log_text}");
    assert!(log_text.contains("PERM 2 selected:allow"), "{log_text}");
    assert!(log_text.contains("MCP_CALL done"), "{log_text}");
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let list = messages["result"]["messages"].as_array().unwrap();
    let answer = list
        .iter()
        .find(|m| m["kind"] == "answer" && m["thread_id"] == approval["id"])
        .expect("answer mail");
    assert_eq!(answer["from"], "coordinator", "{answer}");
    assert_eq!(answer["to"], format!("dispatch:{dispatch_id}"), "{answer}");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-11: ACP execute is human-only; coordinator allow is policy_denied and a
// human `approvals/decide` resolves it; the worker retries and finishes.
// ---------------------------------------------------------------------------

#[test]
fn f13_11_execute_is_human_only_and_human_approval_resumes_worker() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("exec.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "permission_execute",
        "none",
        &log,
        &pid,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP execute");
    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        &mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({ "task_id": task_id, "agent": "acp:fake-acp", "isolation": "worktree" }),
            )]),
            MockStep::Text("started".to_string()),
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::Text("replied".to_string()),
            MockStep::Text("noted".to_string()),
        ],
    );
    prompt_and_maybe_allow(&mut host, &coord, "start", true, "allow_once");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
            messages["result"]["messages"]
                .as_array()
                .is_some_and(|list| list.iter().any(|m| m["kind"] == "approval"))
        }),
        "approval mail not created"
    );
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    let approval = messages["result"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "approval")
        .expect("approval mail")
        .clone();
    let approval_id = approval["id"].as_str().unwrap().to_string();
    let inbox = host.request("approvals/list", json!({}));
    let entry = inbox["result"]["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["dispatch_id"] == dispatch_id.as_str())
        .expect("inbox approval")
        .clone();
    assert_eq!(entry["category"], "external_agent", "{inbox}");
    let action_key = entry["action_key"].as_str().unwrap().to_string();
    assert_eq!(
        host.request(
            "debug/set_test_safety_verdict",
            json!({ "verdict": "allow" })
        )["error"],
        Value::Null
    );
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken: {}",
        mock_coord.requests().len()
    );
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": approval_id, "body": "cho chạy", "decision": "allow" }),
    )]);
    // Coordinator turn ends with a policy_denied tool result; approval stays.
    host.wait_for_turn_completed(&coord, Duration::from_secs(30));
    let inbox = host.request("approvals/list", json!({}));
    assert_eq!(
        inbox["result"]["approvals"].as_array().map(Vec::len),
        Some(1),
        "coordinator must not resolve a human-only approval: {inbox}"
    );
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(
        detail["result"]["dispatches"][0]["state"], "dispatched",
        "{detail}"
    );
    // Human decides through approvals/decide (dispatch_id disambiguates).
    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": run_id,
            "action_key": action_key,
            "dispatch_id": dispatch_id,
            "decision": "allow"
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    assert_eq!(decided["result"]["state"], "running", "{decided}");
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "completed"
    });
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "succeeded",
        "{detail}"
    );
    let log_text = wait_log_contains(
        &log,
        &["PERM 1 cancelled", "PERM 2 selected:allow", "MCP_CALL done"],
        Duration::from_secs(10),
    );
    assert!(log_text.contains("PERM 1 cancelled"), "{log_text}");
    assert!(log_text.contains("PERM 2 selected:allow"), "{log_text}");
    assert!(log_text.contains("MCP_CALL done"), "{log_text}");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-12: hard deny (delete .git/config) never creates an approval
// ---------------------------------------------------------------------------

#[test]
fn f13_12_hard_deny_creates_no_approval_and_rejects() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("hard.log");
    let pid = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "permission_hard_deny",
        "none",
        &log,
        &pid,
        &state,
    );
    write_settings(&profile, vec![config], true, None);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let git_config = fs::read(repo.path().join(".git").join("config")).unwrap();
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP hard deny");
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let detail = loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let detail = response["result"].clone();
        if detail["dispatches"][0]["state"] == "failed" {
            break detail;
        }
        if Instant::now() >= deadline {
            panic!(
                "hard deny did not fail: {detail}; log={}; host_log={}",
                read_log(&log),
                host_log_text(&profile)
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "failed",
        "{detail}"
    );
    let summary = detail["dispatches"][0]["summary"].as_str().unwrap_or("");
    assert!(summary.contains("ended turn without done"), "{summary}");
    let log_text = wait_log_contains(&log, &["PERM 1 selected:reject"], Duration::from_secs(10));
    assert!(log_text.contains("PERM 1 selected:reject"), "{log_text}");
    assert!(!log_text.contains("HARD_DENY_ALLOWED"), "{log_text}");
    let messages = host.request("orch/message.list", json!({ "run_id": run_id }));
    assert!(
        !messages["result"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "approval"),
        "hard deny must not create an approval mail: {messages}"
    );
    let inbox = host.request("approvals/list", json!({}));
    assert_eq!(
        inbox["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "{inbox}"
    );
    assert_eq!(
        fs::read(repo.path().join(".git").join("config")).unwrap(),
        git_config,
        ".git/config must be untouched"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-13: PH10 timeout while WaitingApproval cancels the approval and kills
// the process; a late human decision is rejected.
// ---------------------------------------------------------------------------

#[test]
fn f13_13_timeout_while_waiting_approval_cancels_approval() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock-coord".to_string(), mock_coord.port)]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("timeout_perm.log");
    let pid_file = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "permission_execute",
        "none",
        &log,
        &pid_file,
        &state,
    );
    write_settings(&profile, vec![config], true, Some(15));
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut host, "fake-acp");
    let (run_id, task_id) = plan_one(&mut host, &coord, &mock_coord, "ACP approval timeout");
    start_external(
        &mut host,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(60), |detail| {
        detail["dispatches"][0]["state"] == "dispatched"
    });
    let dispatch_id = detail["dispatches"][0]["id"].as_str().unwrap().to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            let inbox = host.request("approvals/list", json!({}));
            inbox["result"]["approvals"].as_array().is_some_and(|list| {
                list.iter()
                    .any(|entry| entry["dispatch_id"] == dispatch_id.as_str())
            })
        }),
        "approval entry not created"
    );
    let inbox = host.request("approvals/list", json!({}));
    let entry = inbox["result"]["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["dispatch_id"] == dispatch_id.as_str())
        .unwrap()
        .clone();
    let action_key = entry["action_key"].as_str().unwrap().to_string();
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(30), |detail| {
        detail["dispatches"][0]["state"] == "failed"
    });
    let summary = detail["dispatches"][0]["summary"].as_str().unwrap_or("");
    assert!(
        summary.contains("timeout: per-run timeout 15s exceeded"),
        "{summary}"
    );
    let inbox = host.request("approvals/list", json!({}));
    assert_eq!(
        inbox["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "approval must be cancelled on timeout: {inbox}"
    );
    let late = host.request(
        "approvals/decide",
        json!({
            "run_id": run_id,
            "action_key": action_key,
            "dispatch_id": dispatch_id,
            "decision": "allow"
        }),
    );
    assert!(
        late.get("error").is_some(),
        "late decision must fail: {late}"
    );
    assert_eq!(error_code(&late), "answer_conflict", "{late}");
    if pid_file.exists() {
        let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
        assert!(
            wait_until(Duration::from_secs(10), || !process_alive(&pid)),
            "ACP process {pid} still alive after approval timeout"
        );
    }
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F13-14/15: PH22 company external workers (`acp:<id>` from EmployeeHarness)
// receive the company context pack (SOUL/MEMORY) in the ACP preamble even
// when `orchestration.enabled=false` (company core runs on
// `orchestration_runtime_enabled()`), and both MCP `done` and a clean turn
// end go through the company review gate without merging the worktree.
// ---------------------------------------------------------------------------

fn write_company_settings(profile: &ProfileFixture, agents: Vec<AcpAgentConfig>) {
    let mut settings: HostSettings = windagent_runtime_host::base::settings::default_settings();
    settings.host_permission_mode = Some(HostPermissionMode::Ask);
    settings.acp_agents = agents;
    settings.background = Some(BackgroundSettings::default());
    settings.budgets = vec![Budget {
        id: "bg".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Month,
        limit_usd: "100".to_string(),
    }];
    // PH22: company core must work with the global orchestration flag off.
    settings.orchestration = Some(OrchestrationSettings {
        enabled: false,
        min_free_disk_gb: SafeU64::new(0),
        ..OrchestrationSettings::default()
    });
    settings.company = Some(CompanySettings {
        enabled: true,
        orchestration_core: true,
        require_background_budget: true,
        review_rounds_before_escalation: SafeU64::new(2),
        require_independent_reviewer: true,
        ..CompanySettings::default()
    });
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn seed_company_org(host: &mut HostProcess) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        let res = host.request(
            "company/org/upsert",
            json!({ "department": { "id": id, "name": name, "path": id, "enabled": true } }),
        );
        assert!(res.get("error").is_none(), "{res}");
    }
    let employees = [
        (
            "ceo",
            "CEO",
            "Chief Executive",
            "exec",
            None,
            "ceo",
            "mock-ceo",
            json!({ "type": "native" }),
            Vec::<&str>::new(),
        ),
        (
            "eng-1",
            "Eng One",
            "Engineer",
            "eng",
            Some("ceo"),
            "engineer",
            "mock-eng",
            json!({ "type": "acp", "agent_id": "fake-acp" }),
            vec!["fake-acp"],
        ),
        (
            "reviewer",
            "Reviewer",
            "Independent Reviewer",
            "qa",
            Some("ceo"),
            "reviewer",
            "mock-reviewer",
            json!({ "type": "native" }),
            Vec::<&str>::new(),
        ),
    ];
    for (id, name, title, dept, reports_to, role, provider, harness, acp_agents) in employees {
        let mut employee = json!({
            "id": id,
            "name": name,
            "title": title,
            "department_id": dept,
            "role_template": role,
            "harness": harness,
            "model_policy": { "free_first": true, "default_model": { "provider_id": provider, "model_id": provider }, "light": [{ "provider_id": provider, "model_id": provider }], "standard": [{ "provider_id": provider, "model_id": provider }], "strong": [{ "provider_id": provider, "model_id": provider }] },
            "skills": [],
            "mcp_servers": [],
            "acp_agents": acp_agents,
            "connector_accounts": [],
            "execution": "host",
            "max_parallel_runs": 1,
            "autonomy": "auto_inside_policy",
            "enabled": true,
            "created_ms": 1,
            "updated_ms": 1
        });
        if let Some(manager) = reports_to {
            employee["reports_to"] = json!(manager);
        }
        let res = host.request("company/employee/upsert", json!({ "employee": employee }));
        assert!(res.get("error").is_none(), "{res}");
    }
}

fn company_tasks(host: &mut HostProcess) -> Vec<Value> {
    let res = host.request("company/task/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["tasks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn company_schedule_for(host: &mut HostProcess, employee_id: &str) -> String {
    let res = host.request("schedule/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["schedules"]
        .as_array()
        .expect("schedules")
        .iter()
        .find(|schedule| schedule["employee_id"] == employee_id)
        .and_then(|schedule| schedule["id"].as_str())
        .unwrap_or_else(|| panic!("schedule for {employee_id} not found: {res}"))
        .to_string()
}

fn wait_for_value<T>(label: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Starts the company goal and drives the CEO plan until the work task "Build
/// it" is ready and assigned to eng-1 (external ACP fake-acp).
fn start_company_work(
    host: &mut HostProcess,
    ceo_calls: &Arc<Mutex<Option<Vec<ToolCallSpec>>>>,
) -> String {
    let started = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    assert!(started.get("error").is_none(), "{started}");
    let goal_id = started["result"]["goal_id"]
        .as_str()
        .expect("goal id")
        .to_string();
    let plan = json!({
        "goal_id": goal_id,
        "tasks": [{
            "key": "t1",
            "title": "Build it",
            "department": "eng",
            "brief": "do it",
            "acceptance": ["works"],
            "depends_on": []
        }]
    });
    let body = format!("```json\n{plan}\n```");
    *ceo_calls.lock().unwrap() = Some(vec![tool(
        "write_plan",
        json!({ "title": "Plan", "body": body }),
    )]);
    let work = wait_for_value("ceo plan work task", Duration::from_secs(60), || {
        let tasks = company_tasks(host);
        tasks
            .iter()
            .find(|task| task["title"] == "Build it" && task["state"] == "ready")
            .cloned()
    });
    assert_eq!(work["kind"], "work");
    assert_eq!(work["assignee"], "eng-1");
    work["id"].as_str().unwrap().to_string()
}

fn seed_company_docs(host: &mut HostProcess) {
    for (kind, content) in [
        ("soul", "SOUL-MARKER: follow the company rules\n"),
        ("memory", "MEMORY-MARKER: always verify\n"),
    ] {
        let res = host.request(
            "company/employee/doc/update",
            json!({ "employee_id": "eng-1", "kind": kind, "content": content }),
        );
        assert!(res.get("error").is_none(), "{res}");
    }
}

#[test]
fn f13_14_company_acp_worker_gets_context_pack_and_done_goes_through_review() {
    let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    let ceo_mock = MockProvider::start(vec![
        MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
        MockStep::Text("plan written".to_string()),
    ]);
    let eng_mock = MockProvider::start(vec![]);
    let review_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "submit_review",
            json!({
                "verdict": "approved",
                "criteria": [{ "criterion": "works", "met": true, "evidence": "from-fake-acp.txt" }],
                "blocking": [],
                "non_blocking": []
            }),
        )]),
        MockStep::Text("review done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("company_done.log");
    let pid_file = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "done",
        "none",
        &log,
        &pid_file,
        &state,
    );
    write_company_settings(&profile, vec![config]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let stderr_path = std::env::temp_dir().join("ph13-company-host-stderr.log");
    let mut host = HostProcess::spawn_with_env_and_stderr(&profile, true, &[], Some(&stderr_path));
    host.initialize();
    for provider in ["mock-ceo", "mock-eng", "mock-reviewer"] {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
    }
    let _workspace_id = host.open_workspace(repo.path());
    seed_company_org(&mut host);
    seed_company_docs(&mut host);
    probe(&mut host, "fake-acp");

    let work_id = start_company_work(&mut host, &ceo_calls);
    let eng_schedule = company_schedule_for(&mut host, "eng-1");
    let res = host.request("schedule/run_now", json!({ "schedule_id": eng_schedule }));
    assert!(res.get("error").is_none(), "{res}");

    let (work_review, review) = wait_for_value("work review task", Duration::from_secs(90), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        if work["state"] != "review" {
            return None;
        }
        let review = tasks
            .iter()
            .find(|task| task["kind"] == "review")
            .cloned()?;
        Some((work.clone(), review))
    });
    assert!(work_review["worktree_id"].is_string(), "{work_review}");
    assert_eq!(review["state"], "ready", "{review}");
    assert_eq!(review["assignee"], "reviewer", "{review}");

    // The external ACP worker received the company context pack (SOUL/MEMORY)
    // and the company task prompt inside its initial prompt.
    let log_text = wait_log_contains(
        &log,
        &[
            "PROMPT 1 ",
            "=== COMPANY CONTEXT ===",
            "## SOUL.md",
            "SOUL-MARKER: follow the company rules",
            "## MEMORY.md",
            "MEMORY-MARKER: always verify",
            "=== COMPANY TASK ===",
            "MCP_CALL done",
        ],
        Duration::from_secs(30),
    );
    assert!(
        log_text.lines().any(|line| line.starts_with("PROMPT 1 ")
            && line.contains("SOUL-MARKER")
            && line.contains("MEMORY-MARKER")),
        "context pack must be in the ACP prompt: {log_text}"
    );
    // The worktree is not merged before the review approves.
    assert!(!repo.path().join("from-fake-acp.txt").exists());

    let run_id = single_run_id(&mut host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatch = detail["result"]["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker"]["agent"] == "acp:fake-acp")
        .unwrap_or_else(|| panic!("external dispatch missing: {detail}"));
    assert_eq!(dispatch["state"], "completed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "succeeded", "{detail}");

    // Approve in review -> merge + done.
    let review_id = review["id"].as_str().unwrap().to_string();
    let reviewer_schedule = company_schedule_for(&mut host, "reviewer");
    let res = host.request(
        "schedule/run_now",
        json!({ "schedule_id": reviewer_schedule }),
    );
    assert!(res.get("error").is_none(), "{res}");
    wait_for_value("review done", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        let review = tasks.iter().find(|task| task["id"] == review_id.as_str())?;
        (work["state"] == "done" && review["state"] == "done").then_some(())
    });
    assert_eq!(
        fs::read_to_string(repo.path().join("from-fake-acp.txt")).expect("merged file"),
        "from acp\r\n"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f13_15_company_acp_clean_turn_end_counts_as_success() {
    let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    let ceo_mock = MockProvider::start(vec![
        MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
        MockStep::Text("plan written".to_string()),
    ]);
    let eng_mock = MockProvider::start(vec![]);
    let review_mock = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    let fixture_dir = tempfile::tempdir().expect("fixture dir");
    let log = fixture_dir.path().join("company_clean.log");
    let pid_file = fixture_dir.path().join("fake.pid");
    let state = fixture_dir.path().join("fake.state");
    let config = fake_agent_config(
        fixture_dir.path(),
        "fake-acp",
        "clean_end",
        "none",
        &log,
        &pid_file,
        &state,
    );
    write_company_settings(&profile, vec![config]);
    let repo = git_repo(&[("README.md", "base\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    for provider in ["mock-ceo", "mock-eng", "mock-reviewer"] {
        let res = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(res.get("error").is_none(), "{provider}: {res}");
    }
    let _workspace_id = host.open_workspace(repo.path());
    seed_company_org(&mut host);
    seed_company_docs(&mut host);
    probe(&mut host, "fake-acp");

    let work_id = start_company_work(&mut host, &ceo_calls);
    let eng_schedule = company_schedule_for(&mut host, "eng-1");
    let res = host.request("schedule/run_now", json!({ "schedule_id": eng_schedule }));
    assert!(res.get("error").is_none(), "{res}");

    // Clean turn end without MCP done: PH22 contract counts it as success,
    // so the company flow opens the review gate.
    let work_review = wait_for_value("work review task", Duration::from_secs(90), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        (work["state"] == "review").then(|| work.clone())
    });
    assert!(work_review["worktree_id"].is_string(), "{work_review}");
    let log_text = wait_log_contains(
        &log,
        &["PROMPT 1 ", "SOUL-MARKER", "MEMORY-MARKER", "CLEAN_END"],
        Duration::from_secs(30),
    );
    assert!(
        log_text.contains("=== COMPANY CONTEXT ===") && log_text.contains("=== COMPANY TASK ==="),
        "{log_text}"
    );
    let run_id = single_run_id(&mut host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatch = detail["result"]["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker"]["agent"] == "acp:fake-acp")
        .unwrap_or_else(|| panic!("external dispatch missing: {detail}"));
    assert_eq!(dispatch["state"], "completed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "succeeded", "{detail}");
    let summary = dispatch["summary"].as_str().unwrap_or("");
    assert!(summary.contains("turn completed"), "{summary}");
    assert_eq!(host.shutdown().code(), Some(0));
}

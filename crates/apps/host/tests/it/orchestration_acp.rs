//! PH13: external ACP workers (`codex`, `claude_code`, `acp:<name>`) through
//! the real host binary with a PowerShell fake ACP agent (no real agent, no
//! network, no window). The fixture answers ACP stdio and calls the real
//! `windagent-orch` MCP child (`windagent-runtime-host --mcp-orch`).

use crate::common;

use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool, wait_until};
use rusqlite::OptionalExtension as _;
use serde_json::{Value, json};
use windagent_company_api::CompanySettings;
use windagent_disk::ProfileRoot;
use windagent_extension_api::{AcpAgentConfig, AcpAgentSource, AcpInstallMethod};
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_orchestration_api::{OrchDispatchState, OrchWorkerState};
use windagent_runtime_host::work::WorkStore;
use windagent_setting_api::{
    BackgroundSettings, HostPermissionMode, HostSettings, OrchestrationSettings,
};
use windagent_testkit::git_repo;
use windagent_testkit::wait_for_value;
use windagent_types::{OrchDispatchId, OrchTaskId, SafeU64};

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

fn open_work_store(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open work store")
}

fn worker_token_revoked(profile: &ProfileFixture, dispatch_id: &str) -> bool {
    let store = open_work_store(profile);
    let revoked: Option<Option<i64>> = store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT revoked_ms FROM orch_worker_tokens WHERE dispatch_id=?1",
                    rusqlite::params![dispatch_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
        .expect("query orch_worker_tokens");
    matches!(revoked, Some(Some(_)))
}

fn token_from_fixture_log(log: &Path) -> String {
    wait_log_contains(
        log,
        &["NEW cwd=", "WINDAGENT_ORCH_TOKEN"],
        Duration::from_secs(10),
    );
    let (_, token) = bridge_logins(log).swap_remove(0);
    token
}

/// The bridge address and the token given to each start of the fixture.
fn bridge_logins(log: &Path) -> Vec<(String, String)> {
    read_log(log)
        .lines()
        .filter(|line| line.starts_with("NEW cwd="))
        .filter_map(|line| line.split_once(" mcp="))
        .map(|(_, mcp)| {
            let mcp: Value = serde_json::from_str(mcp).expect("parse mcp json");
            let value = |name: &str| {
                mcp["env"]
                    .as_array()
                    .expect("mcp env array")
                    .iter()
                    .find(|entry| entry["name"] == name)
                    .and_then(|entry| entry["value"].as_str())
                    .unwrap_or_else(|| panic!("{name} in {mcp}"))
                    .to_string()
            };
            (value("WINDAGENT_ORCH_URL"), value("WINDAGENT_ORCH_TOKEN"))
        })
        .collect()
}

/// What the worker bridge at `endpoint` answers to a note sent with `token`.
fn note_status(endpoint: &str, token: &str) -> u16 {
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("http client")
                .post(format!("{endpoint}/v1/worker/call"))
                .bearer_auth(token)
                .json(&json!({
                    "tool": "note",
                    "call_id": "0123456789abcdef0123456789abcdef:1",
                    "arguments": { "note": "late" }
                }))
                .send()
                .await
                .expect("bridge request")
                .status()
                .as_u16()
        })
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (Client, String, String) {
    setup(Client::open(profile).0, workspace)
}

fn setup(mut client: Client, workspace: &Path) -> (Client, String, String) {
    let workspace_id = client.open_workspace(workspace);
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    client.subscribe(&[&format!("session:{session_id}"), "approval"]);
    (client, session_id, workspace_id)
}

fn prompt_and_wait(client: &mut Client, coord: &str, text: &str) {
    let turn_id = client.prompt(coord, text);
    client.wait_for_turn_end(coord, &turn_id, Duration::from_secs(30));
}

fn all_workers(detail: &Value) -> Vec<&Value> {
    detail["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|task| task["workers"].as_array().into_iter().flatten())
        .collect()
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn single_run_id(client: &mut Client) -> String {
    let runs = client.call("orchestration.run.list", json!({}));
    let runs = runs["items"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["run_id"].as_str().expect("run id").to_string()
}

fn plan_one(
    client: &mut Client,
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
    prompt_and_wait(client, coord, "plan");
    let run_id = single_run_id(client);
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let task_id = detail["tasks"][0]["task_id"]
        .as_str()
        .expect("task id")
        .to_string();
    (run_id, task_id)
}

fn wait_for_run(
    client: &mut Client,
    run_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let result = client.call("orchestration.run.get", json!({ "run_id": run_id }));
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
    client: &mut Client,
    coord: &str,
    text: &str,
    expect_permission: bool,
    decision: &str,
) {
    let turn_id = client.prompt(coord, text);
    let session_topic = format!("session:{coord}");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut answered = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let message = client
            .host
            .wait_for(remaining, |message| {
                if message.get("method").and_then(Value::as_str) != Some("event") {
                    return false;
                }
                let topic = message["params"]["topic"].as_str().unwrap_or("");
                let kind = message["params"]["type"].as_str().unwrap_or("");
                let data = &message["params"]["data"];
                if topic == "approval"
                    && kind == "approval.requested"
                    && data["source"]["session_id"].as_str() == Some(coord)
                {
                    return true;
                }
                topic == session_topic
                    && kind == "turn.updated"
                    && data["turn_id"].as_str() == Some(turn_id.as_str())
                    && matches!(
                        data["state"].as_str(),
                        Some("completed" | "cancelled" | "failed" | "interrupted")
                    )
            })
            .unwrap_or_else(|| {
                panic!(
                    "turn did not complete after prompt {text:?}; events={:?}",
                    client.topic_events(&session_topic)
                )
            });
        let kind = message["params"]["type"].as_str().unwrap_or("");
        let data = &message["params"]["data"];
        if kind == "approval.requested" {
            assert!(expect_permission, "unexpected approval request: {data}");
            assert_eq!(data["category"], "external_agent", "{data}");
            let v4_decision = match decision {
                "allow_once" | "allow" => "allow",
                "deny" => "deny",
                other => panic!("unexpected decision {other}"),
            };
            client.call(
                "approval.decide",
                json!({
                    "approval_id": data["approval_id"],
                    "decision": v4_decision,
                }),
            );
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
    client: &mut Client,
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
    prompt_and_maybe_allow(client, coord, "start", expect_permission, decision);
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

fn probe(client: &mut Client, agent_id: &str) {
    let result = client.call("agent.external.probe", json!({ "agent_id": agent_id }));
    assert_eq!(
        result["reachable"], true,
        "probe {agent_id} failed: {result}"
    );
}

// ---------------------------------------------------------------------------
// F13-1: done via MCP -> merge worktree, ChangeSet, coordinator wake, token
// ---------------------------------------------------------------------------

#[test]
fn f13_1_acp_worker_done_via_mcp_merges_worktree_and_wakes_coordinator() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP task");
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| matches!(w["state"].as_str(), Some("running" | "succeeded")))
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();

    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "succeeded")
    });
    let worker = all_workers(&detail)[0];
    assert_eq!(worker["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    let files: Vec<&str> = worker["files"]
        .as_array()
        .expect("files")
        .iter()
        .filter_map(|file| file["path"].as_str())
        .collect();
    assert_eq!(files, vec!["from-fake-acp.txt"], "{detail}");
    assert_eq!(
        fs::read_to_string(repo.path().join("from-fake-acp.txt"))
            .unwrap()
            .trim(),
        "from acp"
    );
    {
        let store = open_work_store(&profile);
        let stored_dispatch = store
            .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
            .expect("dispatch")
            .expect("dispatch row");
        assert!(
            stored_dispatch.changeset_id.is_some(),
            "worktree ChangeSet missing: {stored_dispatch:?}"
        );
        // Task note from MCP `note`.
        let stored_task = store
            .get_orch_task(&OrchTaskId::from(task_id.as_str()))
            .expect("task")
            .expect("task row");
        assert_eq!(stored_task.note.as_deref(), Some("dang chay"));
    }

    // Coordinator woken by worker_done.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken: {}",
        mock_coord.requests().len()
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let list = messages["items"].as_array().expect("messages");
    let done = list
        .iter()
        .find(|message| message["kind"] == "worker_done")
        .expect("worker_done mail");
    assert_eq!(done["from"], "agent:acp:fake-acp", "{done}");
    assert_eq!(done["worker_id"], dispatch_id.as_str(), "{done}");

    // Fixture saw the MCP launch config, used only ask/note/done, never
    // authenticated, and built into the host-owned target dir.
    let log_text = wait_log_contains(
        &log,
        &["MCP_CALL done", "MODE build", "ENV_TARGET"],
        Duration::from_secs(10),
    );
    let token = token_from_fixture_log(&log);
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
    let list = client.call("change.list", json!({ "workspace_id": workspace_id }));
    let changesets = list["items"].as_array().expect("changesets");
    assert_eq!(changesets.len(), 1, "{list}");

    // Token revoked, never in run.get or host log.
    assert!(
        worker_token_revoked(&profile, &dispatch_id),
        "token for {dispatch_id} was not revoked"
    );
    let run_json = serde_json::to_string(&detail).unwrap();
    assert!(!run_json.contains(&token));
    let host_log = host_log_text(&profile);
    assert!(!host_log.contains(&token), "token leaked into host log");
    client.close();
}

// ---------------------------------------------------------------------------
// F13-2: model/effort config options + unsupported option log
// ---------------------------------------------------------------------------

#[test]
fn f13_2_model_and_effort_apply_only_when_advertised() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-opt");
    probe(&mut client, "fake-none");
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
    prompt_and_wait(&mut client, &coord, "plan");
    let run_id = single_run_id(&mut client);
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let tasks: HashMap<String, String> = detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["title"].as_str().unwrap().to_string(),
                task["task_id"].as_str().unwrap().to_string(),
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
    prompt_and_maybe_allow(&mut client, &coord, "start both", true, "allow_once");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(90), |detail| {
        let list = all_workers(detail);
        list.len() == 2 && list.iter().all(|worker| worker["state"] == "succeeded")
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
    client.close();
}

// ---------------------------------------------------------------------------
// F13-3: ask -> WaitingAnswer -> coordinator answer -> done
// ---------------------------------------------------------------------------

#[test]
fn f13_3_ask_then_answer_wakes_worker_and_finishes() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP ask");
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
    prompt_and_maybe_allow(&mut client, &coord, "start", true, "allow_once");
    // The worker asks and ends its turn: WaitingAnswer wakes the coordinator.
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| matches!(w["state"].as_str(), Some("starting" | "running")))
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator not woken by ACP question: {}",
        mock_coord.requests().len()
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let question = messages["items"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|message| message["kind"] == "question")
        .expect("question mail")
        .clone();
    assert_eq!(question["from"], "agent:acp:fake-acp", "{question}");
    assert_eq!(question["worker_id"], dispatch_id.as_str(), "{question}");
    let question_id = question["message_id"].as_str().unwrap().to_string();
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "A" }),
    )]);
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "succeeded")
    });
    assert_eq!(all_workers(&detail)[0]["state"], "succeeded");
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
    client.close();
}

// ---------------------------------------------------------------------------
// F13-4: exit without done / EOF without done -> failed + last message
// ---------------------------------------------------------------------------

#[test]
fn f13_4_exit_or_eof_without_done_fails_with_last_message() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-exit");
    probe(&mut client, "fake-eof");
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
    prompt_and_wait(&mut client, &coord, "plan");
    let run_id = single_run_id(&mut client);
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let tasks: HashMap<String, String> = detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["title"].as_str().unwrap().to_string(),
                task["task_id"].as_str().unwrap().to_string(),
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
    prompt_and_maybe_allow(&mut client, &coord, "start both", true, "allow_once");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(90), |detail| {
        let list = all_workers(detail);
        list.len() == 2 && list.iter().all(|worker| worker["state"] == "failed")
    });
    let summary_for = |title: &str| -> String {
        let task_id = &tasks[title];
        let worker_id = all_workers(&detail)
            .into_iter()
            .find(|worker| worker["task_id"] == task_id.as_str())
            .and_then(|worker| worker["worker_id"].as_str())
            .expect("worker id");
        open_work_store(&profile)
            .get_orch_dispatch(&OrchDispatchId::from(worker_id))
            .expect("dispatch")
            .expect("dispatch row")
            .summary
            .unwrap_or_default()
    };
    let exit_summary = summary_for("Exit");
    assert!(
        exit_summary.contains("ended turn without done")
            && exit_summary.contains("fake-acp running"),
        "{exit_summary}"
    );
    let eof_summary = summary_for("Eof");
    assert!(
        eof_summary.contains("exited without done") && eof_summary.contains("fake-acp stderr boom"),
        "{eof_summary}"
    );
    assert_eq!(detail["tasks"][0]["state"], "ready", "{detail}");
    assert_eq!(detail["tasks"][1]["state"], "ready", "{detail}");
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let done_count = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .count();
    assert_eq!(done_count, 2, "{messages}");
    client.close();
}

// ---------------------------------------------------------------------------
// F13-5: stop terminates the ACP process and settles `stopped`
// ---------------------------------------------------------------------------

#[test]
fn f13_5_stop_terminates_process_and_settles_stopped() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP stop");
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "running")
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || pid_file.exists()),
        "fixture did not reach session/prompt"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    assert!(process_alive(&pid), "fixture process {pid} not alive");
    let stopped = client.reply_with_request_id(
        "orchestration.worker.stop",
        json!({ "worker_id": dispatch_id }),
        "stop-acp-1",
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    assert_eq!(stopped["result"]["state"], "stopped", "{stopped}");
    {
        let stored = open_work_store(&profile)
            .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
            .expect("dispatch")
            .expect("dispatch row");
        assert_eq!(stored.state, OrchDispatchState::Failed, "{stored:?}");
        assert_eq!(stored.worker.state, OrchWorkerState::Stopped, "{stored:?}");
    }
    assert!(
        wait_until(Duration::from_secs(10), || !process_alive(&pid)),
        "ACP process {pid} still alive after stop"
    );
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(detail["tasks"][0]["state"], "ready");
    assert!(
        worker_token_revoked(&profile, &dispatch_id),
        "token for {dispatch_id} was not revoked after stop"
    );
    let target = profile
        .root()
        .join("orchestration")
        .join("targets")
        .join(&dispatch_id);
    assert!(!target.exists(), "target dir must be cleaned after stop");
    client.close();
}

// ---------------------------------------------------------------------------
// F13-6: launch failures -> dispatch failed + worker_done mail with clear reason
// ---------------------------------------------------------------------------

#[test]
fn f13_6_launch_failures_are_clear_and_reported_to_coordinator() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-auth");
    // fake-missing: probe fails (not installed), so it is never probed.
    let missing_probe = client.call(
        "agent.external.probe",
        json!({ "agent_id": "fake-missing" }),
    );
    assert_eq!(missing_probe["reachable"], false, "{missing_probe}");
    // fake-unprobed is intentionally not probed.
    let (run_id, _task_id) = plan_one(&mut client, &coord, &mock_coord, "Launch failures");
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
    prompt_and_wait(&mut client, &coord, "plan more");
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let tasks: HashMap<String, String> = detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["title"].as_str().unwrap().to_string(),
                task["task_id"].as_str().unwrap().to_string(),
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
    prompt_and_maybe_allow(&mut client, &coord, "start three", true, "allow_once");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(90), |detail| {
        let list = all_workers(detail);
        list.len() == 3 && list.iter().all(|worker| worker["state"] == "failed")
    });
    let summary_for = |title: &str| -> String {
        let task_id = &tasks[title];
        let worker_id = all_workers(&detail)
            .into_iter()
            .find(|worker| worker["task_id"] == task_id.as_str())
            .and_then(|worker| worker["worker_id"].as_str())
            .expect("worker id");
        open_work_store(&profile)
            .get_orch_dispatch(&OrchDispatchId::from(worker_id))
            .expect("dispatch")
            .expect("dispatch row")
            .summary
            .unwrap_or_default()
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
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let done_count = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["kind"] == "worker_done")
        .count();
    assert_eq!(done_count, 3, "{messages}");
    client.close();
}

// ---------------------------------------------------------------------------
// F13-7: host kill (Job kill-on-close) -> restart start_unknown -> abandon -> retry
// ---------------------------------------------------------------------------

#[test]
fn f13_7_restart_marks_unknown_kills_process_and_retry_succeeds() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP restart");
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "running")
    });
    let old_dispatch = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || pid_file.exists()),
        "fixture did not stall"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    assert!(process_alive(&pid), "fixture process {pid} not alive");
    // Hard kill the host: the Job Object kill-on-close must kill the ACP process.
    client.host.kill();
    drop(client);
    assert!(
        wait_until(Duration::from_secs(10), || !process_alive(&pid)),
        "ACP process {pid} survived host death (Job kill-on-close failed)"
    );
    // Restart on the same profile: reconcile marks start_unknown + status mail.
    let (mut client, _) = Client::open(&profile);
    client.subscribe(&[&format!("session:{coord}")]);
    script_from(
        &mock_coord,
        vec![MockStep::Text("noted unknown".to_string())],
    );
    assert!(
        wait_until(Duration::from_secs(60), || mock_coord.requests().len() >= 5),
        "coordinator was not woken after restart: {}",
        mock_coord.requests().len()
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(30), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "uncertain")
    });
    assert_eq!(all_workers(&detail)[0]["state"], "uncertain", "{detail}");
    {
        let stored = open_work_store(&profile)
            .get_orch_dispatch(&OrchDispatchId::from(old_dispatch.as_str()))
            .expect("dispatch")
            .expect("dispatch row");
        assert_eq!(stored.state, OrchDispatchState::Dispatched, "{stored:?}");
        assert_eq!(
            stored.worker.state,
            OrchWorkerState::StartUnknown,
            "{stored:?}"
        );
    }
    assert!(
        worker_token_revoked(&profile, &old_dispatch),
        "token must be revoked after restart"
    );
    let abandon = client.reply_with_request_id(
        "orchestration.worker.abandon",
        json!({ "worker_id": old_dispatch }),
        "abandon-acp-1",
    );
    assert!(abandon.get("error").is_none(), "{abandon}");
    assert_eq!(abandon["result"]["state"], "abandoned", "{abandon}");
    // Retry: the fixture sees the state file and completes this time.
    let retried = client.reply_with_request_id(
        "orchestration.worker.retry",
        json!({ "worker_id": old_dispatch }),
        "retry-acp-1",
    );
    assert!(retried.get("error").is_none(), "{retried}");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let list = all_workers(detail);
        list.len() == 2 && list[1]["state"] == "succeeded"
    });
    let list = all_workers(&detail);
    assert_eq!(list[1]["state"], "succeeded", "{detail}");
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    let new_dispatch = list[1]["worker_id"].as_str().expect("new worker id");
    let stored_new = open_work_store(&profile)
        .get_orch_dispatch(&OrchDispatchId::from(new_dispatch))
        .expect("new dispatch")
        .expect("new dispatch row");
    assert_eq!(
        stored_new.retry_of.as_ref().map(|id| id.as_str()),
        Some(old_dispatch.as_str()),
        "{stored_new:?}"
    );

    // The token of the abandoned worker stays dead on the restarted bridge.
    let logins = bridge_logins(&log);
    let [(old_endpoint, old_token), .., (endpoint, _)] = logins.as_slice() else {
        panic!("two starts of the fixture: {logins:?}");
    };
    assert_ne!(endpoint, old_endpoint, "a restarted host uses a new port");
    assert_eq!(note_status(endpoint, old_token), 401);
    client.close();
}

// ---------------------------------------------------------------------------
// F13-8: PH10 wall-clock timeout while stalled -> failed + process killed
// ---------------------------------------------------------------------------

#[test]
fn f13_8_timeout_fails_worker_and_kills_process() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP timeout");
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "running")
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || pid_file.exists()),
        "fixture did not stall"
    );
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(30), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "failed")
    });
    let stored = open_work_store(&profile)
        .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
        .expect("dispatch")
        .expect("dispatch row");
    let summary = stored.summary.as_deref().unwrap_or("");
    assert!(
        summary.contains("timeout: per-run timeout 10s exceeded"),
        "{summary}"
    );
    assert_eq!(stored.worker.state, OrchWorkerState::Failed, "{stored:?}");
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
    client.close();
}

// ---------------------------------------------------------------------------
// F13-9: coordinator policy (first-use ask / deny) + external_workers_enabled
// ---------------------------------------------------------------------------

#[test]
fn f13_9_external_start_policy_and_external_workers_flag() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP policy");
    // First external start denied by the user: no dispatch is created and the
    // claim is released so the next start asks again.
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "deny",
    );
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(all_workers(&detail).len(), 0, "{detail}");
    // Second start asks again (claim released) and is allowed -> completes.
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        let list = all_workers(detail);
        list.len() == 1 && list[0]["state"] == "succeeded"
    });
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    // Let the coordinator wake turn for worker_done finish before prompting.
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken by worker_done: {}",
        mock_coord.requests().len()
    );
    client.wait_next_turn_end(&coord, Duration::from_secs(30));

    // external_workers_enabled=false -> orch_start rejects external agents
    // with a clear policy error and creates no dispatch.
    let mut orch = client.call("setting.get", json!({}))["setting"]["orchestration"].clone();
    orch["external_workers_enabled"] = json!(false);
    client.call("setting.update", json!({ "orchestration": orch }));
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
    prompt_and_maybe_allow(&mut client, &coord, "start disabled", false, "allow_once");
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(
        all_workers(&detail).len(),
        1,
        "no new dispatch when external workers are disabled: {detail}"
    );
    // The tool error is visible in the coordinator history.
    let history = client.call("session.get", json!({ "session_id": coord, "limit": 200 }));
    let text = serde_json::to_string(&history).unwrap();
    assert!(
        text.contains("external workers are disabled"),
        "missing policy error: {text}"
    );
    client.close();
}

// ---------------------------------------------------------------------------
// F13-10: ACP delete in worktree -> PH11 approval -> coordinator allow (G7) ->
// retry with a new toolCallId -> allow_once -> done
// ---------------------------------------------------------------------------

#[test]
fn f13_10_delete_in_worktree_coordinator_approves_and_worker_retries() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = setup(
        Client::open_with_env(
            &profile,
            &[("WINDAGENT_TEST_SAFETY_VERDICT", "allow".to_string())],
        )
        .0,
        repo.path(),
    );
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP delete");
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
    prompt_and_maybe_allow(&mut client, &coord, "start", true, "allow_once");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail).first().is_some_and(|worker| {
            matches!(worker["state"].as_str(), Some("running" | "waiting_user"))
        })
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    // The worker's permission request created a PH11 approval + approval mail.
    assert!(
        wait_until(Duration::from_secs(30), || {
            let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
            messages["items"]
                .as_array()
                .is_some_and(|list| list.iter().any(|m| m["kind"] == "approval"))
        }),
        "approval mail not created"
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let approval = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "approval")
        .expect("approval mail")
        .clone();
    assert_eq!(approval["from"], "system", "{approval}");
    assert_eq!(approval["worker_id"], dispatch_id.as_str(), "{approval}");
    assert_eq!(approval["to"], format!("run:{run_id}"), "{approval}");
    let approval_id = approval["message_id"].as_str().unwrap().to_string();
    let inbox = client.call("approval.list", json!({ "state": "pending" }));
    let entries = inbox["items"].as_array().expect("approvals");
    assert_eq!(entries.len(), 1, "{inbox}");
    assert_eq!(
        entries[0]["source"]["worker_id"],
        dispatch_id.as_str(),
        "{inbox}"
    );
    assert_eq!(entries[0]["category"], "delete", "{inbox}");
    assert!(
        wait_until(Duration::from_secs(30), || mock_coord.requests().len() >= 5),
        "coordinator was not woken by the approval mail: {}",
        mock_coord.requests().len()
    );
    *dynamic.lock().unwrap() = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": approval_id, "body": "ok xóa", "decision": "allow" }),
    )]);
    wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|worker| worker["state"] == "succeeded")
    });
    let log_text = wait_log_contains(
        &log,
        &["PERM 1 cancelled", "PERM 2 selected:allow", "MCP_CALL done"],
        Duration::from_secs(10),
    );
    assert!(log_text.contains("PERM 1 cancelled"), "{log_text}");
    assert!(log_text.contains("PERM 2 selected:allow"), "{log_text}");
    assert!(log_text.contains("MCP_CALL done"), "{log_text}");
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let list = messages["items"].as_array().unwrap();
    let answer = list
        .iter()
        .find(|m| m["kind"] == "answer" && m["thread_id"] == approval["message_id"])
        .expect("answer mail");
    assert_eq!(answer["from"], "coordinator", "{answer}");
    assert_eq!(answer["to"], format!("dispatch:{dispatch_id}"), "{answer}");
    client.close();
}

// ---------------------------------------------------------------------------
// F13-11: ACP execute is human-only; coordinator allow is policy_denied and a
// human `approvals/decide` resolves it; the worker retries and finishes.
// ---------------------------------------------------------------------------

#[test]
fn f13_11_execute_is_human_only_and_human_approval_resumes_worker() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = setup(
        Client::open_with_env(
            &profile,
            &[("WINDAGENT_TEST_SAFETY_VERDICT", "allow".to_string())],
        )
        .0,
        repo.path(),
    );
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP execute");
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
    prompt_and_maybe_allow(&mut client, &coord, "start", true, "allow_once");
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail).first().is_some_and(|worker| {
            matches!(worker["state"].as_str(), Some("running" | "waiting_user"))
        })
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
            messages["items"]
                .as_array()
                .is_some_and(|list| list.iter().any(|m| m["kind"] == "approval"))
        }),
        "approval mail not created"
    );
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    let approval = messages["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "approval")
        .expect("approval mail")
        .clone();
    let approval_id = approval["message_id"].as_str().unwrap().to_string();
    let inbox = client.call("approval.list", json!({ "state": "pending" }));
    let entry = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["source"]["worker_id"] == dispatch_id.as_str())
        .expect("inbox approval")
        .clone();
    assert_eq!(entry["category"], "external_agent", "{inbox}");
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
    client.wait_next_turn_end(&coord, Duration::from_secs(30));
    let inbox = client.call("approval.list", json!({ "state": "pending" }));
    assert_eq!(
        inbox["items"].as_array().map(Vec::len),
        Some(1),
        "coordinator must not resolve a human-only approval: {inbox}"
    );
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    assert_eq!(all_workers(&detail)[0]["state"], "waiting_user", "{detail}");
    client.call(
        "approval.decide",
        json!({ "approval_id": entry["approval_id"], "decision": "allow" }),
    );
    wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|worker| worker["state"] == "succeeded")
    });
    let log_text = wait_log_contains(
        &log,
        &["PERM 1 cancelled", "PERM 2 selected:allow", "MCP_CALL done"],
        Duration::from_secs(10),
    );
    assert!(log_text.contains("PERM 1 cancelled"), "{log_text}");
    assert!(log_text.contains("PERM 2 selected:allow"), "{log_text}");
    assert!(log_text.contains("MCP_CALL done"), "{log_text}");
    client.close();
}

// ---------------------------------------------------------------------------
// F13-12: hard deny (delete .git/config) never creates an approval
// ---------------------------------------------------------------------------

#[test]
fn f13_12_hard_deny_creates_no_approval_and_rejects() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP hard deny");
    start_external(
        &mut client,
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
        let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        if all_workers(&detail)
            .first()
            .is_some_and(|w| w["state"] == "failed")
        {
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
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .expect("worker id");
    let stored = open_work_store(&profile)
        .get_orch_dispatch(&OrchDispatchId::from(dispatch_id))
        .expect("dispatch")
        .expect("dispatch row");
    assert_eq!(stored.worker.state, OrchWorkerState::Failed, "{stored:?}");
    let summary = stored.summary.as_deref().unwrap_or("");
    assert!(summary.contains("ended turn without done"), "{summary}");
    let log_text = wait_log_contains(&log, &["PERM 1 selected:reject"], Duration::from_secs(10));
    assert!(log_text.contains("PERM 1 selected:reject"), "{log_text}");
    assert!(!log_text.contains("HARD_DENY_ALLOWED"), "{log_text}");
    let messages = client.call("orchestration.message.list", json!({ "run_id": run_id }));
    assert!(
        !messages["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["kind"] == "approval"),
        "hard deny must not create an approval mail: {messages}"
    );
    let inbox = client.call("approval.list", json!({ "state": "pending" }));
    assert_eq!(inbox["items"].as_array().map(Vec::len), Some(0), "{inbox}");
    assert_eq!(
        fs::read(repo.path().join(".git").join("config")).unwrap(),
        git_config,
        ".git/config must be untouched"
    );
    client.close();
}

// ---------------------------------------------------------------------------
// F13-13: PH10 timeout while WaitingApproval cancels the approval and kills
// the process; a late human decision is rejected.
// ---------------------------------------------------------------------------

#[test]
fn f13_13_timeout_while_waiting_approval_cancels_approval() {
    let mock_coord = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock-coord".to_string(), mock_coord.port)]);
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
    let (mut client, coord, _workspace_id) = spawn_and_setup(&profile, repo.path());
    probe(&mut client, "fake-acp");
    let (run_id, task_id) = plan_one(&mut client, &coord, &mock_coord, "ACP approval timeout");
    start_external(
        &mut client,
        &coord,
        &mock_coord,
        &task_id,
        "acp:fake-acp",
        None,
        None,
        true,
        "allow_once",
    );
    let detail = wait_for_run(&mut client, &run_id, Duration::from_secs(60), |detail| {
        all_workers(detail).first().is_some_and(|w| {
            matches!(
                w["state"].as_str(),
                Some("starting" | "running" | "waiting_user")
            )
        })
    });
    let dispatch_id = all_workers(&detail)[0]["worker_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        wait_until(Duration::from_secs(30), || {
            let inbox = client.call("approval.list", json!({ "state": "pending" }));
            inbox["items"].as_array().is_some_and(|list| {
                list.iter()
                    .any(|entry| entry["source"]["worker_id"] == dispatch_id.as_str())
            })
        }),
        "approval entry not created"
    );
    let inbox = client.call("approval.list", json!({ "state": "pending" }));
    let entry = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["source"]["worker_id"] == dispatch_id.as_str())
        .unwrap()
        .clone();
    let approval_id = entry["approval_id"].as_str().unwrap().to_string();
    wait_for_run(&mut client, &run_id, Duration::from_secs(30), |detail| {
        all_workers(detail)
            .first()
            .is_some_and(|w| w["state"] == "failed")
    });
    let stored = open_work_store(&profile)
        .get_orch_dispatch(&OrchDispatchId::from(dispatch_id.as_str()))
        .expect("dispatch")
        .expect("dispatch row");
    let summary = stored.summary.as_deref().unwrap_or("");
    assert!(
        summary.contains("timeout: per-run timeout 15s exceeded"),
        "{summary}"
    );
    let inbox = client.call("approval.list", json!({ "state": "pending" }));
    assert_eq!(
        inbox["items"].as_array().map(Vec::len),
        Some(0),
        "approval must be cancelled on timeout: {inbox}"
    );
    let late = client.error(
        "approval.decide",
        json!({
            "approval_id": approval_id,
            "decision": "allow"
        }),
    );
    assert_eq!(late["code"], "approval_expired", "{late}");
    if pid_file.exists() {
        let pid = fs::read_to_string(&pid_file).unwrap().trim().to_string();
        assert!(
            wait_until(Duration::from_secs(10), || !process_alive(&pid)),
            "ACP process {pid} still alive after approval timeout"
        );
    }
    client.close();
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

fn seed_company_org(client: &mut Client) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        client.call(
            "company.org.upsert",
            json!({
                "department_id": id,
                "spec": { "name": name, "enabled": true }
            }),
        );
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
        let mut spec = json!({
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
            "enabled": true
        });
        if let Some(manager) = reports_to {
            spec["reports_to"] = json!(manager);
        }
        client.call(
            "company.employee.upsert",
            json!({ "employee_id": id, "spec": spec }),
        );
    }
}

fn company_tasks(client: &mut Client) -> Vec<Value> {
    client.call("company.task.list", json!({}))["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn company_schedule_for(profile: &ProfileFixture, employee_id: &str) -> String {
    let schedules = open_work_store(profile)
        .schedules()
        .list(None)
        .expect("list schedules");
    schedules
        .iter()
        .find(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .is_some_and(|id| id.as_str() == employee_id)
        })
        .unwrap_or_else(|| panic!("schedule for {employee_id} not found: {schedules:?}"))
        .id
        .as_str()
        .to_string()
}

/// Starts the company goal and drives the CEO plan until the work task "Build
/// it" is ready and assigned to eng-1 (external ACP fake-acp).
fn start_company_work(
    client: &mut Client,
    ceo_calls: &Arc<Mutex<Option<Vec<ToolCallSpec>>>>,
) -> String {
    let started = client.call(
        "company.start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    let goal_id = started["goal_id"].as_str().expect("goal id").to_string();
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
        let tasks = company_tasks(client);
        tasks
            .iter()
            .find(|task| task["title"] == "Build it" && task["state"] == "ready")
            .cloned()
    });
    assert_eq!(work["kind"], "work");
    assert_eq!(work["assignee"], "eng-1");
    work["task_id"].as_str().unwrap().to_string()
}

fn seed_company_docs(client: &mut Client) {
    for (kind, content) in [
        ("soul", "SOUL-MARKER: follow the company rules\n"),
        ("memory", "MEMORY-MARKER: always verify\n"),
    ] {
        client.call(
            "company.employee.doc.update",
            json!({ "employee_id": "eng-1", "kind": kind, "content": content }),
        );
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
    profile.write_catalog_no_auth(&[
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
    let (mut client, _) = Client::open_logged(&profile, &[], &stderr_path);
    let _workspace_id = client.open_workspace(repo.path());
    seed_company_org(&mut client);
    seed_company_docs(&mut client);
    probe(&mut client, "fake-acp");

    let work_id = start_company_work(&mut client, &ceo_calls);
    let eng_schedule = company_schedule_for(&profile, "eng-1");
    client.call("schedule.run_now", json!({ "schedule_id": eng_schedule }));

    let (work_review, review) = wait_for_value("work review task", Duration::from_secs(90), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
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

    let run_id = single_run_id(&mut client);
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let worker = all_workers(&detail)
        .into_iter()
        .find(|worker| worker["runner"] == "acp:fake-acp")
        .unwrap_or_else(|| panic!("external dispatch missing: {detail}"));
    assert_eq!(worker["state"], "succeeded", "{detail}");

    // Approve in review -> merge + done.
    let review_id = review["task_id"].as_str().unwrap().to_string();
    let reviewer_schedule = company_schedule_for(&profile, "reviewer");
    client.call(
        "schedule.run_now",
        json!({ "schedule_id": reviewer_schedule }),
    );
    wait_for_value("review done", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        let review = tasks
            .iter()
            .find(|task| task["task_id"] == review_id.as_str())?;
        (work["state"] == "done" && review["state"] == "done").then_some(())
    });
    assert_eq!(
        fs::read_to_string(repo.path().join("from-fake-acp.txt")).expect("merged file"),
        "from acp\r\n"
    );
    client.close();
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
    profile.write_catalog_no_auth(&[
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
    let (mut client, _) = Client::open(&profile);
    let _workspace_id = client.open_workspace(repo.path());
    seed_company_org(&mut client);
    seed_company_docs(&mut client);
    probe(&mut client, "fake-acp");

    let work_id = start_company_work(&mut client, &ceo_calls);
    let eng_schedule = company_schedule_for(&profile, "eng-1");
    client.call("schedule.run_now", json!({ "schedule_id": eng_schedule }));

    // Clean turn end without MCP done: PH22 contract counts it as success,
    // so the company flow opens the review gate.
    let work_review = wait_for_value("work review task", Duration::from_secs(90), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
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
    let run_id = single_run_id(&mut client);
    let detail = client.call("orchestration.run.get", json!({ "run_id": run_id }));
    let worker = all_workers(&detail)
        .into_iter()
        .find(|worker| worker["runner"] == "acp:fake-acp")
        .unwrap_or_else(|| panic!("external dispatch missing: {detail}"));
    assert_eq!(worker["state"], "succeeded", "{detail}");
    let worker_id = worker["worker_id"].as_str().expect("worker id");
    let stored = open_work_store(&profile)
        .get_orch_dispatch(&OrchDispatchId::from(worker_id))
        .expect("dispatch")
        .expect("dispatch row");
    let summary = stored.summary.as_deref().unwrap_or("");
    assert!(summary.contains("turn completed"), "{summary}");
    client.close();
}

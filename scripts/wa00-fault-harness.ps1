<#
.SYNOPSIS
    WA00.P3 minimal fault harness: lost-submit, host restart, stream replay,
    stale file and router restart against the real `wind`/`wind-router` binaries.

.DESCRIPTION
    Deterministic barriers only: every host-side scenario aborts at a named
    `WIND_FAULT_POINT` (platform/database/fault.rs) and asserts the durable
    state after reopening. The router-side scenario delegates to the
    `router_phase7_multiprocess` suite, which kills and restarts a real router
    process. The harness never writes to the repository: workspaces are temp
    directories and the report is JSON on stdout (or -ReportPath).

    Reusable by WA01+; exit code 0 = all assertions passed, 1 = at least one
    failed, 2 = harness error.

.EXAMPLE
    powershell -NoProfile -File scripts/wa00-fault-harness.ps1
    powershell -NoProfile -File scripts/wa00-fault-harness.ps1 -Scenario stale-file
#>
param(
    [string]$WindBin = "",
    [string]$WorkRoot = "",
    [string]$ReportPath = "",
    [ValidateSet("lost-submit", "restart-host", "replay-stream", "stale-file", "router-restart", "all")]
    [string]$Scenario = "all"
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($WindBin)) {
    $WindBin = Join-Path $RepoRoot "target\debug\wind.exe"
}
if ([string]::IsNullOrWhiteSpace($WorkRoot)) {
    $WorkRoot = Join-Path $env:TEMP "wind-wa00-fault"
}
if (-not (Test-Path -LiteralPath $WindBin)) {
    Write-Error "wind binary not found: $WindBin (run: cargo build -p wind-cli)"
    exit 2
}

$script:Failures = @()
$script:Checks = @()

function Add-Check([string]$Name, [bool]$Passed, [string]$Detail = "") {
    $state = if ($Passed) { "PASS" } else { "FAIL" }
    $script:Checks += [ordered]@{ name = $Name; state = $state; detail = $Detail }
    if (-not $Passed) {
        $script:Failures += "$Name :: $Detail"
    }
}

$ProvidersTemplate = @'
config_version = 1

[gateway]
max_concurrent_requests = 2
max_request_duration_ms = 30000
max_input_tokens = 100000
max_output_tokens = 16384
retry_max_attempts = 1
fallback_enabled = false
buffer_events = 16

[agent]
model = "scripted/main"
reserved_output_tokens = 256
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "__SCENARIO__"
'@

$PolicyText = @'
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
'@

$FixBugCheck = "@echo off`r`nfindstr /C:`"fixed`" bug.txt >NUL`r`nif %errorlevel%==0 (exit /b 0) else (exit /b 1)`r`n"

function New-FaultWorkspace([string]$Root, [string]$ScenarioId) {
    Remove-Item -LiteralPath $Root -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path "$Root\config" -Force | Out-Null
    $providers = $ProvidersTemplate.Replace("__SCENARIO__", $ScenarioId)
    [IO.File]::WriteAllText("$Root\config\providers.toml", $providers)
    [IO.File]::WriteAllText("$Root\config\policy.toml", $PolicyText)
    if ($ScenarioId -eq "g04-fix-bug") {
        [IO.File]::WriteAllText("$Root\bug.txt", "broken`n")
        [IO.File]::WriteAllText("$Root\check.cmd", $FixBugCheck)
    }
}

function Invoke-Wind {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [string]$FaultPoint = ""
    )
    $stdoutFile = Join-Path $Root "..\stdout.tmp"
    $stderrFile = Join-Path $Root "..\stderr.tmp"
    if (-not [string]::IsNullOrWhiteSpace($FaultPoint)) {
        $env:WIND_FAULT_POINT = $FaultPoint
    }
    Push-Location $Root
    try {
        $ErrorActionPreference = "Continue"
        $out = & $WindBin @Arguments 2>$stderrFile | Out-String
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = "Stop"
        Pop-Location
        Remove-Item Env:\WIND_FAULT_POINT -ErrorAction SilentlyContinue
    }
    $err = ""
    if (Test-Path -LiteralPath $stderrFile) { $err = Get-Content -LiteralPath $stderrFile -Raw }
    return @{ out = $out; err = $err; code = $code }
}

function Get-SessionId([string]$Text) {
    return ([regex]::Match($Text, "ses_[0-9a-z]+")).Value
}

function Start-FaultSession {
    param([Parameter(Mandatory = $true)][string]$Root)
    $created = Invoke-Wind -Root $Root -Arguments @("session", "create", "--json")
    $sid = Get-SessionId $created.out
    if ([string]::IsNullOrEmpty($sid)) { throw "session.create did not return an id: $($created.out)" }
    $started = Invoke-Wind -Root $Root -Arguments @("session", "start", $sid, "--json")
    if ($started.code -ne 0) { throw "session.start failed: $($started.out) $($started.err)" }
    return $sid
}

function Get-History {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string]$SessionId,
        [int]$After = 0
    )
    $result = Invoke-Wind -Root $Root -Arguments @("session", "history", $SessionId, "--after", "$After", "--json")
    if ($result.code -ne 0) { throw "session.history failed: $($result.out) $($result.err)" }
    return ($result.out | ConvertFrom-Json)
}

function Get-SessionShow {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string]$SessionId
    )
    $result = Invoke-Wind -Root $Root -Arguments @("session", "show", $SessionId, "--json")
    if ($result.code -ne 0) { throw "session.show failed: $($result.out) $($result.err)" }
    return ($result.out | ConvertFrom-Json)
}

function Invoke-LostSubmit {
    $root = Join-Path $WorkRoot "lost-submit"
    New-FaultWorkspace -Root $root -ScenarioId "text-basic"
    $sid = Start-FaultSession -Root $root

    $crash = Invoke-Wind -Root $root -FaultPoint "after_model_request" -Arguments @("run", "--session", $sid, "hello", "--idempotency-key", "wa00-lost-1", "--json")
    Add-Check "lost-submit/crash-exit-nonzero" ($crash.code -ne 0) "exit=$($crash.code) err=$($crash.err)"

    $history = Get-History -Root $root -SessionId $sid
    $kinds = @($history | ForEach-Object { $_.kind })
    Add-Check "lost-submit/interrupted-event" ($kinds -contains "model.request.interrupted") "kinds=$($kinds -join ',')"

    $turnsBefore = @($history | Where-Object { $_.kind -eq "turn.created" }).Count
    $retry = Invoke-Wind -Root $root -Arguments @("run", "--session", $sid, "hello", "--idempotency-key", "wa00-lost-1", "--json")
    Add-Check "lost-submit/retry-completes" ($retry.code -eq 0) "exit=$($retry.code) err=$($retry.err)"

    $historyAfter = Get-History -Root $root -SessionId $sid
    $turnsAfter = @($historyAfter | Where-Object { $_.kind -eq "turn.created" }).Count
    Add-Check "lost-submit/single-logical-turn" ($turnsBefore -eq 1 -and $turnsAfter -eq 1) "turns before=$turnsBefore after=$turnsAfter"

    $starts = @($historyAfter | Where-Object { $_.kind -eq "model.request.started" }).Count
    Add-Check "lost-submit/one-physical-retry" ($starts -eq 2) "model.request.started=$starts (crash + retry)"
    return @{ workspace = $root; session_id = $sid; events = $kinds.Count }
}

function Invoke-RestartHost {
    $root = Join-Path $WorkRoot "restart-host"
    New-FaultWorkspace -Root $root -ScenarioId "g04-approval-write"
    $sid = Start-FaultSession -Root $root

    $crash = Invoke-Wind -Root $root -FaultPoint "after_tool_effect" -Arguments @("run", "--session", $sid, "write the file", "--json")
    Add-Check "restart-host/crash-exit-nonzero" ($crash.code -ne 0) "exit=$($crash.code)"
    Add-Check "restart-host/effect-landed" (Test-Path -LiteralPath "$root\approved.txt") "approved.txt missing"

    [IO.File]::WriteAllText("$root\approved.txt", "user edit after crash")
    $reopen = Invoke-Wind -Root $root -Arguments @("debug", "startup")
    Add-Check "restart-host/reopen-ok" ($reopen.code -eq 0) "exit=$($reopen.code) err=$($reopen.err)"
    $content = [IO.File]::ReadAllText("$root\approved.txt")
    Add-Check "restart-host/no-replay" ($content -eq "user edit after crash") "content=$content"

    $show = Get-SessionShow -Root $root -SessionId $sid
    Add-Check "restart-host/unknown-operation" ($show.tool_ledger.unknown_operations -eq 1) "unknown=$($show.tool_ledger.unknown_operations)"
    return @{ workspace = $root; session_id = $sid; unknown_operations = $show.tool_ledger.unknown_operations; nonterminal_turns = $show.nonterminal_turns }
}

function Invoke-ReplayStream {
    $root = Join-Path $WorkRoot "replay-stream"
    New-FaultWorkspace -Root $root -ScenarioId "text-basic"
    $sid = Start-FaultSession -Root $root
    $run = Invoke-Wind -Root $root -Arguments @("run", "--session", $sid, "hello", "--json")
    Add-Check "replay-stream/run-ok" ($run.code -eq 0) "exit=$($run.code) err=$($run.err)"

    $all = Get-History -Root $root -SessionId $sid
    Add-Check "replay-stream/has-events" (@($all).Count -ge 3) "count=$(@($all).Count)"
    $afterTwo = Get-History -Root $root -SessionId $sid -After 2
    $expected = @($all | Where-Object { $_.sequence -gt 2 })
    $actual = @($afterTwo)
    $sameCount = ($expected.Count -eq $actual.Count)
    $allAfter = ($actual | Where-Object { $_.sequence -le 2 }).Count -eq 0
    Add-Check "replay-stream/cursor-filters" ($sameCount -and $allAfter) "expected=$($expected.Count) actual=$($actual.Count) leaked=$($actual | Where-Object { $_.sequence -le 2 }).Count"
    return @{ workspace = $root; session_id = $sid; total_events = @($all).Count; replayed_after_2 = $actual.Count }
}

function Invoke-StaleFile {
    $root = Join-Path $WorkRoot "stale-file"
    New-FaultWorkspace -Root $root -ScenarioId "g04-fix-bug"
    $sid = Start-FaultSession -Root $root

    $crash = Invoke-Wind -Root $root -FaultPoint "after_tool_effect" -Arguments @("run", "--session", $sid, "Fix the failing check", "--verify", "cmd /C check.cmd", "--json")
    Add-Check "stale-file/crash-exit-nonzero" ($crash.code -ne 0) "exit=$($crash.code)"
    $mutated = [IO.File]::ReadAllText("$root\bug.txt")
    Add-Check "stale-file/mutation-landed" ($mutated -eq "fixed`n") "content=$mutated"

    [IO.File]::WriteAllText("$root\bug.txt", "user edit after crash`n")
    $reopen = Invoke-Wind -Root $root -Arguments @("debug", "startup")
    Add-Check "stale-file/reopen-ok" ($reopen.code -eq 0) "exit=$($reopen.code) err=$($reopen.err)"

    $second = Invoke-Wind -Root $root -Arguments @("run", "--session", $sid, "Fix the failing check", "--verify", "cmd /C check.cmd", "--json")
    $content = [IO.File]::ReadAllText("$root\bug.txt")
    Add-Check "stale-file/user-edit-preserved" ($content -eq "user edit after crash`n") "content=$content"
    Add-Check "stale-file/second-run-not-completed" ($second.code -ne 0) "exit=$($second.code)"
    return @{ workspace = $root; session_id = $sid; second_run_exit = $second.code; file_after = $content }
}

function Invoke-RouterRestart {
    Push-Location $RepoRoot
    try {
        $ErrorActionPreference = "Continue"
        $out = & cargo test -p wind-router --locked --test router_phase7_multiprocess 2>&1 | Out-String
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = "Stop"
        Pop-Location
    }
    Add-Check "router-restart/phase7-multiprocess" ($code -eq 0) "exit=$($code)"
    return @{ suite = "router_phase7_multiprocess"; exit = $code }
}

$selected = switch ($Scenario) {
    "all" { @("lost-submit", "restart-host", "replay-stream", "stale-file", "router-restart") }
    default { @($Scenario) }
}

$details = [ordered]@{}
foreach ($name in $selected) {
    switch ($name) {
        "lost-submit" { $details[$name] = Invoke-LostSubmit }
        "restart-host" { $details[$name] = Invoke-RestartHost }
        "replay-stream" { $details[$name] = Invoke-ReplayStream }
        "stale-file" { $details[$name] = Invoke-StaleFile }
        "router-restart" { $details[$name] = Invoke-RouterRestart }
    }
}

$report = [ordered]@{
    harness = "wa00-fault-harness"
    revision = (git -C $RepoRoot rev-parse HEAD 2>$null)
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    wind_bin = $WindBin
    scenarios = $selected
    checks = $script:Checks
    details = $details
    failures = $script:Failures
    status = if ($script:Failures.Count -eq 0) { "PASS" } else { "FAIL" }
}
$json = $report | ConvertTo-Json -Depth 8
if (-not [string]::IsNullOrWhiteSpace($ReportPath)) {
    $dir = Split-Path -Parent $ReportPath
    if (-not [string]::IsNullOrEmpty($dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    [IO.File]::WriteAllText($ReportPath, $json)
}
Write-Output $json
if ($script:Failures.Count -eq 0) { exit 0 } else { exit 1 }

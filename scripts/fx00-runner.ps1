<#
.SYNOPSIS
    Run FX00 verification targets with durable, machine-readable evidence.

.DESCRIPTION
    The runner keeps dependency/download time distinct from test runtime, polls
    the child process, and records a timeout as `timeout` (never as PASS).
    A zero-test filtered command is a verification failure.
#>
[CmdletBinding()]
param(
    [switch]$FullWorkspace,
    [int]$TimeoutSeconds = 900,
    [string]$EvidenceRoot = ""
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if ($TimeoutSeconds -lt 1) { throw "TimeoutSeconds must be positive." }

$Root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($EvidenceRoot)) {
    $runId = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
    $EvidenceRoot = Join-Path $Root "artifacts/product-remediation/FX00/$runId"
}
$Logs = Join-Path $EvidenceRoot "logs"
New-Item -ItemType Directory -Path $Logs -Force | Out-Null

function Get-TestCount([string]$Output) {
    $matches = [regex]::Matches($Output, "test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed")
    if ($matches.Count -eq 0) { return $null }
    return ($matches | ForEach-Object { [int]$_.Groups[1].Value + [int]$_.Groups[2].Value } | Measure-Object -Sum).Sum
}

function Invoke-Verification {
    param([int]$Index, [string]$Name, [string[]]$Arguments)

    $started = (Get-Date).ToUniversalTime()
    $safeName = $Name -replace '[^A-Za-z0-9._-]', '_'
    $logPath = Join-Path $Logs ("{0:D2}-{1}.log" -f $Index, $safeName)
    $command = "cargo " + ($Arguments -join " ") + " > `"$logPath`" 2>&1"
    $startInfo = New-Object System.Diagnostics.ProcessStartInfo
    $startInfo.FileName = "cmd.exe"
    $startInfo.Arguments = "/d /s /c `"$command`""
    $startInfo.WorkingDirectory = $Root
    $startInfo.UseShellExecute = $false
    $process = [System.Diagnostics.Process]::Start($startInfo)
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    $timedOut = $false
    while (-not $process.HasExited) {
        Start-Sleep -Seconds 2
        $process.Refresh()
        if ([DateTime]::UtcNow -ge $deadline) {
            $timedOut = $true
            Stop-Process -Id $process.Id -Force
            $process.WaitForExit()
        }
    }
    $process.WaitForExit()
    $process.Refresh()
    $exitCode = $process.ExitCode
    $finished = (Get-Date).ToUniversalTime()
    $output = if (Test-Path -LiteralPath $logPath) { Get-Content -Raw -LiteralPath $logPath } else { "" }
    $count = Get-TestCount $output
    $status = if ($timedOut) { "timeout" } elseif ($exitCode -ne 0) { "fail" } elseif ($null -ne $count -and $count -eq 0) { "invalid_zero_tests" } else { "pass" }
    $relativeLog = $logPath.Substring($EvidenceRoot.Length)
    if ($relativeLog.StartsWith('\') -or $relativeLog.StartsWith('/')) { $relativeLog = $relativeLog.Substring(1) }
    [ordered]@{
        name = $Name
        command = "cargo " + ($Arguments -join " ")
        started_at_utc = $started.ToString("o")
        finished_at_utc = $finished.ToString("o")
        duration_seconds = [math]::Round(($finished - $started).TotalSeconds, 2)
        exit_code = if ($timedOut) { $null } else { $exitCode }
        status = $status
        timeout_seconds = $TimeoutSeconds
        test_count = $count
        log = $relativeLog
    }
}

$targets = @(
    [pscustomobject]@{ name = "workspace_check"; arguments = @("check", "--workspace", "--locked") },
    [pscustomobject]@{ name = "control_plane"; arguments = @("test", "-p", "wind-runtime", "--test", "control_plane", "--locked") },
    [pscustomobject]@{ name = "control_e2e"; arguments = @("test", "-p", "wind-host", "--test", "control_e2e", "--locked") },
    [pscustomobject]@{ name = "integration_gate"; arguments = @("test", "-p", "wind-runtime", "--test", "integration_gate", "--locked") },
    [pscustomobject]@{ name = "integration_gate_browser"; arguments = @("test", "-p", "wind-runtime", "--test", "integration_gate_browser", "--locked") },
    [pscustomobject]@{ name = "integration_gate_desktop"; arguments = @("test", "-p", "wind-runtime", "--test", "integration_gate_desktop", "--locked") },
    [pscustomobject]@{ name = "recording_gates"; arguments = @("test", "-p", "wind-runtime", "--test", "recording_gates", "--locked") },
    [pscustomobject]@{ name = "capture_lib"; arguments = @("test", "-p", "wind-capture", "--lib", "--locked") }
)
if ($FullWorkspace) { $targets += [pscustomobject]@{ name = "workspace"; arguments = @("test", "--workspace", "--locked") } }

$results = New-Object System.Collections.Generic.List[object]
Push-Location $Root
try {
    $index = 1
    foreach ($target in $targets) {
        $result = Invoke-Verification -Index $index -Name $target.Name -Arguments $target.Arguments
        $results.Add($result) | Out-Null
        Write-Host ("[{0}] {1}: tests={2} exit={3}" -f $result.status, $result.name, $result.test_count, $result.exit_code)
        $index++
    }
} finally { Pop-Location }

$report = [ordered]@{
    fix_id = "FX00"
    source_base_sha = (& git -C $Root rev-parse HEAD).Trim()
    candidate_sha = (& git -C $Root rev-parse HEAD).Trim()
    dirty_state = (& git -C $Root status --porcelain | Out-String).Trim()
    generated_at_utc = (Get-Date).ToUniversalTime().ToString("o")
    runner = "scripts/fx00-runner.ps1"
    timeout_semantics = "Per target wall-clock deadline; timeout is distinct from pass/fail."
    results = $results
}
$reportPath = Join-Path $EvidenceRoot "verification.json"
$report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding utf8

if ($results.status -contains "fail" -or $results.status -contains "timeout" -or $results.status -contains "invalid_zero_tests") { exit 1 }
exit 0

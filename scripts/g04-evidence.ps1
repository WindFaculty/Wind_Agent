<#
.SYNOPSIS
    G04 evidence generator (tool execution + coding agent MVP).

.DESCRIPTION
    Runs every G04 gate suite on Windows and writes raw output plus a
    machine-readable summary under artifacts/evidence/g04/.

    Areas (G04 §25):
      contracts/       contract + storage suites
      workspace/       path authority + handle-relative TOCTOU
      policy/          policy engine
      approval/        approval runtime
      sandbox/         sandbox preflight/configuration
      filesystem/      mutation tools + stale patch conflict
      process/         managed process executor
      crash-recovery/  operation ledger reconciliation
      verification/    deterministic verification
      e2e/             acceptance E2E-01..E2E-08 + CLI
      windows/         AppContainer confinement suite

    The script fails (exit 1) when any suite fails; the summary always records
    the exact command and exit code for every area.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$EvidenceDir = Join-Path $Root "artifacts/evidence/g04"
if (Test-Path -LiteralPath $EvidenceDir) {
    Remove-Item -LiteralPath $EvidenceDir -Recurse -Force
}
New-Item -ItemType Directory -Path $EvidenceDir -Force | Out-Null

$Suites = @(
    @{ Area = "contracts"; Name = "contract-tests"; Command = "cargo test --locked -p wind-protocol" },
    @{ Area = "contracts"; Name = "storage-ledger"; Command = "cargo test --locked -p wind-adapters --test tool_ledger" },
    @{ Area = "workspace"; Name = "path-authority"; Command = "cargo test --locked -p wind-workspace --test path_authority" },
    @{ Area = "workspace"; Name = "handle-toctou"; Command = "cargo test --locked -p wind-platform --test handle_relative" },
    @{ Area = "policy"; Name = "policy-engine"; Command = "cargo test --locked -p wind-security --test policy" },
    @{ Area = "approval"; Name = "approval-runtime"; Command = "cargo test --locked -p wind-adapters --test approval_flow" },
    @{ Area = "sandbox"; Name = "sandbox-preflight"; Command = "cargo test --locked -p wind-security --test sandbox_preflight" },
    @{ Area = "filesystem"; Name = "mutation-tools"; Command = "cargo test --locked -p wind-adapters --test tool_pipeline" },
    @{ Area = "process"; Name = "process-executor"; Command = "cargo test --locked -p wind-adapters --lib" },
    @{ Area = "crash-recovery"; Name = "ledger-reconcile"; Command = "cargo test --locked -p wind-adapters --test tool_pipeline crash_after_dispatch" },
    @{ Area = "verification"; Name = "verification-runner"; Command = "cargo test --locked -p wind-adapters --test verification" },
    @{ Area = "windows"; Name = "appcontainer-confinement"; Command = "cargo test --locked -p wind-adapters --test windows_sandbox -- --test-threads=1" },
    @{ Area = "e2e"; Name = "acceptance"; Command = "cargo test --locked -p wind-runtime --test g04_e2e -- --test-threads=1" },
    @{ Area = "e2e"; Name = "cli"; Command = "cargo test --locked -p wind-cli --test g04_cli -- --test-threads=1" }
)

$Results = New-Object System.Collections.Generic.List[object]
$Failed = $false
$Started = Get-Date

Push-Location $Root
try {
    foreach ($suite in $Suites) {
        $targetDir = Join-Path $EvidenceDir $suite.Area
        New-Item -ItemType Directory -Path $targetDir -Force | Out-Null
        $target = Join-Path $targetDir "$($suite.Name).txt"
        Write-Host "== $($suite.Area)/$($suite.Name) ==" -ForegroundColor Cyan
        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        $previousEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        $output = ""
        try {
            $output = (Invoke-Expression "$($suite.Command) 2>&1" | Out-String)
            $exitCode = $LASTEXITCODE
            if ($null -eq $exitCode) { $exitCode = 0 }
        }
        catch {
            $output = "$output`n$($_.Exception.Message)"
            $exitCode = 1
        }
        finally {
            $ErrorActionPreference = $previousEap
        }
        $watch.Stop()
        [System.IO.File]::WriteAllText($target, $output, [System.Text.UTF8Encoding]::new($false))
        $passed = ($exitCode -eq 0)
        if (-not $passed) { $Failed = $true }
        $note = ""
        if ($suite.Name -eq "appcontainer-confinement") {
            $note = if ($output -match "INCONCLUSIVE") {
                "network_probe=skipped_offline (offline capability-SID proof still ran)"
            } else {
                "network_probe=exercised"
            }
        }
        $Results.Add([ordered]@{
                area       = $suite.Area
                name       = $suite.Name
                command    = $suite.Command
                passed     = $passed
                exit_code  = [int]$exitCode
                seconds    = [math]::Round($watch.Elapsed.TotalSeconds, 2)
                evidence   = "artifacts/evidence/g04/$($suite.Area)/$($suite.Name).txt"
                note       = $note
            }) | Out-Null
        $colour = if ($passed) { "Green" } else { "Red" }
        Write-Host ("[{0}] {1}" -f $(if ($passed) { "PASS" } else { "FAIL" }), $suite.Name) -ForegroundColor $colour
    }
}
finally {
    Pop-Location
}

$Commit = (& git rev-parse HEAD 2>&1 | Out-String).Trim()
$Dirty = -not [string]::IsNullOrWhiteSpace((& git status --porcelain 2>&1 | Out-String))
# Exact tree fingerprint of the code that produced this evidence: tracked
# diffs plus the content hash of every untracked source file (evidence and
# runtime scratch excluded). Works before the G04 changes are committed.
$FingerprintParts = New-Object System.Text.StringBuilder
$previousEap = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$StatusText = (& git -c core.safecrlf=false status --porcelain 2>$null | Out-String)
$DiffText = (& git -c core.safecrlf=false diff 2>$null | Out-String)
$UntrackedList = @(& git -c core.safecrlf=false ls-files --others --exclude-standard 2>$null)
$ErrorActionPreference = $previousEap
[void]$FingerprintParts.Append($StatusText)
[void]$FingerprintParts.Append($DiffText)
foreach ($entry in $UntrackedList) {
    $file = "$entry".Trim()
    if ([string]::IsNullOrWhiteSpace($file)) {
        continue
    }
    $normalized = $file -replace "\\", "/"
    if ($normalized.StartsWith("artifacts/") -or $normalized.StartsWith(".wind/")) {
        continue
    }
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
        [void]$FingerprintParts.Append("$normalized $hash`n")
    }
}
$FingerprintBytes = [System.Text.Encoding]::UTF8.GetBytes($FingerprintParts.ToString())
$WorktreeFingerprint = ([System.Security.Cryptography.SHA256]::Create().ComputeHash($FingerprintBytes) | ForEach-Object { $_.ToString("x2") }) -join ""

$Summary = [ordered]@{
    suite            = "G04 tool execution and coding agent MVP"
    generated_at_utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    duration_seconds = [math]::Round(((Get-Date) - $Started).TotalSeconds, 2)
    overall          = $(if ($Failed) { "fail" } else { "pass" })
    commit           = $Commit
    worktree_dirty   = $Dirty
    worktree_fingerprint = $WorktreeFingerprint
    network_probe    = $(if (($Results | Where-Object { $_.note -match "network_probe=exercised" }).Count -gt 0) { "exercised" } else { "skipped_offline" })
    environment      = [ordered]@{
        os        = (Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue).Caption
        version   = [System.Environment]::OSVersion.VersionString
        arch      = $env:PROCESSOR_ARCHITECTURE
        rustc     = (& rustc --version 2>&1 | Out-String).Trim()
        cargo     = (& cargo --version 2>&1 | Out-String).Trim()
    }
    suites           = $Results
}
$summaryPath = Join-Path $EvidenceDir "summary.json"
[System.IO.File]::WriteAllText(
    $summaryPath,
    ($Summary | ConvertTo-Json -Depth 8),
    [System.Text.UTF8Encoding]::new($false)
)

$ReadmePath = Join-Path $EvidenceDir "README.md"
$Readme = @'
# G04 evidence index

Generated by `scripts/g04-evidence.ps1` on the Windows acceptance host. Every
file is raw `cargo test` output; `summary.json` records the exact command, exit
code and environment for each suite.

| Area | Work item | Command | Evidence |
| ---- | --------- | ------- | -------- |
| contracts | G04-01 | `cargo test -p wind-protocol` | `contracts/contract-tests.txt` |
| contracts | G04-01 | `cargo test -p wind-adapters --test tool_ledger` | `contracts/storage-ledger.txt` |
| workspace | G04-02 | `cargo test -p wind-workspace --test path_authority` | `workspace/path-authority.txt` |
| workspace | G04-02 (TOCTOU) | `cargo test -p wind-platform --test handle_relative` | `workspace/handle-toctou.txt` |
| policy | G04-04 | `cargo test -p wind-security --test policy` | `policy/policy-engine.txt` |
| approval | G04-05 | `cargo test -p wind-adapters --test approval_flow` | `approval/approval-runtime.txt` |
| sandbox | G04-06 | `cargo test -p wind-security --test sandbox_preflight` | `sandbox/sandbox-preflight.txt` |
| filesystem | G04-08 | `cargo test -p wind-adapters --test tool_pipeline` | `filesystem/mutation-tools.txt` |
| process | G04-07 | `cargo test -p wind-adapters --lib` | `process/process-executor.txt` |
| crash-recovery | G04-09 | `cargo test -p wind-adapters --test tool_pipeline crash_after_dispatch` | `crash-recovery/ledger-reconcile.txt` |
| verification | G04-11/12 | `cargo test -p wind-adapters --test verification` | `verification/verification-runner.txt` |
| windows | G04-18 | `cargo test -p wind-adapters --test windows_sandbox -- --test-threads=1` | `windows/appcontainer-confinement.txt` |
| e2e | G04-17 | `cargo test -p wind-runtime --test g04_e2e -- --test-threads=1` | `e2e/acceptance.txt` |
| e2e | G04-13 | `cargo test -p wind-cli --test g04_cli -- --test-threads=1` | `e2e/cli.txt` |

## Acceptance mapping

* **E2E-01** fix bug -> `e2e_01_fix_bug_completes_with_deterministic_verification`
* **E2E-02** approval denied -> `e2e_02_approval_denied_never_executes`
* **E2E-03** path escape -> `e2e_03_path_escape_is_denied`
* **E2E-04** approval tampering -> `e2e_04_approval_tampering_invalidates`
* **E2E-05** failed verification -> `e2e_05_failed_verification_never_completes`
* **E2E-06** cancel process -> `e2e_06_cancel_terminates_a_running_process`
* **E2E-07** crash/restart -> `e2e_07_crash_after_dispatch_is_reconciled_without_replay`
* **E2E-08** concurrent user edit -> `e2e_08_user_edits_win_over_a_stale_patch`
* **Sandbox unavailable never runs unrestricted** -> `windows_sandbox.rs` +
  `wind-security/src/sandbox/preflight.rs::default_config_denies_process_without_appcontainer`
* **COMPLETED requires verification** ->
  `coding_task_with_effects_requires_a_verification_plan` and
  `g04_task_without_verification_fails_after_mutation`

## Reproduce

```powershell
pwsh -NoProfile -File scripts/g04-evidence.ps1
```

`summary.json` records `overall`, the per-suite command/exit code, and
`worktree_dirty` plus `worktree_fingerprint` (SHA-256 over `git status`,
`git diff` and every untracked source file, excluding regenerated evidence).
While G04 is uncommitted the fingerprint identifies the exact tree that
produced the evidence; after the G04 changes are committed,
`worktree_dirty=false` and `commit` pins the revision.

## Network confinement evidence

`summary.json.network_probe` reports how G04-18 network restriction was
evidenced:

* `exercised` — the differential probe reached a public anycast address from
  an unsandboxed control process and was refused inside the AppContainer;
* `skipped_offline` — the host had no outbound network, so only the offline
  proof ran (`appcontainer_token_has_no_network_capability_sids`: the sandbox
  token carries no capability SIDs).

CI sets `G04_REQUIRE_NETWORK_PROBE=1` and fails the job when no network
baseline exists, so the M1 gate always exercises the differential probe.
'@
[System.IO.File]::WriteAllText($ReadmePath, $Readme, [System.Text.UTF8Encoding]::new($false))

if ($Failed) {
    Write-Host "G04 evidence: FAIL" -ForegroundColor Red
    exit 1
}
Write-Host "G04 evidence: PASS ($summaryPath)" -ForegroundColor Green
exit 0

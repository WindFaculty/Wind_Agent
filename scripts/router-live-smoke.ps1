<#
.SYNOPSIS
    ADR-017 Phase 7 live smoke/benchmark harness for the standalone router.

.DESCRIPTION
    Starts the real wind-router binary with fixtures/router_live_smoke/router.json,
    runs the fixed 8-task diagnostic dataset with 2 workers through the router
    REST/SSE surface, and stores evidence under
    evidence/router-live-smoke/<utc>/:
      report.json      per-task state/attempts/usage/reward + router metrics
      environment.txt  git HEAD, rustc, OS, binary/config/dataset hashes

    Requires OPENROUTER_API_KEY (free model, no paid route) and network access.
    CI never runs this script: CI forbids provider credentials.
#>
[CmdletBinding()]
param(
    [int]$Workers = 0,
    [switch]$KeepEvidenceOnFailure
)

$ErrorActionPreference = "Continue"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$FixtureDir = Join-Path $Root "fixtures/router_live_smoke"
$ConfigPath = Join-Path $FixtureDir "router.json"
$DatasetPath = Join-Path $FixtureDir "dataset.json"
$BinaryPath = Join-Path $Root "target/debug/wind-router.exe"

if (-not $env:OPENROUTER_API_KEY) {
    Write-Error "OPENROUTER_API_KEY is required for the live smoke (free model only)."
    exit 2
}
if (-not (Test-Path -LiteralPath $ConfigPath) -or -not (Test-Path -LiteralPath $DatasetPath)) {
    Write-Error "live smoke fixtures are missing under fixtures/router_live_smoke."
    exit 2
}

Write-Host "== build wind-router (debug) =="
Push-Location $Root
try {
    & cargo build -p wind-router
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo build -p wind-router failed."
        exit 1
    }

    $Stamp = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
    $EvidenceDir = Join-Path $Root "evidence/router-live-smoke/$Stamp"
    New-Item -ItemType Directory -Path $EvidenceDir -Force | Out-Null

    $GitHead = (& git rev-parse HEAD 2>$null | Select-Object -First 1)
    $Rustc = (& rustc --version 2>$null | Select-Object -First 1)
    $Os = [System.Environment]::OSVersion.VersionString
    $Hash = { param($Path) (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() }
    $Environment = @(
        "git_head=$GitHead",
        "rustc=$Rustc",
        "os=$Os",
        "binary_sha256=$(& $Hash $BinaryPath)",
        "config_sha256=$(& $Hash $ConfigPath)",
        "dataset_sha256=$(& $Hash $DatasetPath)",
        "workers=$(if ($Workers -gt 0) { $Workers } else { 'dataset' })",
        "utc=$Stamp"
    )
    $Environment | Set-Content -LiteralPath (Join-Path $EvidenceDir "environment.txt")

    Write-Host "== live smoke (evidence: $EvidenceDir) =="
    $env:WIND_ROUTER_LIVE_EVIDENCE_DIR = $EvidenceDir
    $TestArgs = @("test", "-p", "wind-router", "--test", "router_live_smoke", "--", "--ignored", "--nocapture")
    & cargo @TestArgs
    $ExitCode = $LASTEXITCODE
    Remove-Item Env:WIND_ROUTER_LIVE_EVIDENCE_DIR -ErrorAction SilentlyContinue

    if ($ExitCode -ne 0 -and -not $KeepEvidenceOnFailure) {
        Write-Warning "live smoke failed; evidence kept at $EvidenceDir for diagnosis."
    }
    if ($ExitCode -eq 0) {
        Write-Host "== live smoke PASS (evidence: $EvidenceDir) =="
    }
    exit $ExitCode
}
finally {
    Pop-Location
}
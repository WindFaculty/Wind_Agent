<#
.SYNOPSIS
    Run the full WindAgent test suite (Rust + renderer + Python + schema + dependency).

.DESCRIPTION
    Reports which suites ran and fails on the first broken suite. No provider
    credentials are required or read (CI-008 / FIX-002).

.PARAMETER SkipPython
    Skip the Python protocol/contract suites (used when Python is unavailable).

.PARAMETER SkipRenderer
    Skip the desktop renderer's TypeScript gate and Vitest suites (used when
    Node is unavailable). The skip is reported, never silent: these suites only
    run in CI's `ci-desktop-ui` job otherwise, so skipping them here is how a
    broken renderer reaches a green `wind check`.
#>
[CmdletBinding()]
param(
    [switch]$SkipPython,
    [switch]$SkipDependency,
    [switch]$SkipRenderer
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    $ran = New-Object System.Collections.Generic.List[string]

    Write-Host "== cargo test --workspace --locked --all-features -- --test-threads=1 =="
    # --test-threads=1 is mandatory, not a tuning knob: this suite spawns editor
    # processes, touches the registry and binds ports, so the default parallel
    # runner makes them contend and flake. AGENTS.md states the rule.
    & cargo test --workspace --locked --all-features -- --test-threads=1
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[test][FAIL] Rust unit/contract/component suite failed" -ForegroundColor Red
        exit 1
    }
    $ran.Add("rust") | Out-Null

    # The renderer is part of the app, so its two gates belong here. Without
    # them `wind check` reports PASS while a renderer that does not compile has
    # never been seen by anything except CI's `ci-desktop-ui`.
    if ($SkipRenderer) {
        Write-Host "[test] renderer suite: NOT APPLICABLE (requested skip; Node pinned in apps\desktop-app\.nvmrc)"
    }
    else {
        Write-Host "== renderer: tsc --noEmit =="
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "test-frontend.ps1")
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[test][FAIL] desktop renderer suite failed" -ForegroundColor Red
            exit 1
        }
        $ran.Add("renderer") | Out-Null
    }

    if (-not $SkipDependency) {
        Write-Host "== dependency checks =="
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "check-deps.ps1") -SelfTest
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[test][FAIL] dependency checks failed" -ForegroundColor Red
            exit 1
        }
        $ran.Add("dependency") | Out-Null
    }

    Write-Host "== schema drift check =="
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "schema.ps1") -Directory "schemas"
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[test][FAIL] schema drift detected" -ForegroundColor Red
        exit 1
    }
    $ran.Add("schema") | Out-Null

    Write-Host "== capability catalog drift check =="
    & python (Join-Path $PSScriptRoot "generate-capability-catalog.py") --check
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[test][FAIL] capability catalog is stale; run scripts/generate-capability-catalog.py" -ForegroundColor Red
        exit 1
    }
    $ran.Add("catalog") | Out-Null

    Write-Host "== capability coverage check (P2.3) =="
    & python (Join-Path $PSScriptRoot "check-capability-coverage.py")
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[test][FAIL] a workspace member declares no capability, or a manifest crate reference dangles" -ForegroundColor Red
        exit 1
    }
    $ran.Add("capability-coverage") | Out-Null

    Write-Host "== offline benchmark tier boundaries =="
    & python (Join-Path $Root "evaluation/bench/runner/check_ci_tiers.py")
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[test][FAIL] benchmark tier configuration or refusal guard failed" -ForegroundColor Red
        exit 1
    }
    & python (Join-Path $Root "evaluation/bench/ci_tiers.py") --tier smoke --execute --runner python --out "target/bench-smoke.json"
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[test][FAIL] offline benchmark smoke failed" -ForegroundColor Red
        exit 1
    }
    $ran.Add("benchmark-smoke") | Out-Null

    foreach ($guard in @("check_parallel_baseline.py", "check_parity.py", "check_opencode_runner.py")) {
        & python (Join-Path $Root "evaluation/bench/runner/$guard")
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[test][FAIL] $guard" -ForegroundColor Red
            exit 1
        }
    }
    $ran.Add("benchmark-contracts") | Out-Null

    if (-not $SkipPython) {
        Write-Host "== uv run pytest =="
        & uv run --locked pytest
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[test][FAIL] Python contract/protocol suite failed" -ForegroundColor Red
            exit 1
        }
        $ran.Add("python") | Out-Null
    } else {
        Write-Host "[test] python suite: NOT APPLICABLE (requested skip; G05 owns production worker tests)"
    }

    Write-Host "[test] PASS (suites: $($ran -join ', '))"
    exit 0
}
finally {
    Pop-Location
}

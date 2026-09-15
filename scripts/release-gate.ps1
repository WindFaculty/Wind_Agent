<#
.SYNOPSIS
    Wind Agent CLI - Phase 17 Release Gate runner (wind_agent_v4.md).

.DESCRIPTION
    Executes the definitive release gate pipeline before tagging / releasing
    the Wind Agent CLI MVP:
      1. cargo fmt --all -- --check
      2. cargo clippy --workspace --all-targets --all-features -- -D warnings
      3. cargo build --workspace --locked
      4. cargo test --workspace --locked
      5. wind deps check
      6. wind schema check
      7. packaging release (scripts/package.ps1)
      8. Windows full acceptance suite (AC-01 through AC-14)

.PARAMETER SkipPackage
    Skip building and verifying the dist/ release zip.
#>
[CmdletBinding()]
param(
    [switch]$SkipPackage
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$Stopwatch = [System.Diagnostics.Stopwatch]::StartNew()

function Write-Section([string]$Text) {
    Write-Host ""
    Write-Host "============================================================" -ForegroundColor Cyan
    Write-Host "  $Text" -ForegroundColor Cyan
    Write-Host "============================================================" -ForegroundColor Cyan
}

function Run-GateStep([string]$Name, [scriptblock]$Action) {
    Write-Section $Name
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $Action
    $sw.Stop()
    Write-Host "[GATE:PASS] $Name ($([math]::Round($sw.Elapsed.TotalSeconds, 2))s)" -ForegroundColor Green
}

Push-Location $Root
try {
    Run-GateStep "1. Source formatting (cargo fmt)" {
        & cargo fmt --all -- --check
        if ($LASTEXITCODE -ne 0) { throw "cargo fmt failed" }
    }

    Run-GateStep "2. Workspace lints (cargo clippy -D warnings)" {
        & cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw "cargo clippy detected warnings or errors" }
    }

    Run-GateStep "3. Workspace build --locked" {
        & cargo build --workspace --locked
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    }

    Run-GateStep "4. Workspace test suite --locked" {
        & cargo test --workspace --locked --all-features
        if ($LASTEXITCODE -ne 0) { throw "workspace test suite failed" }
    }

    Run-GateStep "5. Architecture and dependency direction (wind deps check)" {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/check-deps.ps1") -SelfTest
        if ($LASTEXITCODE -ne 0) { throw "dependency check failed" }
    }

    Run-GateStep "6. Schema drift verification (wind schema check)" {
        & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/schema.ps1")
        if ($LASTEXITCODE -ne 0) { throw "schema drift check failed" }
    }

    if (-not $SkipPackage) {
        Run-GateStep "7. Release distribution packaging (scripts/package.ps1)" {
            $distDir = Join-Path $Root "dist"
            & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "scripts/package.ps1") -OutDir $distDir
            if ($LASTEXITCODE -ne 0) { throw "packaging failed" }
        }
    }

    Run-GateStep "8. Windows Acceptance Suite (P33 AC-01 -> AC-14)" {
        & cargo test -p wind-cli --test p33_windows_acceptance -- --nocapture
        if ($LASTEXITCODE -ne 0) { throw "Windows acceptance suite failed" }
    }

    $Stopwatch.Stop()
    $totalSec = [math]::Round($Stopwatch.Elapsed.TotalSeconds, 2)
    Write-Host ""
    Write-Host "============================================================" -ForegroundColor Green
    Write-Host "  WIND AGENT CLI MVP - RELEASE GATE PASSED (100% GREEN)     " -ForegroundColor Green
    Write-Host "  Total Duration: $totalSec s" -ForegroundColor Green
    Write-Host "============================================================" -ForegroundColor Green
    exit 0
}
catch {
    Write-Host ""
    Write-Host "[GATE:FAIL] $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}
finally {
    Pop-Location
}

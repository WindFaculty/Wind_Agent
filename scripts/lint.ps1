<#
.SYNOPSIS
    Format check + clippy lint for the WindAgent workspace.

.DESCRIPTION
    CI treats lint as blocking: rusty formatting and `-D warnings` clippy.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    Write-Host "[lint] cargo fmt --all -- --check"
    & cargo fmt --all -- --check
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[lint][FAIL] formatting differs; run: cargo fmt --all" -ForegroundColor Red
        exit 1
    }

    Write-Host "[lint] cargo clippy --workspace --all-targets --all-features -- -D warnings"
    & cargo clippy --workspace --all-targets --all-features -- -D warnings
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[lint][FAIL] clippy reported warnings or errors" -ForegroundColor Red
        exit 1
    }

    Write-Host "[lint] PASS"
    exit 0
}
finally {
    Pop-Location
}

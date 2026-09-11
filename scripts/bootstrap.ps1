<#
.SYNOPSIS
    WindAgent bootstrap: validate toolchains, then restore locked dependencies.

.DESCRIPTION
    Validation happens before any mutation: a missing tool fails with a clear
    reason and leaves the environment untouched (G01-01 BUILD-004/005).
    Idempotent: running twice must not corrupt the environment.

.NOTES
    Windows-first (PowerShell 5.1). Parameters exist so tests can simulate a
    missing toolchain without breaking the machine.
#>
[CmdletBinding()]
param(
    [string]$CargoCommand = "cargo",
    [string]$RustupCommand = "rustup",
    [string]$UvCommand = "uv",
    [string]$GitCommand = "git",
    [switch]$SkipPython,
    [switch]$SkipFetch
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$Failures = New-Object System.Collections.Generic.List[string]

function Write-Step([string]$Message) {
    Write-Host "[bootstrap] $Message"
}

function Fail([string]$Message) {
    $Failures.Add($Message) | Out-Null
    Write-Host "[bootstrap][FAIL] $Message" -ForegroundColor Red
}

function Test-CommandExists([string]$Name) {
    if ([string]::IsNullOrWhiteSpace($Name)) { return $false }
    if (Test-Path -LiteralPath $Name) { return $true }
    return [bool](Get-Command $Name -ErrorAction SilentlyContinue)
}

function Get-PinnedRustChannel {
    $toolchainFile = Join-Path $Root "rust-toolchain.toml"
    if (-not (Test-Path -LiteralPath $toolchainFile)) { return $null }
    $content = Get-Content -LiteralPath $toolchainFile -Raw
    $match = [regex]::Match($content, 'channel\s*=\s*"([^"]+)"')
    if ($match.Success) { return $match.Groups[1].Value }
    return $null
}

Write-Step "repository root: $Root"
$pinnedChannel = Get-PinnedRustChannel
if (-not $pinnedChannel) {
    Fail "rust-toolchain.toml is missing or does not pin a channel"
}

# ---- Toolchain validation (read-only) -------------------------------------
if (-not (Test-CommandExists $RustupCommand)) {
    Fail "rustup not found (command: $RustupCommand). Install from https://rustup.rs"
}

if (-not (Test-CommandExists $CargoCommand)) {
    Fail "cargo not found (command: $CargoCommand). Install the pinned Rust toolchain."
} elseif ($pinnedChannel) {
    $cargoVersion = (& $CargoCommand --version) 2>&1
    if ($LASTEXITCODE -ne 0) {
        Fail "cargo --version failed: $cargoVersion"
    } elseif ($cargoVersion -notmatch [regex]::Escape($pinnedChannel)) {
        Fail "cargo version '$cargoVersion' does not match pinned channel '$pinnedChannel'"
    } else {
        Write-Step "cargo OK: $cargoVersion"
    }
}

if (-not (Test-CommandExists $GitCommand)) {
    Fail "git not found (command: $GitCommand); repository operations require it"
} else {
    Write-Step "git OK: $((& $GitCommand --version) 2>&1)"
}

if (-not $SkipPython) {
    if (-not (Test-CommandExists $UvCommand)) {
        Fail "uv not found (command: $UvCommand). Install from https://docs.astral.sh/uv"
    } else {
        $uvVersion = (& $UvCommand --version) 2>&1
        if ($LASTEXITCODE -ne 0) {
            Fail "uv --version failed: $uvVersion"
        } else {
            Write-Step "uv OK: $uvVersion"
        }
        $python = (& $UvCommand python find 3.11) 2>&1
        if ($LASTEXITCODE -ne 0) {
            Fail "uv cannot find CPython 3.11 (pinned by pyproject.toml): $python"
        } else {
            Write-Step "python 3.11 OK: $python"
        }
    }
}

if ($Failures.Count -gt 0) {
    Write-Host "[bootstrap] environment is not ready; no configuration was changed" -ForegroundColor Red
    exit 1
}

# ---- Mutating steps (only after every check passed) ------------------------
if (-not $SkipFetch) {
    Write-Step "restoring locked Rust dependencies (cargo fetch --locked)"
    & $CargoCommand fetch --locked
    if ($LASTEXITCODE -ne 0) {
        Fail "cargo fetch --locked failed"
        exit 1
    }
}

if (-not $SkipPython) {
    Write-Step "restoring locked Python environment (uv sync --locked)"
    & $UvCommand sync --locked
    if ($LASTEXITCODE -ne 0) {
        Fail "uv sync --locked failed"
        exit 1
    }
}

Write-Step "bootstrap complete"
exit 0

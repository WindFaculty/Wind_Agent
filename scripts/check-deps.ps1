<#
.SYNOPSIS
    Dependency direction enforcement (G01-09 + P01 debt allowlist).

.DESCRIPTION
    Runs the `wind deps check` architecture checker against the real workspace
    with the `architecture-debt.toml` allowlist (existing debt passes, new
    violations fail) and, with -SelfTest, proves the violation fixture is
    still detected despite the allowlist (DEP-002).
#>
[CmdletBinding()]
param(
    [string]$Metadata,
    [switch]$SelfTest
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$Debt = Join-Path $Root "architecture-debt.toml"
Push-Location $Root
try {
    $arguments = @("run", "--quiet", "-p", "wind-cli", "--", "deps", "check", "--debt", $Debt)
    if ($Metadata) { $arguments += @("--metadata", $Metadata) }

    Write-Host "[deps] checking dependency direction (debt allowlist: architecture-debt.toml)"
    & cargo @arguments
    $workspaceExit = $LASTEXITCODE
    if ($workspaceExit -ne 0) {
        Write-Host "[deps][FAIL] new dependency violation detected" -ForegroundColor Red
        exit 1
    }

    if ($SelfTest) {
        Write-Host "[deps] self-test: violation fixture must fail the checker even with the allowlist"
        & cargo run --quiet -p wind-cli -- deps check --debt $Debt --metadata "tests/architecture/metadata.violation.json"
        $violationExit = $LASTEXITCODE
        if ($violationExit -eq 0) {
            Write-Host "[deps][FAIL] checker accepted a forbidden dependency fixture" -ForegroundColor Red
            exit 1
        }
        Write-Host "[deps] self-test PASS (violation fixture rejected)"
    }

    Write-Host "[deps] PASS"
    exit 0
}
finally {
    Pop-Location
}

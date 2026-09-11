<#
.SYNOPSIS
    Dependency direction enforcement (G01-09).

.DESCRIPTION
    Runs the `wind deps check` architecture checker against the real workspace
    and, with -SelfTest, proves the violation fixture is detected (DEP-002).
#>
[CmdletBinding()]
param(
    [string]$Metadata,
    [switch]$SelfTest
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    $arguments = @("run", "--quiet", "-p", "wind-cli", "--", "deps", "check")
    if ($Metadata) { $arguments += @("--metadata", $Metadata) }

    Write-Host "[deps] checking dependency direction"
    & cargo @arguments
    $workspaceExit = $LASTEXITCODE
    if ($workspaceExit -ne 0) {
        Write-Host "[deps][FAIL] dependency violation detected" -ForegroundColor Red
        exit 1
    }

    if ($SelfTest) {
        Write-Host "[deps] self-test: violation fixture must fail the checker"
        & cargo run --quiet -p wind-cli -- deps check --metadata "tests/architecture/metadata.violation.json"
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

<#
.SYNOPSIS
    Aggregate gate: lint + build + tests + dependency + schema.

.DESCRIPTION
    This is the acceptance entrypoint for G01-11. Suites are executed in
    dependency order and the first failure stops the run with a clear suite
    name.
#>
[CmdletBinding()]
param(
    [switch]$SkipPython,
    [switch]$SkipRenderer
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot

Write-Host "== wind check: lint =="
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "lint.ps1")
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "== wind check: build =="
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "build.ps1")
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "== wind check: tests =="
$testArguments = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", (Join-Path $PSScriptRoot "test.ps1"))
if ($SkipPython) { $testArguments += "-SkipPython" }
if ($SkipRenderer) { $testArguments += "-SkipRenderer" }
& powershell @testArguments
if ($LASTEXITCODE -ne 0) { exit 1 }

Write-Host "== wind check: CLI doctor =="
Push-Location $Root
try {
    & cargo run --quiet -p wind-cli -- --version
    if ($LASTEXITCODE -ne 0) { exit 1 }
    & cargo run --quiet -p wind-cli -- doctor
    if ($LASTEXITCODE -ne 0) { exit 1 }
}
finally {
    Pop-Location
}

Write-Host "[check] PASS"
exit 0

<#
.SYNOPSIS
    Canonical schema generation and drift check (G01-03 CONTRACT-004/005).

.PARAMETER Generate
    Regenerate committed schema artifacts in schemas/.

.PARAMETER Directory
    Schema directory to check (default: schemas/).
#>
[CmdletBinding(DefaultParameterSetName = "Check")]
param(
    [Parameter(ParameterSetName = "Generate")]
    [switch]$Generate,

    [Parameter(ParameterSetName = "Check")]
    [string]$Directory = "schemas"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    if ($Generate) {
        Write-Host "[schema] generating canonical schemas"
        & cargo run --quiet -p wind-cli -- schema generate
        exit $LASTEXITCODE
    }

    Write-Host "[schema] checking drift in $Directory"
    & cargo run --quiet -p wind-cli -- schema check --dir $Directory
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}

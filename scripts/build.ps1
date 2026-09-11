<#
.SYNOPSIS
    Build the WindAgent Rust workspace with locked dependencies.
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    if ($SkipBuild) {
        Write-Host "[build] skipping (validation-only invocation)"
        exit 0
    }
    $arguments = @("build", "--workspace", "--locked")
    if ($Release) { $arguments += "--release" }
    Write-Host "[build] cargo $($arguments -join ' ')"
    & cargo @arguments
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}

<#
.SYNOPSIS
    Launch WindAgent in dev mode (debug profile).

.DESCRIPTION
    Builds only the binaries the chosen target needs, then runs the binary from
    target\debug. The desktop app resolves wind-host.exe as a sibling of its own
    executable, so both are built before launch; wind-router is added only when a
    router config is present.

.PARAMETER Target
    app    - Tauri desktop shell (default); it spawns wind-host itself
    host   - control-plane host; defaults to --channel stable --workspace <repo>
    cli    - the `wind` CLI
    router - model router service

.EXAMPLE
    .\run.ps1
    .\run.ps1 -Target cli '--version'
    .\run.ps1 -Target cli 'doctor'
    .\run.ps1 -Target host '--channel' 'stable' '--workspace' 'D:\work'

    PowerShell 5.1 has no `--` argument terminator for scripts, so pass target
    flags as plain strings (or as one quoted string). PowerShell 7.3+ also
    accepts the usual `-- target --flag` form.
#>
[CmdletBinding()]
param(
    [ValidateSet('app', 'host', 'cli', 'router')]
    [string]$Target = 'app',

    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$AppArgs
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = $PSScriptRoot
$BinDir = Join-Path $Root "target\debug"

$packages = @(switch ($Target) {
    'app' { @('wind-desktop-app', 'wind-host') }
    'host' { @('wind-host') }
    'cli' { @('wind-cli') }
    'router' { @('wind-router') }
})
if ($Target -eq 'app' -and (Test-Path -LiteralPath (Join-Path $Root 'config\router.json'))) {
    $packages += 'wind-router'
}

$exeName = @{
    'app'    = 'wind-desktop-app'
    'host'   = 'wind-host'
    'cli'    = 'wind'
    'router' = 'wind-router'
}[$Target]

$effectiveArgs = [string[]]@()
if ($AppArgs) { $effectiveArgs = $AppArgs }
if ($Target -eq 'host' -and $effectiveArgs.Count -eq 0) {
    $effectiveArgs = @('--channel', 'stable', '--workspace', $Root)
}

Push-Location $Root
try {
    $buildArgs = @('build', '--locked')
    foreach ($package in $packages) { $buildArgs += @('-p', $package) }
    Write-Host "[run] cargo $($buildArgs -join ' ')"
    & cargo @buildArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $exe = Join-Path $BinDir "$exeName.exe"
    if (-not (Test-Path -LiteralPath $exe)) {
        throw "$exeName.exe was not produced in $BinDir"
    }

    Write-Host "[run] $exeName $($effectiveArgs -join ' ')"
    & $exe @effectiveArgs
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}

<#
.SYNOPSIS
    Launch WindAgent in dev mode (debug profile).

.DESCRIPTION
    Builds only the binaries the chosen target needs, then runs the binary from
    target\debug. The desktop app resolves wind-host.exe as a sibling of its own
    executable, so both are built before launch; wind-router is added only when a
    router config is present.

    -Target app also builds the renderer (apps\desktop-app\dist) first, because
    Tauri only honours `build.beforeBuildCommand` through the external `tauri`
    CLI and this script calls `cargo build` directly.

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
    # Tauri reads `build.beforeBuildCommand` only from the external `tauri` CLI,
    # and this script calls `cargo build` directly. Without this step the app
    # embeds the build.rs placeholder and opens a blank window - and the failure
    # only shows up after a full cargo build, so it runs first. Required, not
    # optional: the user is about to look at this window.
    if ($Target -eq 'app') {
        & powershell -NoProfile -File (Join-Path $Root 'scripts\build-frontend.ps1')
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    $buildArgs = @('build', '--locked')
    foreach ($package in $packages) { $buildArgs += @('-p', $package) }
    # `custom-protocol` is what makes `generate_context!` embed `dist`; with the
    # devUrl set in tauri.conf.json, omitting it produces a binary with no
    # assets and therefore a blank window. Applies to the app only - wind-host
    # and wind-router do not depend on tauri.
    if ($Target -eq 'app') { $buildArgs += @('--features', 'custom-protocol') }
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

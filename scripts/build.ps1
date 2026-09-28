<#
.SYNOPSIS
    Build the WindAgent Rust workspace with locked dependencies.

.DESCRIPTION
    The desktop renderer is built first when Node is available. Tauri reads
    `build.beforeBuildCommand` only from the external `tauri` CLI, and this
    script calls `cargo build` directly, so without this step wind-desktop-app
    embeds the build.rs placeholder. The frontend step degrades to a warning
    rather than failing, because the rest of the workspace does not need Node;
    see build-frontend.ps1.

    wind-desktop-app is then rebuilt with `--features custom-protocol`, which is
    what makes the binary embed the renderer at all rather than open blank.

    Between the two, write-digest-sidecars.ps1 writes a `<executable>.sha256`
    sidecar for every plugin named in config\integrations.toml. The runtime
    refuses to launch a plugin that has no digest pin, and the config carries
    none on purpose, so this step is what makes the integration plugins
    launchable at all. A plugin that did not build is reported and skipped, not
    treated as a build failure.

.PARAMETER SkipFrontend
    Do not touch the renderer at all. wind-desktop-app.exe then embeds whatever
    apps\desktop-app\dist already holds.
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$SkipBuild,
    [switch]$SkipFrontend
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
    if (-not $SkipFrontend) {
        # No execution-policy override here, unlike the sibling calls in
        # check.ps1 and test.ps1. It is not needed: this script only runs at all
        # on a machine whose policy already permits local scripts, and
        # scripts/check.ps1 - which does pass the flag - sets
        # $env:PSExecutionPolicyPreference, which a child process inherits.
        & powershell -NoProfile -File (Join-Path $PSScriptRoot "build-frontend.ps1") -Optional
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[build][FAIL] frontend build failed" -ForegroundColor Red
            exit 1
        }
    }

    $arguments = @("build", "--workspace", "--locked")
    if ($Release) { $arguments += "--release" }
    Write-Host "[build] cargo $($arguments -join ' ')"
    & cargo @arguments
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    # The digest sidecar for every plugin named in config\integrations.toml. It
    # lives here, right after the workspace build, because the sidecar is a build
    # output: it must be rewritten on every build, since it pins bytes that the
    # build just changed. `PluginConfig::launch_spec` requires a digest pin and
    # the config deliberately sets none (a literal digest rots on every rebuild),
    # so without this the integration plugins fail closed and read UNAVAILABLE.
    # It runs before the wind-desktop-app rebuild below, which cannot change a
    # plugin binary: that command only rebuilds the desktop app, so the plugin
    # bytes are already final here.
    #
    # The same no-execution-policy-override reasoning as build-frontend.ps1 above
    # applies - it runs only where the policy already permits local scripts.
    & powershell -NoProfile -File (Join-Path $PSScriptRoot "write-digest-sidecars.ps1")
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[build][FAIL] digest sidecar step failed" -ForegroundColor Red
        exit 1
    }

    # `wind-desktop-app` is rebuilt last, with `--features custom-protocol`.
    # That feature is what makes `generate_context!` embed `dist` at all: an
    # empty `devUrl` in tauri.conf.json sends the non-embed branch down
    # `EmbeddedAssets::default()` (tauri-codegen context.rs), so a plain
    # workspace build yields a desktop binary with no assets - a blank window
    # that no `dist` content can rescue. It cannot be applied to the whole
    # selection, because the other members do not depend on `tauri`, and it must
    # come last because toggling a feature rebuilds the crate - running the
    # workspace build afterwards would overwrite this binary with the empty one.
    $desktopArguments = @("build", "--locked", "-p", "wind-desktop-app", "--features", "custom-protocol")
    if ($Release) { $desktopArguments += "--release" }
    Write-Host "[build] cargo $($desktopArguments -join ' ')"
    & cargo @desktopArguments
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}

<#
.SYNOPSIS
    Build the desktop renderer (React + Vite) into apps\desktop-app\dist.

.DESCRIPTION
    Tauri only reads `build.beforeBuildCommand` from the external `tauri` CLI:
    `tauri-codegen` hardcodes it to `None` (tauri-utils config.rs), and this
    repo's entrypoints call `cargo build` directly. Anything that produces a
    wind-desktop-app.exe therefore has to run this script first, or the binary
    embeds whatever `dist` happened to contain.

    `apps\desktop-app\build.rs` creates a placeholder `dist\index.html` when the
    directory is missing, so a missing frontend degrades into a window that says
    "frontend not built" instead of a compile-time panic. That placeholder is
    what makes a Node-less `cargo build` possible at all - which in turn means a
    silent skip here would ship a blank app. Hence the default is Required.

.PARAMETER Optional
    Degrade instead of failing when npm is unavailable. The caller must surface
    the warning; the resulting binary opens to the placeholder page.

.EXAMPLE
    .\scripts\build-frontend.ps1
    .\scripts\build-frontend.ps1 -Optional
#>
[CmdletBinding()]
param(
    [switch]$Optional
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$AppDir = Join-Path $Root "apps\desktop-app"

if (-not (Test-Path -LiteralPath (Join-Path $AppDir "package.json"))) {
    Write-Host "[frontend] apps\desktop-app\package.json not found; nothing to build"
    exit 0
}

$npm = Get-Command npm -ErrorAction SilentlyContinue
if ($null -eq $npm) {
    $message = @"
[frontend] `npm` is not on PATH, so the renderer cannot be built.
            wind-desktop-app.exe would embed the build.rs placeholder and open a
            blank window. Install the Node version pinned in apps\desktop-app\.nvmrc,
            or pass -Optional if a blank window is acceptable.
"@
    if ($Optional) {
        Write-Warning $message
        exit 0
    }
    Write-Host $message -ForegroundColor Red
    exit 1
}

Push-Location $AppDir
try {
    if (-not (Test-Path -LiteralPath (Join-Path $AppDir "node_modules"))) {
        Write-Host "[frontend] node_modules missing; running npm ci"
        & npm ci --no-audit --no-fund
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[frontend][FAIL] npm ci failed" -ForegroundColor Red
            exit 1
        }
    }

    Write-Host "[frontend] npm run build"
    & npm run build
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[frontend][FAIL] npm run build failed" -ForegroundColor Red
        exit 1
    }
    exit 0
}
finally {
    Pop-Location
}

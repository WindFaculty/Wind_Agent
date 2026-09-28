<#
.SYNOPSIS
    Run the desktop renderer's gates: tsc --noEmit, then vitest.

.DESCRIPTION
    The mirror of build-frontend.ps1, for the same reason and with the same
    posture. The renderer is half of `wind-desktop-app`, so its compiler and its
    tests belong in the repo's own test entrypoint; otherwise `scripts/test.ps1`
    and `scripts/check.ps1` report PASS without ever having looked at it, and
    the only thing that notices is CI's `ci-desktop-ui` job.

    Fail-closed: a missing npm is a failure, not a skip. build-frontend.ps1
    argues the same point for the build -- a silent skip there ships a blank
    window, and a silent skip here reports a green gate for an app that cannot
    render. Callers on a Node-less machine pass -SkipRenderer, and the skip is
    printed.

.EXAMPLE
    .\scripts\test-frontend.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$AppDir = Join-Path $Root "apps\desktop-app"

if (-not (Test-Path -LiteralPath (Join-Path $AppDir "package.json"))) {
    Write-Host "[frontend-test] apps\desktop-app\package.json not found; renderer suite does not exist"
    exit 0
}

$npm = Get-Command npm -ErrorAction SilentlyContinue
if ($null -eq $npm) {
    Write-Host @"
[frontend-test] `npm` is not on PATH, so the renderer cannot be type-checked or tested.
               Install the Node version pinned in apps\desktop-app\.nvmrc, or run
               scripts\test.ps1 -SkipRenderer and accept that the renderer is unchecked.
"@ -ForegroundColor Red
    exit 1
}

Push-Location $AppDir
try {
    if (-not (Test-Path -LiteralPath (Join-Path $AppDir "node_modules"))) {
        Write-Host "[frontend-test] node_modules missing; running npm ci"
        & npm ci --no-audit --no-fund
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[frontend-test][FAIL] npm ci failed" -ForegroundColor Red
            exit 1
        }
    }

    Write-Host "[frontend-test] npm run typecheck"
    & npm run typecheck
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[frontend-test][FAIL] tsc --noEmit reported errors" -ForegroundColor Red
        exit 1
    }

    Write-Host "[frontend-test] npm test"
    & npm test
    if ($LASTEXITCODE -ne 0) {
        Write-Host "[frontend-test][FAIL] vitest reported failures" -ForegroundColor Red
        exit 1
    }
    exit 0
}
finally {
    Pop-Location
}

# Start WindAgent Desktop in Dev mode. Use -Bootstrap to refresh dependencies.
[CmdletBinding()]
param([switch]$Bootstrap)

$ErrorActionPreference = 'Stop'
$originalPath = $env:Path
Push-Location -LiteralPath $PSScriptRoot
try {
    # Make the same Bun available to the nested package scripts.
    $localBin = Join-Path $PSScriptRoot '.tools\node_modules\bun\bin'
    if (Test-Path -LiteralPath (Join-Path $localBin 'bun.exe') -PathType Leaf) {
        $env:Path = "$localBin;$originalPath"
    }
    $bun = Get-Command bun.exe -CommandType Application -ErrorAction SilentlyContinue
    if (-not $bun) {
        $package = (Get-Content -LiteralPath package.json -Raw | ConvertFrom-Json).packageManager
        throw "Bun is missing. From the repo root, run: npm.cmd install --prefix .tools --no-save --package-lock=false $package"
    }

    # Bun can install Vite in the desktop workspace or hoist it to the root.
    $hasVite = (Test-Path -LiteralPath 'apps\desktop\node_modules\vite\package.json' -PathType Leaf) -or
               (Test-Path -LiteralPath 'node_modules\vite\package.json' -PathType Leaf)
    if ($Bootstrap -or -not $hasVite) {
        & $bun.Source run bootstrap
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } else {
        # New source can need packages that an older install lacks; this is instant when nothing changed.
        & $bun.Source install --frozen-lockfile
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    & $bun.Source run dev
    exit $LASTEXITCODE
} finally {
    $env:Path = $originalPath
    Pop-Location
}

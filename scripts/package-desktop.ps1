$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$appDir = Join-Path $repoRoot "apps\desktop-app"
$binariesDir = Join-Path $appDir "binaries"
$targetLine = & rustc -vV | Where-Object { $_ -match "^host:\s+" } | Select-Object -First 1
if (-not $targetLine) {
    throw "Could not determine the Rust host target from rustc -vV."
}
$targetTriple = ($targetLine -replace "^host:\s+", "").Trim()
$exeSuffix = if ($targetTriple -match "windows") { ".exe" } else { "" }
if (-not (Get-Command cargo-tauri -ErrorAction SilentlyContinue)) {
    throw "Install Tauri CLI v2 (`cargo install tauri-cli --version '^2'`) before packaging."
}

Push-Location $repoRoot
try {
    & cargo build --locked --release -p wind-host -p wind-router
    if ($LASTEXITCODE -ne 0) {
        throw "Release build of the host services failed."
    }

    New-Item -ItemType Directory -Path $binariesDir -Force | Out-Null
    foreach ($name in @("wind-host", "wind-router")) {
        $source = Join-Path $repoRoot "target\release\$name$exeSuffix"
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "Required sidecar was not built: $source"
        }
        $destination = Join-Path $binariesDir "$name-$targetTriple$exeSuffix"
        Copy-Item -LiteralPath $source -Destination $destination -Force
    }

    Push-Location $appDir
    try {
        & cargo tauri build --bundles nsis --target $targetTriple --config tauri.package.conf.json
        if ($LASTEXITCODE -ne 0) {
            throw "Tauri NSIS bundle build failed."
        }
    }
    finally {
        Pop-Location
    }
}
finally {
    Pop-Location
}

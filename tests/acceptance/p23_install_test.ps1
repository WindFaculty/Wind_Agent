<#
.SYNOPSIS
    P23 acceptance: user-scope install/uninstall of wind.exe.

.DESCRIPTION
    Runs scripts/install.ps1 and scripts/uninstall.ps1 against an isolated
    temporary install root and config directory with -PathScope Process, so the
    real user PATH is never modified. Asserts:

      * release binary exists (built on demand unless -SkipBuild);
      * install is idempotent (same PATH entry once, same config hash);
      * install root layout (bin/logs/cache/versions) and global default config;
      * the installed binary runs (`wind --version`) and doctor passes;
      * workspace state (<project>\.wind) is never touched;
      * uninstall removes the PATH entry and files, keeps the global config;
      * uninstall is idempotent; -KeepData preserves logs/cache/versions.

.PARAMETER WindExe
    wind.exe to install; defaults to <repo>\target\release\wind.exe.

.PARAMETER SkipBuild
    Fail instead of building the release binary when it is missing.
#>
[CmdletBinding()]
param(
    [string]$WindExe,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Write-Step([string]$Message) {
    Write-Host "[p23] $Message"
}

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw "FAIL: $Message" }
}

$scriptRoot = $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($scriptRoot)) {
    $scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
}
$repoRoot = Split-Path -Parent (Split-Path -Parent $scriptRoot)

$installScript = Join-Path $repoRoot "scripts\install.ps1"
$uninstallScript = Join-Path $repoRoot "scripts\uninstall.ps1"
Assert-True (Test-Path -LiteralPath $installScript) "missing scripts\install.ps1"
Assert-True (Test-Path -LiteralPath $uninstallScript) "missing scripts\uninstall.ps1"

if ([string]::IsNullOrWhiteSpace($WindExe)) {
    $WindExe = Join-Path $repoRoot "target\release\wind.exe"
}
if (-not (Test-Path -LiteralPath $WindExe -PathType Leaf)) {
    if ($SkipBuild) { throw "FAIL: wind.exe not found: $WindExe" }
    Write-Step "building release binary: cargo build -p wind-cli --release --locked"
    Push-Location $repoRoot
    try {
        & cargo build -p wind-cli --release --locked
        Assert-True ($LASTEXITCODE -eq 0) "release build failed (exit $LASTEXITCODE)"
    }
    finally {
        Pop-Location
    }
}
Assert-True (Test-Path -LiteralPath $WindExe -PathType Leaf) "wind.exe missing after build: $WindExe"

function Get-PathEntryCount {
    param([string]$Directory)
    $normalized = $Directory.TrimEnd('\')
    return @($env:Path.Split(';') | Where-Object { $_.TrimEnd('\') -ieq $normalized }).Count
}

$tempRoot = Join-Path $env:TEMP ("wind-p23-" + [guid]::NewGuid().ToString("N"))
$installRoot = Join-Path $tempRoot "WindAgent"
$binDir = Join-Path $installRoot "bin"
$globalConfigDir = Join-Path $tempRoot "global-config"
$workspace = Join-Path $tempRoot "workspace"
$sentinel = Join-Path $workspace ".wind\state\sentinel.txt"

try {
    New-Item -ItemType Directory -Path (Join-Path $workspace ".wind\state") -Force | Out-Null
    Set-Content -LiteralPath $sentinel -Value "workspace state survives install and uninstall" -Encoding ASCII

    Push-Location $workspace
    try {
        # ---- install --------------------------------------------------------
        Write-Step "install (process PATH, isolated config)"
        & $installScript -Source $WindExe -InstallRoot $installRoot -PathScope Process -GlobalConfigDir $globalConfigDir
        Assert-True ($LASTEXITCODE -eq 0) "install.ps1 exit $LASTEXITCODE"

        $installed = Join-Path $binDir "wind.exe"
        Assert-True (Test-Path -LiteralPath $installed -PathType Leaf) "installed wind.exe missing"
        foreach ($name in @("bin", "logs", "cache", "versions")) {
            Assert-True (Test-Path -LiteralPath (Join-Path $installRoot $name) -PathType Container) "install root missing $name"
        }
        Assert-True ((Get-PathEntryCount $binDir) -eq 1) "process PATH must contain $binDir exactly once"

        $configPath = Join-Path $globalConfigDir "wind.toml"
        Assert-True (Test-Path -LiteralPath $configPath -PathType Leaf) "default global config missing"
        $configText = Get-Content -LiteralPath $configPath -Raw -Encoding UTF8
        Assert-True ($configText.Contains("config_version = 1")) "default global config lacks config_version"

        & $installed --version | Out-Null
        Assert-True ($LASTEXITCODE -eq 0) "installed wind --version failed (exit $LASTEXITCODE)"

        $configHash = (Get-FileHash -LiteralPath $configPath -Algorithm SHA256).Hash

        # ---- install again: idempotent -------------------------------------
        Write-Step "install again (idempotence)"
        & $installScript -Source $WindExe -InstallRoot $installRoot -PathScope Process -GlobalConfigDir $globalConfigDir
        Assert-True ($LASTEXITCODE -eq 0) "second install.ps1 exit $LASTEXITCODE"
        Assert-True ((Get-PathEntryCount $binDir) -eq 1) "process PATH duplicated after re-install"
        Assert-True ((Get-FileHash -LiteralPath $configPath -Algorithm SHA256).Hash -eq $configHash) "default config changed on re-install"

        # ---- workspace safety ----------------------------------------------
        Assert-True (Test-Path -LiteralPath $sentinel -PathType Leaf) "workspace .wind sentinel removed by install"
        $workspaceEntries = @(Get-ChildItem -LiteralPath $workspace -Force)
        Assert-True ($workspaceEntries.Count -eq 1 -and $workspaceEntries[0].Name -eq ".wind") "install wrote outside <project>\.wind"

        # ---- uninstall ------------------------------------------------------
        Write-Step "uninstall"
        & $uninstallScript -InstallRoot $installRoot -PathScope Process
        Assert-True ($LASTEXITCODE -eq 0) "uninstall.ps1 exit $LASTEXITCODE"
        Assert-True (-not (Test-Path -LiteralPath $binDir)) "bin directory still present after uninstall"
        Assert-True (-not (Test-Path -LiteralPath $installRoot)) "install root still present after uninstall"
        Assert-True ((Get-PathEntryCount $binDir) -eq 0) "process PATH still contains $binDir after uninstall"
        Assert-True (Test-Path -LiteralPath $configPath -PathType Leaf) "global config must be preserved by default"
        Assert-True (Test-Path -LiteralPath $sentinel -PathType Leaf) "workspace .wind sentinel removed by uninstall"

        # ---- uninstall again: idempotent -----------------------------------
        Write-Step "uninstall again (idempotence)"
        & $uninstallScript -InstallRoot $installRoot -PathScope Process
        Assert-True ($LASTEXITCODE -eq 0) "second uninstall.ps1 exit $LASTEXITCODE"

        # ---- -KeepData ------------------------------------------------------
        Write-Step "install + uninstall -KeepData"
        & $installScript -Source $WindExe -InstallRoot $installRoot -PathScope Process -GlobalConfigDir $globalConfigDir -SkipDoctor
        Assert-True ($LASTEXITCODE -eq 0) "install.ps1 (-SkipDoctor) exit $LASTEXITCODE"
        $marker = Join-Path $installRoot "logs\keep.txt"
        Set-Content -LiteralPath $marker -Value "keep" -Encoding ASCII
        & $uninstallScript -InstallRoot $installRoot -PathScope Process -KeepData
        Assert-True ($LASTEXITCODE -eq 0) "uninstall.ps1 -KeepData exit $LASTEXITCODE"
        Assert-True (-not (Test-Path -LiteralPath $binDir)) "bin directory still present after -KeepData uninstall"
        Assert-True (Test-Path -LiteralPath $installRoot -PathType Container) "-KeepData removed the install root"
        Assert-True (Test-Path -LiteralPath $marker -PathType Leaf) "-KeepData removed logs"

        # ---- -RemoveGlobalConfig -------------------------------------------
        Assert-True (Test-Path -LiteralPath $configPath -PathType Leaf) "global config missing before -RemoveGlobalConfig"
        & $uninstallScript -InstallRoot $installRoot -PathScope Process -GlobalConfigDir $globalConfigDir -RemoveGlobalConfig
        Assert-True ($LASTEXITCODE -eq 0) "uninstall.ps1 -RemoveGlobalConfig exit $LASTEXITCODE"
        Assert-True (-not (Test-Path -LiteralPath $configPath)) "-RemoveGlobalConfig kept the global config"
    }
    finally {
        Pop-Location
    }
}
finally {
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force
    }
}

Write-Output "PASS: P23 install/uninstall (layout, PATH, idempotence, config, workspace safety)."

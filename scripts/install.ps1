<#
.SYNOPSIS
    Install wind.exe into %LOCALAPPDATA%\WindAgent\bin and expose it on PATH.

.DESCRIPTION
    P23 user-scope installation: no Administrator required, no machine-wide
    changes, idempotent and safe to re-run. Steps:

      1. resolve and validate the wind.exe to install (release package next to
         this script, repository target\release, cargo bin, or -Source);
      2. detect the Windows architecture and the PE machine of the binary;
      3. copy it to <InstallRoot>\bin\wind.exe (skip when already identical);
      4. add <InstallRoot>\bin to PATH (User by default);
      5. create the default global config wind.toml when missing (the runtime
         global layer; secrets never belong there);
      6. run `wind doctor` as a post-install smoke test; a root that is not
         configured yet is reported for onboarding (`wind setup`) instead of
         failing the installation.

    Workspace state stays inside each project at <project>\.wind. The installer
    writes only under the install root, the global config directory and the
    user PATH value.

.PARAMETER Source
    Path to wind.exe or to a directory containing wind.exe.

.PARAMETER InstallRoot
    Install root; defaults to %LOCALAPPDATA%\WindAgent.

.PARAMETER PathScope
    User (default) | Process | None. User persists for new terminals; Process
    only updates the current process (used by the acceptance test).

.PARAMETER GlobalConfigDir
    Directory for the default global wind.toml. Defaults to
    $env:WIND_GLOBAL_CONFIG_DIR or %APPDATA%\WindAgent\config.

.PARAMETER Force
    Re-copy even when the installed binary already matches the source hash.

.PARAMETER SkipConfig
    Do not create the default global config.

.PARAMETER SkipDoctor
    Do not run the post-install doctor smoke test.
#>
[CmdletBinding()]
param(
    [string]$Source,
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA "WindAgent"),
    [ValidateSet("User", "Process", "None")]
    [string]$PathScope = "User",
    [string]$GlobalConfigDir,
    [switch]$Force,
    [switch]$SkipConfig,
    [switch]$SkipDoctor
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Write-Step([string]$Message) {
    Write-Host "[install] $Message"
}

function Fail([string]$Message) {
    Write-Host "[install][FAIL] $Message" -ForegroundColor Red
    exit 1
}

function Resolve-WindSource {
    param([string]$Explicit)

    if (-not [string]::IsNullOrWhiteSpace($Explicit)) {
        if (Test-Path -LiteralPath $Explicit -PathType Container) {
            $candidate = Join-Path $Explicit "wind.exe"
        } else {
            $candidate = $Explicit
        }
        if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            Fail "wind.exe not found at -Source path: $candidate"
        }
        return (Resolve-Path -LiteralPath $candidate).Path
    }

    $packageRoot = Split-Path -Parent $PSScriptRoot
    $candidates = @(
        (Join-Path $PSScriptRoot "wind.exe"),
        (Join-Path $packageRoot "target\release\wind.exe"),
        (Join-Path $env:USERPROFILE ".cargo\bin\wind.exe")
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    Fail "wind.exe not found. Build it with 'cargo build -p wind-cli --release --locked' or pass -Source <path>."
}

function Get-PeMachine {
    param([string]$Path)

    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $reader = New-Object System.IO.BinaryReader($stream)
        $stream.Seek(0x3C, [System.IO.SeekOrigin]::Begin) | Out-Null
        $peOffset = $reader.ReadInt32()
        $stream.Seek($peOffset, [System.IO.SeekOrigin]::Begin) | Out-Null
        if ($reader.ReadUInt32() -ne 0x00004550) {
            return "unknown"
        }
        switch ($reader.ReadUInt16()) {
            0x8664 { return "x64" }
            0xAA64 { return "arm64" }
            0x014C { return "x86" }
            default { return "unknown" }
        }
    }
    finally {
        $stream.Dispose()
    }
}

function Add-DirectoryToPath {
    param(
        [string]$Directory,
        [string]$Scope
    )

    $normalized = $Directory.TrimEnd('\')

    if ($Scope -eq "Process") {
        foreach ($entry in $env:Path.Split(';')) {
            if ($entry.TrimEnd('\') -ieq $normalized) {
                Write-Step "process PATH already contains $Directory"
                return
            }
        }
        $env:Path = $env:Path.TrimEnd(';') + ";" + $Directory
        Write-Step "added to process PATH: $Directory"
        return
    }

    $raw = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not [string]::IsNullOrWhiteSpace($raw)) {
        foreach ($entry in $raw.Split(';')) {
            if ($entry.TrimEnd('\') -ieq $normalized) {
                Write-Step "User PATH already contains $Directory"
                return
            }
        }
    }
    if ([string]::IsNullOrWhiteSpace($raw)) {
        $newValue = $Directory
    } else {
        $newValue = $raw.TrimEnd(';') + ";" + $Directory
    }
    [Environment]::SetEnvironmentVariable("Path", $newValue, "User")
    Write-Step "added to User PATH: $Directory (open a new terminal to use it)"
}

function New-DefaultGlobalConfig {
    param([string]$Directory)

    if ([string]::IsNullOrWhiteSpace($Directory)) {
        Write-Step "global config directory not resolvable; skipping default config"
        return
    }
    $configPath = Join-Path $Directory "wind.toml"
    if (Test-Path -LiteralPath $configPath) {
        Write-Step "global config already present: $configPath"
        return
    }
    New-Item -ItemType Directory -Path $Directory -Force | Out-Null
    $content = @"
# WindAgent global configuration (created by scripts/install.ps1).
# Layer order: defaults -> global -> workspace -> profile -> environment -> CLI.
# Workspace overrides live in <project>\config\wind.toml.
# Never store API keys or tokens here: use credential references (env://, secret://).
config_version = 1
"@
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($configPath, $content, $utf8NoBom)
    Write-Step "created default global config: $configPath"
}

# ---- 1. Resolve and validate the source binary ------------------------------
$sourcePath = Resolve-WindSource -Explicit $Source
try {
    $versionOutput = & $sourcePath --version 2>&1
}
catch {
    Fail "cannot execute $sourcePath --version: $_"
}
if ($LASTEXITCODE -ne 0) {
    Fail "source binary failed '--version' (exit $LASTEXITCODE): $versionOutput"
}
Write-Step "source: $sourcePath"
Write-Step "version: $versionOutput"

# ---- 2. Architecture --------------------------------------------------------
if ($env:PROCESSOR_ARCHITECTURE -eq "x86" -and [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) {
    Fail "32-bit Windows is not supported; WindAgent requires x64"
}
$osArch = $env:PROCESSOR_ARCHITECTURE
if (-not [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) {
    $osArch = $env:PROCESSOR_ARCHITEW6432
}
$binaryArch = Get-PeMachine -Path $sourcePath
Write-Step "architecture: os=$osArch binary=$binaryArch"
if ($binaryArch -eq "x86") {
    Fail "the source binary is 32-bit; WindAgent ships x64"
}
if ($binaryArch -eq "unknown") {
    Fail "cannot determine the PE architecture of $sourcePath"
}

# ---- 3. Install root layout -------------------------------------------------
$binDir = Join-Path $InstallRoot "bin"
$target = Join-Path $binDir "wind.exe"
foreach ($name in @("bin", "logs", "cache", "versions")) {
    New-Item -ItemType Directory -Path (Join-Path $InstallRoot $name) -Force | Out-Null
}

$copy = $true
if ((Test-Path -LiteralPath $target) -and (-not $Force)) {
    $sourceHash = (Get-FileHash -LiteralPath $sourcePath -Algorithm SHA256).Hash
    $targetHash = (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash
    if ($sourceHash -eq $targetHash) {
        Write-Step "already up to date: $target"
        $copy = $false
    }
}
if ($copy) {
    try {
        Copy-Item -LiteralPath $sourcePath -Destination $target -Force
    }
    catch {
        Fail "cannot write $target (is wind.exe running?): $_"
    }
    Write-Step "installed: $target"
}

# ---- 4. PATH ----------------------------------------------------------------
if ($PathScope -eq "None") {
    Write-Step "PATH update skipped (-PathScope None)"
} else {
    Add-DirectoryToPath -Directory $binDir -Scope $PathScope
}

# ---- 5. Default global config ----------------------------------------------
if (-not $SkipConfig) {
    if ([string]::IsNullOrWhiteSpace($GlobalConfigDir)) {
        if (-not [string]::IsNullOrWhiteSpace($env:WIND_GLOBAL_CONFIG_DIR)) {
            $GlobalConfigDir = $env:WIND_GLOBAL_CONFIG_DIR
        } elseif (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
            $GlobalConfigDir = Join-Path (Join-Path $env:APPDATA "WindAgent") "config"
        }
    }
    New-DefaultGlobalConfig -Directory $GlobalConfigDir
}

# ---- 6. Post-install smoke test --------------------------------------------
if (-not $SkipDoctor) {
    Write-Step "running post-install doctor (workspace: $InstallRoot)"
    $doctorJson = & $target --workspace $InstallRoot --json doctor 2>$null | Out-String
    $doctorExit = $LASTEXITCODE
    if ($doctorExit -eq 0) {
        Write-Step "post-install doctor: READY"
    }
    else {
        # A fresh install root has no provider yet: doctor fails on `providers`
        # until `wind setup` runs. That is onboarding, not an install failure;
        # any other failing check still aborts the installation.
        $unconfigured = $false
        try {
            $report = $doctorJson | ConvertFrom-Json
            $names = @($report.checks.PSObject.Properties |
                    Where-Object { $_.Value -eq "fail" } |
                    ForEach-Object { $_.Name })
            $unconfigured = ($names.Count -gt 0) -and
                (@($names | Where-Object { $_ -ne "providers" -and $_ -ne "provider_credential" }).Count -eq 0)
        }
        catch {
            $unconfigured = $false
        }
        if ($unconfigured) {
            Write-Step "wind is installed but not configured yet; run 'wind setup' to finish onboarding"
        }
        else {
            Fail "post-install doctor failed (exit $doctorExit): $doctorJson"
        }
    }
}

Write-Step "done; verify with 'wind --version' in a new terminal"
exit 0

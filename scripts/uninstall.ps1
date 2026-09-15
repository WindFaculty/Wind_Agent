<#
.SYNOPSIS
    Remove the user-scope WindAgent installation created by scripts/install.ps1.

.DESCRIPTION
    Reverses install.ps1 for the invoking user:

      1. removes <InstallRoot>\bin from PATH (User by default);
      2. removes <InstallRoot>\bin\wind.exe;
      3. removes the rest of the install root unless -KeepData.

    Workspace state (<project>\.wind) is never touched: it belongs to each
    project, not to the installation. The global config
    (%APPDATA%\WindAgent\config\wind.toml) is preserved unless
    -RemoveGlobalConfig is passed.

.PARAMETER InstallRoot
    Install root; defaults to %LOCALAPPDATA%\WindAgent.

.PARAMETER PathScope
    User (default) | Process | None.

.PARAMETER GlobalConfigDir
    Directory of the default global wind.toml, used only with
    -RemoveGlobalConfig. Defaults to $env:WIND_GLOBAL_CONFIG_DIR or
    %APPDATA%\WindAgent\config.

.PARAMETER KeepData
    Keep logs, cache, versions and any other files under the install root;
    only bin\wind.exe is removed.

.PARAMETER RemoveGlobalConfig
    Also remove the installer-created default %APPDATA%\WindAgent\config\wind.toml.
#>
[CmdletBinding()]
param(
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA "WindAgent"),
    [ValidateSet("User", "Process", "None")]
    [string]$PathScope = "User",
    [string]$GlobalConfigDir,
    [switch]$KeepData,
    [switch]$RemoveGlobalConfig
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Write-Step([string]$Message) {
    Write-Host "[uninstall] $Message"
}

function Fail([string]$Message) {
    Write-Host "[uninstall][FAIL] $Message" -ForegroundColor Red
    exit 1
}

function Remove-DirectoryFromPath {
    param(
        [string]$Directory,
        [string]$Scope
    )

    $normalized = $Directory.TrimEnd('\')

    if ($Scope -eq "Process") {
        $entries = @($env:Path.Split(';'))
        $matched = @($entries | Where-Object { $_.TrimEnd('\') -ieq $normalized })
        if ($matched.Count -eq 0) {
            Write-Step "process PATH does not contain $Directory"
            return
        }
        $kept = @($entries | Where-Object { $_.TrimEnd('\') -ine $normalized -and -not [string]::IsNullOrWhiteSpace($_) })
        $env:Path = ($kept -join ';')
        Write-Step "removed from process PATH: $Directory"
        return
    }

    $raw = [Environment]::GetEnvironmentVariable("Path", "User")
    if ([string]::IsNullOrWhiteSpace($raw)) {
        Write-Step "User PATH is empty; nothing to remove"
        return
    }
    $entries = @($raw.Split(';'))
    $matched = @($entries | Where-Object { $_.TrimEnd('\') -ieq $normalized })
    if ($matched.Count -eq 0) {
        Write-Step "User PATH does not contain $Directory"
        return
    }
    $kept = @($entries | Where-Object { $_.TrimEnd('\') -ine $normalized -and -not [string]::IsNullOrWhiteSpace($_) })
    [Environment]::SetEnvironmentVariable("Path", ($kept -join ';'), "User")
    Write-Step "removed from User PATH: $Directory (open a new terminal to refresh)"
}

# ---- 1. PATH ----------------------------------------------------------------
$binDir = Join-Path $InstallRoot "bin"
if ($PathScope -eq "None") {
    Write-Step "PATH update skipped (-PathScope None)"
} else {
    Remove-DirectoryFromPath -Directory $binDir -Scope $PathScope
}

# ---- 2. Files ---------------------------------------------------------------
if (Test-Path -LiteralPath $binDir) {
    try {
        Remove-Item -LiteralPath $binDir -Recurse -Force
    }
    catch {
        Fail "cannot remove $binDir (is wind.exe running?): $_"
    }
    Write-Step "removed: $binDir"
} else {
    Write-Step "nothing to remove at $binDir"
}

if ($KeepData) {
    Write-Step "keeping install data under $InstallRoot (-KeepData)"
} elseif (Test-Path -LiteralPath $InstallRoot) {
    $remaining = New-Object System.Collections.Generic.List[string]
    foreach ($item in @(Get-ChildItem -LiteralPath $InstallRoot -Force)) {
        $isEmptyDir = $item.PSIsContainer -and (@(Get-ChildItem -LiteralPath $item.FullName -Force).Count -eq 0)
        if ($isEmptyDir) {
            Remove-Item -LiteralPath $item.FullName -Force
        } else {
            $remaining.Add($item.FullName)
        }
    }
    if ($remaining.Count -eq 0) {
        Remove-Item -LiteralPath $InstallRoot -Force
        Write-Step "removed: $InstallRoot"
    } else {
        Write-Step "install root not empty; remove remaining files manually: $InstallRoot"
        foreach ($item in $remaining) {
            Write-Step "  remaining: $item"
        }
    }
}

# ---- 3. Optional global config ---------------------------------------------
if ($RemoveGlobalConfig) {
    if ([string]::IsNullOrWhiteSpace($GlobalConfigDir)) {
        if (-not [string]::IsNullOrWhiteSpace($env:WIND_GLOBAL_CONFIG_DIR)) {
            $GlobalConfigDir = $env:WIND_GLOBAL_CONFIG_DIR
        } elseif (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
            $GlobalConfigDir = Join-Path (Join-Path $env:APPDATA "WindAgent") "config"
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($GlobalConfigDir)) {
        $configPath = Join-Path $GlobalConfigDir "wind.toml"
        if (Test-Path -LiteralPath $configPath) {
            Remove-Item -LiteralPath $configPath -Force
            Write-Step "removed default global config: $configPath"
        } else {
            Write-Step "no default global config at $configPath"
        }
    }
} else {
    Write-Step "global config preserved (pass -RemoveGlobalConfig to delete it)"
}

Write-Step "workspace state (<project>\.wind) was not touched"
exit 0

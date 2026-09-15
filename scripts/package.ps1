<#
.SYNOPSIS
    Package the wind CLI into a Windows x64 release archive for distribution.

.DESCRIPTION
    PHASE 15 release packaging. Produces a ZIP + PowerShell installer package
    (no MSI) that a user downloads, extracts and installs with .\install.ps1:

      <OutDir>/
       ├── wind-windows-x64.zip   (contains wind.exe)
       ├── wind.exe
       ├── install.ps1
       ├── uninstall.ps1
       └── SHA256SUMS             (digests for the zip and the unpacked exe)

    Steps:
      1. build the release binary (unless -SkipBuild);
      2. resolve and validate the binary;
      3. clean and (re)create the output directory;
      4. copy wind.exe into the output directory;
      5. archive it as wind-windows-x64.zip;
      6. copy scripts/install.ps1 and scripts/uninstall.ps1;
      7. write SHA256SUMS with the SHA-256 of the zip and the exe;
      8. print a success summary.

.PARAMETER OutDir
    Output directory for the package. Relative paths resolve against the
    repository root. Defaults to "dist".

.PARAMETER Binary
    Path to the release binary. Relative paths resolve against the repository
    root. Defaults to "target/release/wind.exe".

.PARAMETER SkipBuild
    Skip `cargo build` and package the binary already on disk (used by tests
    and by release pipelines that build earlier).

.PARAMETER NoClean
    Do not remove an existing output directory before packaging.
#>
[CmdletBinding()]
param(
    [string]$OutDir = "dist",
    [string]$Binary = "target/release/wind.exe",
    [switch]$SkipBuild,
    [switch]$NoClean
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Write-Step([string]$Message) {
    Write-Host "[package] $Message"
}

function Fail([string]$Message) {
    Write-Host "[package][FAIL] $Message" -ForegroundColor Red
    exit 1
}

function Resolve-RepoPath([string]$Path) {
    if ([System.IO.Path]::IsPathRooted($Path)) {
        return $Path
    }
    return (Join-Path $Root $Path)
}

function Get-Sha256Hex([string]$Path) {
    # Compute the digest with .NET directly: `Get-FileHash` lives in a module
    # that Windows PowerShell cannot autoload when the CI parent process left a
    # PSModulePath that only points at PowerShell 7 modules.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($Path)
        try {
            $digest = $sha.ComputeHash($stream)
        }
        finally {
            $stream.Dispose()
        }
    }
    finally {
        $sha.Dispose()
    }
    return (($digest | ForEach-Object { $_.ToString("x2") }) -join "")
}

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    # ---- 1. Build -----------------------------------------------------------
    if ($SkipBuild) {
        Write-Step "skipping build (-SkipBuild)"
    } else {
        Write-Step "cargo build -p wind-cli --release --locked"
        & cargo build -p wind-cli --release --locked
        if ($LASTEXITCODE -ne 0) {
            Fail "cargo build failed (exit $LASTEXITCODE)"
        }
    }

    # ---- 2. Resolve the binary ---------------------------------------------
    $binaryPath = Resolve-RepoPath $Binary
    if (-not (Test-Path -LiteralPath $binaryPath -PathType Leaf)) {
        Fail "release binary not found: $binaryPath (run without -SkipBuild or pass -Binary <path>)"
    }
    $binaryPath = (Resolve-Path -LiteralPath $binaryPath).Path
    Write-Step "binary: $binaryPath"

    # ---- 3. Prepare the output directory -----------------------------------
    $outPath = Resolve-RepoPath $OutDir
    if (Test-Path -LiteralPath $outPath) {
        if ($NoClean) {
            Write-Step "reusing existing output directory: $outPath"
        } else {
            Remove-Item -LiteralPath $outPath -Recurse -Force
            Write-Step "cleaned: $outPath"
        }
    }
    New-Item -ItemType Directory -Path $outPath -Force | Out-Null

    # ---- 4. Copy the binary -------------------------------------------------
    $binaryOut = Join-Path $outPath "wind.exe"
    Copy-Item -LiteralPath $binaryPath -Destination $binaryOut -Force
    Write-Step "copied: $binaryOut"

    # ---- 5. Archive ---------------------------------------------------------
    $zipOut = Join-Path $outPath "wind-windows-x64.zip"
    Compress-Archive -LiteralPath $binaryOut -DestinationPath $zipOut -Force
    Write-Step "archived: $zipOut"

    # ---- 6. Installer scripts ----------------------------------------------
    foreach ($script in @("install.ps1", "uninstall.ps1")) {
        $source = Join-Path $PSScriptRoot $script
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            Fail "installer script not found: $source"
        }
        Copy-Item -LiteralPath $source -Destination (Join-Path $outPath $script) -Force
        Write-Step "copied: $(Join-Path $outPath $script)"
    }

    # ---- 7. Checksums -------------------------------------------------------
    $zipHash = Get-Sha256Hex $zipOut
    $exeHash = Get-Sha256Hex $binaryOut
    $sumsPath = Join-Path $outPath "SHA256SUMS"
    $lines = @(
        "$zipHash  wind-windows-x64.zip",
        "$exeHash  wind.exe"
    )
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($sumsPath, (($lines -join "`n") + "`n"), $utf8NoBom)
    Write-Step "wrote: $sumsPath"

    # ---- 8. Summary ---------------------------------------------------------
    $zipSize = (Get-Item -LiteralPath $zipOut).Length
    Write-Step "PASS"
    Write-Host "  package : $outPath"
    Write-Host "  archive : wind-windows-x64.zip ($zipSize bytes)"
    Write-Host "  binary  : wind.exe"
    Write-Host "  sha256  : $zipHash"
    exit 0
}
finally {
    Pop-Location
}

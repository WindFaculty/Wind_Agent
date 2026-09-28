<#
.SYNOPSIS
    Write the `<executable>.sha256` digest sidecar for every plugin named in
    config\integrations.toml.

.DESCRIPTION
    `PluginConfig::launch_spec`
    (runtime/wind-runtime/src/composition/integrations.rs:568) refuses to build a
    launch spec without a digest pin, and the two ways to supply one are a `sha256`
    key in the config or a sidecar file next to the binary. A literal digest in the
    config rots on every rebuild, so the sidecar is the escape hatch - and nothing
    else in the repo produces it. Without this step `prepare_plugin` fails closed
    (integrations.rs:250-256), the capability reads UNAVAILABLE with a
    "no sha256 pin or ... sidecar" reason, and every `capture.*` call is refused
    before it is ever dispatched.

    Two things have to be byte-exact or the plugin still will not start.

    1. The sidecar PATH. `launch_spec` derives it at integrations.rs:585-592 by
       replacing the extension with `<ext>.sha256`, which for any file on disk is
       the same string as appending ".sha256" to the whole file name:
       wind-capture-plugin.exe -> wind-capture-plugin.exe.sha256.

    2. The sidecar CONTENT. `read_digest_sidecar` (integrations.rs:658-666) reads
       the file as UTF-8, takes the FIRST whitespace-delimited token, trims it,
       lowercases it, and requires exactly 64 ASCII hex digits. So the payload is
       the bare digest and nothing else. A "sha256:" prefix is rejected outright
       (the token is 71 characters). A trailing newline is fine - it is
       whitespace. The digest itself must equal what
       `PluginProcessLauncher::verify_binary` computes (launcher.rs:303-309),
       which hashes the raw file bytes with sha2 and formats them `{byte:02x}`,
       i.e. 64 lowercase hex characters.

    The file is written as UTF-8 WITHOUT a BOM, and that is not cosmetic. A BOM
    decodes to U+FEFF, which Rust's `split_whitespace` does not treat as
    whitespace, so the first token becomes U+FEFF plus 64 hex digits - 67 bytes,
    not 64 - `read_digest_sidecar` returns None, and the capability is
    UNAVAILABLE again with no visible cause. `Get-Content`/`Out-File`/`Set-Content`
    in Windows PowerShell 5.1 all emit a BOM by default, so the bytes are written
    through [System.IO.File]::WriteAllText with an explicit BOM-less encoding.

    The digest is computed with .NET rather than `Get-FileHash`, for the reason
    already recorded at scripts/package.ps1:69-71: `Get-FileHash` lives in a
    module Windows PowerShell cannot autoload when the parent process left a
    PSModulePath pointing only at PowerShell 7 modules.

    Relative `executable` paths are resolved against the repository root, which is
    what the runtime does too: the config is honoured with the workspace root the
    CLI resolved, and inside this repository that root is the enclosing git root
    (config/integrations.toml:4-7).

    A plugin whose binary is absent is reported and skipped rather than treated as
    a build failure - the build itself succeeded, and `build-frontend.ps1` already
    sets that precedent (scripts/build.ps1:9-11). A stale sidecar beside a
    missing binary is removed rather than left behind, so the capability reports
    "no pin" instead of carrying a digest for bytes that are not there. Only an
    unreadable config, or a config that names no executable at all, is fatal: that
    means this step would silently pin nothing, which is the very gap it closes.

.PARAMETER Config
    Path to the integrations manifest. Defaults to config\integrations.toml under
    the repository root.
#>
[CmdletBinding()]
param(
    [string]$Config = "config/integrations.toml"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Get-Sha256Hex([string]$Path) {
    # Same body as scripts/package.ps1:68-86, kept inline because that script is
    # not a module and cannot be dot-sourced without running the whole package.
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
    $configPath = if ([System.IO.Path]::IsPathRooted($Config)) { $Config } else { Join-Path $Root $Config }
    if (-not (Test-Path -LiteralPath $configPath -PathType Leaf)) {
        Write-Host "[digest][FAIL] integrations config not found: $configPath" -ForegroundColor Red
        exit 1
    }

    # `executable` is a plain quoted string: the config rejects unknown keys and
    # PluginConfig declares `executable: Option<String>` (integrations.rs:59), so
    # this is the whole parse. `[ \t]` rather than `\s` so a match cannot run past
    # the end of its own line, and the `^[ \t]*` anchor means a commented-out
    # `# executable = ...` line never matches.
    $executables = @(
        [regex]::Matches(
            [System.IO.File]::ReadAllText($configPath),
            '(?m)^[ \t]*executable[ \t]*=[ \t]*"([^"]+)"'
        ) | ForEach-Object { $_.Groups[1].Value }
    )
    if ($executables.Count -eq 0) {
        Write-Host "[digest][FAIL] no executable found in $configPath - nothing would be pinned" -ForegroundColor Red
        exit 1
    }

    # Every plugin the config names, enabled or not: a sidecar for a plugin that
    # is switched off is inert, and writing it means flipping `enabled = false`
    # back to true needs no extra build step.
    $pinned = 0
    $skipped = 0
    foreach ($raw in $executables) {
        $exe = if ([System.IO.Path]::IsPathRooted($raw)) { $raw } else { Join-Path $Root $raw }
        $exe = [System.IO.Path]::GetFullPath($exe)
        $sidecar = "$exe.sha256"

        if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
            if (Test-Path -LiteralPath $sidecar) {
                Remove-Item -LiteralPath $sidecar -Force
                Write-Host "[digest] removed stale sidecar: $sidecar" -ForegroundColor Yellow
            }
            Write-Host "[digest][skip] $exe was not built - no sidecar written" -ForegroundColor Yellow
            $skipped += 1
            continue
        }

        try {
            $digest = Get-Sha256Hex $exe
        }
        catch {
            Write-Host "[digest][skip] cannot hash $exe : $_" -ForegroundColor Yellow
            $skipped += 1
            continue
        }

        # 64 lowercase hex characters and a single LF: the first whitespace token
        # is the whole payload, and a trailing newline is what a person expects to
        # see when they cat the file. UTF-8 without a BOM - see .DESCRIPTION.
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($sidecar, ($digest + "`n"), $utf8NoBom)
        Write-Host "[digest] $digest  $exe"
        $pinned += 1
    }

    Write-Host "[digest] $pinned pinned, $skipped skipped"
    if ($skipped -gt 0) {
        Write-Host "[digest] a skipped plugin stays UNAVAILABLE with a missing-pin reason" -ForegroundColor Yellow
    }
    exit 0
}
finally {
    Pop-Location
}

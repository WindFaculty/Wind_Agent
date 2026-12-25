#Requires -Version 5.1
<#
.SYNOPSIS
    Cross-build `windagent-guest-runtime` và `windagent-guestd` cho đích `x86_64-unknown-linux-musl` (release)
    bằng `cargo-zigbuild` và `ziglang`, không sửa cấu hình toàn cục của máy.
#>

[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$ExtraCargoArgs
)

$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$targetTriple = 'x86_64-unknown-linux-musl'
$packages = 'windagent-guest-runtime', 'windagent-guestd'

# Build gọn đĩa theo quy ước G7 (_g7/_common.md).
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'

# Bảo đảm `zig` có mặt trong PATH của tiến trình build hiện tại (không sửa PATH toàn cục).
$shimDir = $null
if (-not (Get-Command zig -ErrorAction SilentlyContinue)) {
    $zigDir = $null
    try {
        $zigDir = (python -c "import ziglang, os; print(os.path.dirname(ziglang.__file__))" 2>$null).Trim()
    } catch {
        $zigDir = $null
    }

    if ($zigDir -and (Test-Path (Join-Path $zigDir 'zig.exe'))) {
        $env:PATH = "$zigDir;$env:PATH"
    } else {
        # Dự phòng: tạo wrapper `zig.cmd` tạm gọi `python -m ziglang`.
        python -m ziglang version *> $null
        if ($LASTEXITCODE -ne 0) {
            throw 'Không tìm thấy `zig` trong PATH và cũng không chạy được `python -m ziglang`.'
        }
        $shimDir = Join-Path $repoRoot 'target\guest-build-zig-shim'
        New-Item -ItemType Directory -Path $shimDir -Force | Out-Null
        $shimCmd = Join-Path $shimDir 'zig.cmd'
        "@echo off`r`npython -m ziglang %*`r`n" | Set-Content -Path $shimCmd -Encoding Ascii -NoNewline
        $env:PATH = "$shimDir;$env:PATH"
        $env:CARGO_ZIGBUILD_ZIG_PATH = $shimCmd
    }
}

# `aws-lc-sys` có thể cần CMake; chỉ thêm vào PATH phiên hiện tại nếu chưa có.
if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) {
    $cmakeBin = 'C:\Program Files\CMake\bin'
    if (Test-Path (Join-Path $cmakeBin 'cmake.exe')) {
        $env:PATH = "$cmakeBin;$env:PATH"
    }
}

Push-Location $repoRoot
try {
    $cargoArgs = @('zigbuild') + ($packages | ForEach-Object { '-p', $_ }) + @('--target', $targetTriple, '--release')
    if ($ExtraCargoArgs) {
        $cargoArgs += $ExtraCargoArgs
    }

    Write-Host "Đang build: cargo $($cargoArgs -join ' ')"
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }

    foreach ($package in $packages) {
        $binaryPath = Join-Path $repoRoot "target\$targetTriple\release\$package"
        if (-not (Test-Path -LiteralPath $binaryPath)) {
            throw "Build thành công nhưng không thấy binary tại: $binaryPath"
        }
        $item = Get-Item -LiteralPath $binaryPath
        $hash = (Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash.ToLowerInvariant()

        Write-Host ''
        Write-Host "Binary : $binaryPath"
        Write-Host "Size   : $($item.Length) bytes ($([Math]::Round($item.Length / 1MB, 2)) MiB)"
        Write-Host "SHA256 : $hash"
    }
} finally {
    Pop-Location
}

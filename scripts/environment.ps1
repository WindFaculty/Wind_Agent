$ErrorActionPreference = 'Stop'
$os = Get-CimInstance Win32_OperatingSystem
if ($env:OS -ne 'Windows_NT' -or -not [Environment]::Is64BitProcess) {
    throw 'Use a Windows x64 development shell.'
}
$rust = rustc -Vv
if ($LASTEXITCODE -ne 0 -or $rust -notcontains 'host: x86_64-pc-windows-msvc') {
    throw 'Install the pinned x64 MSVC Rust toolchain from rust-toolchain.toml.'
}
$x86 = [Environment]::GetFolderPath('ProgramFilesX86')
$vswhere = Join-Path $x86 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'Install the Visual Studio C++ x64 workload.' }
$msvc = Get-ChildItem -LiteralPath (Join-Path $vs 'VC\Tools\MSVC') -Directory |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'bin\Hostx64\x64\link.exe') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $msvc) { throw 'Set up MSVC x64 build tools.' }
$sdk = Get-ChildItem -LiteralPath (Join-Path $x86 'Windows Kits\10\Lib') -Directory |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'um\x64\kernel32.lib') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $sdk) { throw 'Install the Windows SDK for x64.' }
$webview = @(
    (Join-Path $x86 'Microsoft\EdgeWebView\Application'),
    (Join-Path $env:LOCALAPPDATA 'Microsoft\EdgeWebView\Application')
) | ForEach-Object {
    Get-ChildItem -LiteralPath $_ -Directory -ErrorAction SilentlyContinue
} | Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'msedgewebview2.exe') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $webview) { throw 'Install Microsoft Edge WebView2 Evergreen Runtime x64.' }
$drive = (Get-Item -LiteralPath $PSScriptRoot).PSDrive
if ($drive.Free -lt 10GB) { throw 'Reserve at least 10 GiB on the workspace drive for build output.' }
$rust
cargo -V
if ($LASTEXITCODE -ne 0) { throw 'Cargo is required.' }
$nextest = cargo nextest --version
if ($LASTEXITCODE -ne 0) { throw 'Install cargo-nextest: cargo install --locked cargo-nextest --version 0.9.146' }
$nextest | Select-Object -First 1
git --version
if ($LASTEXITCODE -ne 0) { throw 'Git is required.' }
[pscustomobject]@{
    Windows = $os.Caption
    WindowsBuild = $os.BuildNumber
    Architecture = $os.OSArchitecture
    Msvc = $msvc.Name
    WindowsSdk = $sdk.Name
    WebView2 = $webview.Name
    WorkspaceFreeGiB = [math]::Round($drive.Free / 1GB, 1)
} | Format-List

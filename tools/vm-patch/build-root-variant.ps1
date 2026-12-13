<#
.SYNOPSIS
  Đóng gói biến thể runtime nvx có hỗ trợ root-workload cho WindAgent (G6 đợt V5).

.DESCRIPTION
  Áp dụng root-workload.patch lên nguồn nvx đã ghim, (ghi chú bước build
  binary guest musl cần Linux/WSL), rồi đóng gói guest/initramfs-root.cpio.gz
  vào một bản sao của gói runtime bằng repack_cpio.py và cập nhật SHA256SUMS.
  Gói gốc đã ghim không bị sửa.

  Script dừng ngay với thông báo tiếng Việt khi bất kỳ bước nào thất bại.
  Chạy với -WhatIfSetupOnly để chỉ kiểm tra điều kiện + áp bản vá (không build).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$NvxSrcDir,

    [Parameter(Mandatory = $true)]
    [string]$PackageRoot,

    [string]$PinnedRev = 'e4854584a9a4',

    [string]$GuestBinDir,

    [switch]$WhatIfSetupOnly
)

$ErrorActionPreference = 'Stop'
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$PatchFile = Join-Path $Here 'root-workload.patch'

function Fail([string]$Message) {
    Write-Host "LỖI: $Message" -ForegroundColor Red
    exit 1
}

if (-not (Test-Path $PatchFile)) {
    Fail "Thiếu $PatchFile — chép bản vá từ Root_Agent\poc\p7\patches\root-workload.patch vào tools/vm-patch/ trước."
}
if (-not (Test-Path (Join-Path $NvxSrcDir '.git'))) {
    Fail "$NvxSrcDir không phải thư mục nguồn nvx (thiếu .git)."
}
if (-not (Test-Path (Join-Path $PackageRoot 'SHA256SUMS'))) {
    Fail "$PackageRoot không phải thư mục gói nvx đã ghim (thiếu SHA256SUMS)."
}
if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    Fail "Không tìm thấy git trong PATH."
}
if (-not (Get-Command python -ErrorAction SilentlyContinue)) {
    Fail "Không tìm thấy python trong PATH (cần cho repack_cpio.py)."
}

Push-Location $NvxSrcDir
try {
    $head = (& git rev-parse --short HEAD 2>$null)
    if ($LASTEXITCODE -ne 0) { Fail "Không đọc được revision của $NvxSrcDir." }
    Write-Host "Revision hiện tại: $head (ghim: $PinnedRev)"
    if ($head -ne $PinnedRev) {
        Fail "Nguồn nvx không đứng ở revision đã ghim $PinnedRev (đang ở $head). Checkout đúng revision rồi chạy lại — bản vá chỉ áp sạch trên revision này."
    }
    $dirty = (& git status --porcelain 2>$null)
    if ($dirty) {
        Fail "Nguồn nvx đang bẩn (có thay đổi chưa commit). Hãy dùng một bản sao sạch để áp bản vá."
    }

    Write-Host 'Kiểm tra bản vá áp được (git apply --check)...'
    & git apply --check $PatchFile
    if ($LASTEXITCODE -ne 0) {
        Fail 'Bản vá không áp sạch lên revision này — nvx thượng nguồn có thể đã đổi. Mở root-workload.patch và đối chiếu lại các điểm vá (xem README.md).'
    }
    & git apply $PatchFile
    if ($LASTEXITCODE -ne 0) { Fail 'git apply thất bại giữa chừng; nguồn nvx có thể đã bị sửa một phần — hãy git checkout -- . trong thư mục nguồn rồi chạy lại.' }
    Write-Host 'Đã áp root-workload.patch lên nguồn nvx.'
}
finally {
    Pop-Location
}

if ($WhatIfSetupOnly) {
    Write-Host 'WhatIfSetupOnly: dừng sau khi áp bản vá (chưa build binary guest).'
    Write-Host 'Bước tiếp theo (trên Linux/WSL): build guest/nvx-init và guest/nvx-managed-agent cho x86_64-unknown-linux-musl từ nguồn đã vá, rồi chạy lại script này với -GuestBinDir trỏ tới thư mục chứa hai binary đó.'
    exit 0
}

if (-not $GuestBinDir -or -not (Test-Path (Join-Path $GuestBinDir 'nvx-init'))) {
    Fail "Thiếu -GuestBinDir chứa nvx-init + nvx-managed-agent (build musl từ nguồn đã vá trên Linux/WSL). Xem README.md mục Quy trình đóng gói."
}

Write-Host 'Đóng gói guest/initramfs-root.cpio.gz bằng repack_cpio.py...'
& python -I $Here/repack_cpio.py --package-root $PackageRoot --bin-dir $GuestBinDir
if ($LASTEXITCODE -ne 0) { Fail 'repack_cpio.py thất bại; xem thông báo phía trên.' }

$rootInitramfs = Join-Path $PackageRoot 'guest/initramfs-root.cpio.gz'
if (-not (Test-Path $rootInitramfs)) {
    Fail "Không tạo được $rootInitramfs."
}
Write-Host "Hoàn tất: biến thể root-workload đã đóng gói tại $rootInitramfs" -ForegroundColor Green
Write-Host 'windagent-vm sẽ tự chọn initramfs-root này khi phiên bật root_workload.'

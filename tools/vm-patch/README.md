# Bản vá nvx `root-workload` — cho agent chạy root trong microVM (G6)

Thư mục này giữ **bản vá nhỏ** áp lên nguồn [microsoft/nvx](https://github.com/microsoft/nvx)
đã ghim tại revision `e4854584a9a4` (đúng revision crate `windagent-vm` phụ thuộc),
để workload của máy ảo được chạy bằng **root (UID 0) trong guest** khi người dùng bật
tùy chọn này cho một phiên. Đây là phần việc ở đợt V5 của [ADR-G6-001](../../docs/adr/ADR-G6-001-agent-in-microvm.html);
bằng chứng PoC ở [DOC-G6-002](../../docs/G6/poc-results.html) mục POC-G6-007.

## Bản vá làm gì

NVX mặc định chạy workload bằng UID thường (65534) theo thiết kế và từ chối UID 0 ở
ba chỗ (host boot helper, CLI sandbox state, guest init) đồng thời tước capability và
bật `no_new_privs` mỗi lần exec. Bản vá:

- Chỉ khi kernel cmdline có token `nvx_workload_root=1` **và** identity đúng `0:0` mới
  nhận UID/GID 0, bỏ `drop_bounding`/`set_capabilities(0)`/`NO_NEW_PRIVS` ở guest init
  và guest agent.
- Không có token thì hành vi của nvx gốc không đổi (đã có hồi quy: không cờ vẫn
  `nobody`, `touch /usr/x` bị từ chối, `mount` thất bại).

Mặc định của WindAgent vẫn là **tắt root**; root chỉ bật theo từng phiên ở tầng
`windagent-vm` (`VmSpec.root_workload`) khi gói runtime có
`guest/initramfs-root.cpio.gz` (biến thể đóng gói bên dưới). Máy ảo vẫn là ranh giới
cô lập — root trong guest không có thêm thiết bị hay đường ra host.

## Quy trình đóng gói biến thể runtime

Gói nvx đã ghim gốc **không bị sửa**. Biến thể root là một bản sao thư mục gói với
thêm `guest/initramfs-root.cpio.gz` (initramfs chứa hai binary guest đã vá):

1. Lấy nguồn nvx đứng đúng revision `e4854584a9a4`, sạch (không thay đổi chưa commit).
2. Áp bản vá: `git apply --check root-workload.patch` rồi `git apply root-workload.patch`
   (script `build-root-variant.ps1 -WhatIfSetupOnly` làm đúng hai bước này và dừng).
3. Trên Linux/WSL: build hai binary guest cho `x86_64-unknown-linux-musl`
   (`nvx-init`, `nvx-managed-agent`) từ nguồn đã vá (cùng cách PoC P7 đã làm).
4. Đóng gói lại: chạy `build-root-variant.ps1` với `-GuestBinDir` trỏ tới thư mục chứa
   hai binary; script gọi `repack_cpio.py` để thay binary trong
   `guest/initramfs.cpio.gz` → `guest/initramfs-root.cpio.gz` và cập nhật `SHA256SUMS`.
5. Đặt bản sao gói này làm `runtime_root` (qua `settings.vm.runtime_root` hoặc
   `WINDAGENT_NVX_RUNTIME_ROOT`). `windagent-vm` sẽ tự chọn initramfs-root khi phiên
   bật root; thiếu file này thì yêu cầu bật root bị từ chối rõ ràng.

## Kiểm tra trên CI

CI của repo kiểm tra bản vá còn áp sạch lên revision đã ghim:

```powershell
git -C <nguồn-nvx> apply --check tools/vm-patch/root-workload.patch
```

Lệnh này phải thoát 0. Nếu nvx thượng nguồn đổi cấu trúc quanh các điểm vá, bước này
lỗi — đó là tín hiệu để rà soát lại bản vá trước khi nâng revision ghim, thay vì
để bản vá mục ngầm.

## Nguồn gốc

Bản vá và `repack_cpio.py` được chuyển từ PoC P7 của chủ dự án
(`Root_Agent\poc\p7\patches\root-workload.patch`, ~530 dòng diff) — xem
`Root_Agent\poc\p7\RESULT.md` để biết toàn bộ bằng chứng đo đạc (boot, exec root qua
kênh Agent, hồi quy mặc định, không thoát khỏi share kể cả khi là root).

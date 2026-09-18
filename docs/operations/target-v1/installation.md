# Cài đặt WindAgent (target-v1)

Trạng thái: **DRAFT** — runbook vận hành, không phải chứng nhận production.
Phạm vi: cài đặt user-scope, cổng toàn vẹn artifact, gỡ cài đặt và chẩn đoán trên Windows x64. Không gồm cấu hình provider chi tiết (onboarding `wind setup`).
Đọc trước: [WA10](../../development/target-v1/WA10-production-release.md), [upgrade-rollback](upgrade-rollback.md), [backup-restore](backup-restore.md).

## 1. Yêu cầu hệ thống

| Hạng mục | Yêu cầu |
|---|---|
| OS | Windows x64; Windows 32-bit bị từ chối |
| Kiến trúc binary | PE machine `x64` (`0x8664`); `x86`/`unknown` bị từ chối |
| Quyền | User-scope, **không cần Administrator**, không thay đổi machine-wide |
| Install root | `%LOCALAPPDATA%\WindAgent` |
| Global config | `%APPDATA%\WindAgent\config\wind.toml` hoặc `$env:WIND_GLOBAL_CONFIG_DIR` |
| Mạng | Không bắt buộc để cài; `wind setup` cần provider/credential |

## 2. Phạm vi và tách biệt

`scripts/install.ps1` idempotent và an toàn khi chạy lại: chỉ ghi dưới install root, thư mục global config và giá trị `User` PATH. Workspace state nằm trong từng project tại `<project>\.wind` và **không** bị installer ghi đè.

| Nhóm | Vị trí |
|---|---|
| Binaries | `<InstallRoot>\bin\wind.exe`, `<InstallRoot>\versions\` |
| Logs / cache | `<InstallRoot>\logs`, `<InstallRoot>\cache` |
| Global config / channel | `%APPDATA%\WindAgent\config\wind.toml` |
| Dữ liệu workspace | `<project>\.wind` (state, backups, artifacts, snapshots, quarantine) |

## 3. Các bước `scripts/install.ps1` thực hiện

1. Resolve `wind.exe`: `-Source`, cạnh script, `target\release\wind.exe`, rồi `%USERPROFILE%\.cargo\bin\wind.exe`; chạy `--version` để xác nhận binary chạy được.
2. Kiểm kiến trúc: so OS arch (`PROCESSOR_ARCHITECTURE`/`PROCESSOR_ARCHITEW6432`) với PE machine của binary; `x86` và `unknown` bị từ chối.
3. Tạo layout dưới install root: `bin`, `logs`, `cache`, `versions`; copy binary vào `bin\wind.exe` (bỏ qua khi SHA-256 đã khớp, trừ `-Force`).
4. Thêm `<InstallRoot>\bin` vào PATH: `User` (mặc định), `Process` hoặc `None`.
5. Tạo global config mặc định `wind.toml` nếu chưa có; secret không bao giờ thuộc file này (`-SkipConfig` để bỏ).
6. Post-install smoke test `wind --workspace <InstallRoot> --json doctor`; fail chỉ ở `providers`/`provider_credential` là **onboarding** (gợi ý `wind setup`), mọi check fail khác abort cài đặt (`-SkipDoctor` để bỏ).

## 4. Cổng toàn vẹn artifact

Trước khi activation, supervisor đối chiếu mọi digest đã pin bằng `verify_artifacts`: digest rỗng không bao giờ verified; artifact không có digest quan sát được là `missing`; digest lệch là `tampered`. `verified` chỉ true khi có ít nhất một pin và cả `tampered` lẫn `missing` đều rỗng.

`bootstrap` từ chối khởi động với một trong các mã sau (xem `BootstrapOutcome`):

| Mã | Điều kiện |
|---|---|
| `NO_ARTIFACTS` | `integrity.checks` rỗng — release manifest không pin artifact nào |
| `INTEGRITY_FAILED` | có artifact `tampered` hoặc `missing` |
| `SIGNATURE_MISSING` | `signature_required = true` nhưng `signature_present = false` |
| `UNHEALTHY` | `health.state = UNHEALTHY` |
| `Started { restart_ceiling }` | mọi cổng qua; chạy với trần restart |

Bản phát hành có ký bắt buộc phải có signature hiện diện; thiếu signature bị chặn, không được hạ cấp thành unsigned tại chỗ. Không rebuild sau acceptance.

## 5. Path có khoảng trắng/Unicode và thiếu prerequisite

Các script dùng `-LiteralPath` và `Resolve-Path`, nên install root chứa khoảng trắng hoặc Unicode (ví dụ `C:\Users\Nguyễn Văn A\AppData\Local\WindAgent`) hoạt động bình thường. Khi thiếu prerequisite:

- Không resolve được binary → `[install][FAIL]` kèm gợi ý `cargo build -p wind-cli --release --locked` hoặc `-Source <path>`.
- Không mở được file để copy (binary đang chạy) → `[install][FAIL]` báo `wind.exe` đang chạy.
- Mất mạng/thiếu provider → cài đặt vẫn thành công và chỉ dừng ở onboarding `wind setup`.

## 6. Gỡ cài đặt `scripts/uninstall.ps1`

Mặc định chỉ gỡ phần cài đặt, **giữ dữ liệu và backups**:

1. Xóa `<InstallRoot>\bin` khỏi PATH (`User` mặc định; `Process`/`None`).
2. Xóa `<InstallRoot>\bin` (kể cả `wind.exe`).
3. Phần còn lại của install root: `-KeepData` giữ nguyên; nếu không, các thư mục rỗng được xóa và mọi file/dữ liệu còn lại được **liệt kê để người dùng tự quyết**, không silently xóa.
4. Global config được giữ trừ khi truyền `-RemoveGlobalConfig`.
5. Workspace state `<project>\.wind` không bao giờ bị chạm (script in rõ điều này).

Ở tầng supervisor, chính sách dữ liệu là `DataPolicy`:

| Chính sách | `remove_binaries` | `remove_data` | `remove_backups` |
|---|---|---|---|
| `DataPolicy::Keep` | true | false | false |
| `DataPolicy::Remove` | true | true | chỉ khi explicit opt-in |
| `DataPolicy::Remove` + explicit | true | true | true |

Backups **không bao giờ** bị xóa âm thầm: `Remove` không xóa backups trừ khi người dùng chọn tường minh (`uninstall_plan(DataPolicy::Remove, true)`).

## 7. Chẩn đoán và support bundle

`doctor` tạo diagnostics an toàn để đính kèm incident: `safe_diagnostics` thay giá trị giống credential bằng `[REDACTED]`, tăng bộ đếm `redactions`. Tên giống secret (`secret`, `token`, `password`, `passwd`, `api_key`, `apikey`, `credential`, `private_key`, `bearer`) và giá trị giống key (`sk-`, `Bearer `, `token=`, chuỗi alphanumeric dài ≥ 32 ký tự) đều bị redact. Support bundle chỉ mô tả path/status code, tuyệt đối không lộ giá trị credential.

## 8. Kiểm tra sau cài đặt

- Mở terminal mới, chạy `wind --version`.
- Chạy `wind doctor` trong workspace đích; xử lý các check fail còn lại.
- Nếu chưa cấu hình, chạy `wind setup` để onboarding provider/grant/channel.
- Đóng gói bản phân phối bằng `scripts/package.ps1` (ZIP + `install.ps1` + `uninstall.ps1` + `SHA256SUMS`); chạy gate bằng `scripts/release-gate.ps1`.

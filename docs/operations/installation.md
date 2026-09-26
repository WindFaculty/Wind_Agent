# Cài đặt WindAgent CLI (P23)

Cài đặt user-scope: không cần Administrator, không sửa gì machine-wide.
Contract nền: [docs/contracts/cli.md](../contracts/cli.md).

## 1. Layout

```text
%LOCALAPPDATA%\WindAgent\
├── bin\wind.exe        # binary production duy nhất được đưa lên PATH
├── logs\               # log nội bộ (P30)
├── cache\
└── versions\           # chỗ cho bản cũ khi nâng cấp (P32)

%APPDATA%\WindAgent\config\wind.toml   # global config layer (installer tạo nếu thiếu)
<project>\.wind\                        # workspace state, thuộc từng project
```

Ghi chú: runtime đọc global config layer từ `%APPDATA%\WindAgent\config`
(hoặc `WIND_GLOBAL_CONFIG_DIR`), không phải `%LOCALAPPDATA%` — installer tuân
theo loader thật. `%LOCALAPPDATA%\WindAgent` giữ binary và runtime directory.
Installer **không bao giờ** ghi vào source tree hay `<project>\.wind`.

`wind-crash-helper.exe` là binary test/phụ trợ, không được cài và không nằm
trên PATH người dùng.

## 2. Cài đặt

Từ release package (wind.exe nằm cạnh script — `scripts/package.ps1` sinh ra
installer cùng `wind.exe`):

```powershell
.\install.ps1
```

Từ repository (đã build release):

```powershell
cargo build -p wind-cli --release --locked
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\install.ps1
```

`scripts/install.ps1` tự resolve `wind.exe` theo thứ tự: cạnh script →
`target\release` → `%USERPROFILE%\.cargo\bin`. Các bước: kiểm tra kiến trúc
(x64), copy vào `bin\wind.exe` (bỏ qua nếu hash trùng), thêm `bin` vào User PATH,
tạo global config mặc định nếu thiếu, rồi chạy `wind doctor` làm smoke test.

| Tham số | Mặc định | Ý nghĩa |
|---|---|---|
| `-Source <path>` | auto | `wind.exe` hoặc thư mục chứa nó |
| `-InstallRoot <dir>` | `%LOCALAPPDATA%\WindAgent` | nơi cài binary + runtime dirs |
| `-PathScope` | `User` | `User` (mới terminal), `Process` (test), `None` |
| `-GlobalConfigDir <dir>` | `%APPDATA%\WindAgent\config` | nơi tạo global config mặc định (wind.toml). Thứ tự thật: tham số này → `WIND_GLOBAL_CONFIG_DIR` → `%APPDATA%` (`install.ps1:253-257`) |
| `-Force` | tắt | copy lại kể cả khi hash trùng |
| `-SkipConfig` | tắt | không tạo global config |
| `-SkipDoctor` | tắt | không chạy smoke test doctor |

Installer idempotent: chạy lại an toàn, không nhân đôi PATH, không ghi lại
config đã có.

## 3. Kiểm tra sau cài

Terminal **mới** (terminal cũ giữ PATH cũ):

```powershell
where wind
Get-Command wind
wind --version
wind doctor
```

## 4. Developer install

Chỉ dành cho dev, không phải đường phân phối chính:

```powershell
cargo install --path apps/cli --locked --bin wind
```

Binary vào `%USERPROFILE%\.cargo\bin\wind.exe`. Bỏ `--bin wind` nếu muốn cả
`wind-crash-helper.exe` (không khuyến nghị).

## 5. Gỡ cài đặt

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\uninstall.ps1
```

| Tham số | Mặc định | Ý nghĩa |
|---|---|---|
| `-InstallRoot <dir>` | `%LOCALAPPDATA%\WindAgent` | khớp với lúc cài |
| `-PathScope` | `User` | `User`, `Process`, `None` |
| `-GlobalConfigDir <dir>` | `%APPDATA%\WindAgent\config` | dùng cùng `-RemoveGlobalConfig`; cùng thứ tự fallback: tham số → `WIND_GLOBAL_CONFIG_DIR` → `%APPDATA%` |
| `-KeepData` | tắt | giữ `logs/cache/versions`, chỉ xóa `bin` |
| `-RemoveGlobalConfig` | tắt | xóa global config mặc định (wind.toml) do installer tạo |

Uninstall không bao giờ chạm `<project>\.wind`.

## 6. Nghiệm thu P23

```powershell
cargo build -p wind-cli --release --locked
.\target\release\wind.exe --version
.\target\release\wind.exe --help
.\target\release\wind.exe doctor
powershell -NoProfile -ExecutionPolicy Bypass -File tests\acceptance\p23_install_test.ps1
```

Script acceptance chạy install/uninstall trên install root tạm với
`-PathScope Process` (không đụng PATH thật): layout, idempotence, default
config, workspace safety, `-KeepData` và binary chạy được.

## 7. Troubleshooting

| Triệu chứng | Nguyên nhân | Xử lý |
|---|---|---|
| `wind` không tìm thấy sau cài | terminal cũ chưa nạp PATH mới | mở terminal mới; kiểm tra `[Environment]::GetEnvironmentVariable('Path','User')` |
| install fail "cannot write ... is wind.exe running?" | binary đang chạy | đóng mọi `wind`, chạy lại |
| doctor fail sau cài | global config/workspace không hợp lệ | chạy `wind doctor --workspace <project>` để xem check fail |
| `where wind` trả nhiều dòng | còn bản cargo/`target\release` cũ | ưu tiên bản trong `%LOCALAPPDATA%\WindAgent\bin` |

## 8. Script liên quan

Tất cả nằm ở thư mục `scripts/`: `scripts/install.ps1`, `scripts/uninstall.ps1`,
`scripts/package.ps1` (ZIP + installer cho Windows x64),
`scripts/package-desktop.ps1`, `scripts/release-gate.ps1`,
`scripts/wa00-fault-harness.ps1`.

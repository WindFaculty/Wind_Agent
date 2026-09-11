# G01 — Bootstrap

Trạng thái: done tại G01. Nguồn: [g01-foundation-and-ci.md](../g01-foundation-and-ci.md) §1, §3, §7; [ADR-011](../../../adr/ADR-011-bootstrap-and-deployment.md).

## 1. Toolchain khóa

| Thành phần | Chốt | Nơi khóa |
|---|---|---|
| Rust | 1.97.1 MSVC, edition 2021 | `rust-toolchain.toml` (channel + rustfmt/clippy + target `x86_64-pc-windows-msvc`) |
| Python fixture | CPython 3.11.15 | `pyproject.toml` + `.python-version`, uv quản lý |
| Lock files | commit bắt buộc | `Cargo.lock`, `uv.lock` |
| Git | bắt buộc cho repo | bootstrap kiểm tra |
| uv | bắt buộc cho Python fixture | `astral-sh/uv` (CI cài) |

## 2. Entrypoint

```powershell
# 1. Bootstrap (validate toolchain trước, mutate sau)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/bootstrap.ps1

# 2. Build
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build.ps1

# 3. Lint
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/lint.ps1

# 4. Test toàn bộ (Rust + Python + schema + dependency)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test.ps1

# 5. Gate tổng
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check.ps1

# 6. Acceptance đầy đủ G01-11 (clean build + evidence JSON)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/acceptance.ps1
```

| Script | Hành vi | Exit |
|---|---|---|
| `bootstrap.ps1` | Validate rustup/cargo (đúng channel)/git/uv/Python 3.11 → `cargo fetch --locked` → `uv sync --locked` | 1 nếu thiếu tool |
| `build.ps1` | `cargo build --workspace --locked` | cargo |
| `test.ps1` | `cargo test --workspace --locked --all-features` → dependency check (+self-test) → schema drift → `uv run --locked pytest` | 1 ở suite fail đầu tiên |
| `lint.ps1` | `cargo fmt --check` + `cargo clippy -D warnings` | 1 nếu lệch |
| `schema.ps1` | `-Generate` sinh schema; mặc định check drift | 2 nếu drift |
| `check-deps.ps1` | `wind deps check`; `-SelfTest` xác nhận fixture vi phạm bị chặn | 1 nếu vi phạm |
| `check.ps1` | lint → build → test → `wind --version`/`wind doctor` | 1 ở bước fail đầu |
| `acceptance.ps1` | G01-11: clean → bootstrap ×2 → build → lint → test → schema → config → redaction → deps → doctor → shutdown; ghi `docs/operations/evidence/g01/acceptance.json` | 1 ở bước fail đầu |

## 3. Nguyên tắc bootstrap

1. **Validate trước, mutate sau**: mọi kiểm tra toolchain chạy xong mới `cargo fetch`/`uv sync`; thiếu tool → fail rõ nguyên nhân, không để môi trường nửa cấu hình (BUILD-005).
2. **Idempotent**: chạy hai lần không nhân đôi config/state (BUILD-004, test thật trong G01 test report).
3. **Locked**: mọi lệnh build/test/CI dùng `--locked`; `Cargo.lock`/`uv.lock` không bị rewrite (BUILD-002/003).
4. **Windows-first**: PowerShell 5.1, không yêu cầu Administrator, không cần provider key.

## 4. Clean machine flow

Xem [G01-11](../g01-foundation-and-ci.md) và mục "Clean Windows" trong [g01-test-report.md](g01-test-report.md). Tóm tắt:

```text
clone -> bootstrap -> build --locked -> lint -> cargo test --all-features
      -> uv sync --locked -> uv run pytest -> schema check -> wind doctor
      -> chạy lại toàn bộ (idempotency)
```

## 5. Giới hạn đã biết

- File logging destination (`logging.destination = "file"`) mở file theo từng record; rotation/appender thuộc G10.
- Migration/storage bootstrap **không** nằm ở G01 (G02); `wind doctor` chỉ đọc và không tạo `.wind`.

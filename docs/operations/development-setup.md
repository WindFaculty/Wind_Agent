# Development setup — G01 foundation

Thiết lập môi trường phát triển WindAgent trên Windows reference machine. Chi tiết G01 tại [docs/development/phase-01/g01/](../development/phase-01/g01/).

## 1. Yêu cầu

| Thành phần | Phiên bản | Ghi chú |
|---|---|---|
| Windows | 11 x64 22H2+ | Không cần Administrator |
| Rust | 1.97.1 MSVC | `rustup` + `rust-toolchain.toml` tự chọn |
| Python | 3.11.15 | uv quản lý; `.python-version` pin |
| uv | 0.11+ | `uv sync --locked` |
| Git | 2.55+ | |

## 2. Bootstrap

```powershell
git clone <repo>
cd WindAgent
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/bootstrap.ps1
```

Bootstrap validate toolchain trước khi mutate; thiếu tool → fail rõ, không để môi trường nửa cấu hình. Chạy lặp lại an toàn.

## 3. Vòng lặp phát triển

```powershell
powershell -File scripts/lint.ps1     # fmt + clippy -D warnings
powershell -File scripts/build.ps1    # cargo build --workspace --locked
powershell -File scripts/test.ps1     # Rust + dependency + schema + Python
powershell -File scripts/check.ps1    # gate tổng + wind doctor
powershell -File scripts/acceptance.ps1  # G01-11 clean acceptance + evidence JSON
```

## 4. CLI nền tảng

```powershell
cargo run -p wind-cli -- --version
cargo run -p wind-cli -- doctor
cargo run -p wind-cli -- --json doctor
cargo run -p wind-cli -- config check
cargo run -p wind-cli -- config show --effective
cargo run -p wind-cli -- schema check
cargo run -p wind-cli -- schema generate
cargo run -p wind-cli -- deps check
```

Cài `wind.exe` toàn cục (user-scope, không cần Administrator):
[installation.md](installation.md) — `scripts/install.ps1` / `scripts/uninstall.ps1`.

Exit codes theo `docs/contracts/errors.md` §4: `0` ok, `2` input/config invalid, `70` internal. G01 chỉ dùng `0`, `2`, `70`.

## 5. Cấu hình

- `config/wind.toml`, `config/logging.toml` là cấu hình workspace thật (không secret).
- Mẫu: `config/*.toml.example`; profile: `config/profiles/<name>.{wind,logging}.toml`.
- Precedence và allowlist environment: [config-model.md](../development/phase-01/g01/config-model.md).
- Không bao giờ commit API key/token; config chứa secret bị loader từ chối.

## 6. Test offline

- Rust: `cargo test --workspace --locked --all-features` (fixtures là dev-dependency).
- Python: `uv run --locked pytest` (schema contracts + protocol fixture).
- Không cần `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `GOOGLE_API_KEY`, `ANTHROPIC_API_KEY`.
- Fixture dùng `TempWorkspace` — không mutate repo developer.

## 7. Schema

Canonical source: Rust types trong `wind-kernel`/`wind-protocol`
(+ model protocol trong `wind-model`) → `wind schema generate` → `schemas/`.
`wind-runtime::schema::generate_all()` (được CLI dùng) ghép hai owner generator.

```powershell
cargo run -p wind-cli -- schema generate   # writer duy nhất
cargo run -p wind-cli -- schema check      # CI: drift → exit 2
```

Bless workflow local (chỉ khi phát triển): `$env:WIND_SCHEMA_WRITE="1"; cargo test -p wind-protocol --test schema_drift; cargo test -p wind-model --test model_schema_drift` — CI không set biến này.

## 8. Troubleshooting

| Triệu chứng | Nguyên nhân thường gặp | Xử lý |
|---|---|---|
| bootstrap fail "does not match pinned channel" | rustup active toolchain khác | `rustup show` để cài toolchain trong `rust-toolchain.toml` |
| doctor `config: fail` | field sai/không hợp lệ | `wind config check` xem `field/expected/actual` |
| schema check `drift` | sửa contract chưa regenerate | `wind schema generate` rồi review diff |
| deps check fail | edge vi phạm `docs/13-dependency-model.md` | sửa import/dependency; cập nhật policy chỉ khi có ADR |

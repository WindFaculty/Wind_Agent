# Development setup — G01 foundation

Thiết lập môi trường phát triển WindAgent trên Windows reference machine.

## 1. Yêu cầu

| Thành phần | Phiên bản | Ghi chú |
|---|---|---|
| Windows | 11 x64 22H2+ | Không cần Administrator |
| Rust | 1.97.1 MSVC | `rustup` + `rust-toolchain.toml` tự chọn |
| Python | 3.11.15 | uv quản lý; `.python-version` pin |
| uv | 0.11+ | `uv sync --locked` |
| Node | 22.23.1 | Chỉ cần cho renderer desktop. Pin ở `apps/desktop-app/.nvmrc`; `scripts/build.ps1` gọi `npm run build` ở chế độ `-Optional` nên thiếu Node vẫn build được (xem §3) |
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
powershell -File scripts/build.ps1    # npm run build + cargo build --workspace --locked
powershell -File scripts/test.ps1     # Rust + renderer + dependency + schema + Python
powershell -File scripts/check.ps1    # gate tổng + wind doctor
powershell -File scripts/acceptance.ps1  # G01-11 clean acceptance + evidence JSON
```

`scripts/test.ps1` chạy cả renderer: `tsc --noEmit` rồi `vitest run`, qua
`scripts/test-frontend.ps1`. Bỏ qua bằng `-SkipRenderer` khi máy không có Node —
nhưng lúc đó renderer là **chưa được kiểm tra**, và script in ra đúng điều đó
chứ không báo xanh im lặng. Nếu không có `-SkipRenderer` mà thiếu `npm` thì
fail, không skip: đây là cùng lập luận `build-frontend.ps1` dùng cho build.

`scripts/build.ps1` build renderer trước khi build Rust. Lý do không phải tuỳ
thích: Tauri chỉ đọc `build.beforeBuildCommand` qua CLI `tauri` ngoài, còn script
này gọi `cargo` thẳng. Thiếu Node thì bước này chỉ cảnh báo, `cargo build` vẫn
chạy được nhờ placeholder trong `apps/desktop-app/build.rs` — nhưng
`wind-desktop-app.exe` lúc đó mở ra là trang "frontend not built".

Renderer có toolchain riêng, lệnh riêng (chạy trong `apps/desktop-app/`):

```powershell
npm ci                    # lần đầu; không dùng npm install (ADR-014 §5)
npm run typecheck         # tsc --noEmit
npm test                  # vitest run
npm run build             # tsc --noEmit && vite build -> dist/
npx vite                  # dev server, http://localhost:5173
```

`typecheck` và `test` đã nằm trong `scripts/test.ps1`, nên không cần chạy tay khi
làm việc Rust.

Node ghim ở `apps/desktop-app/.nvmrc`. Muốn chạy app với hot reload thì dùng
`cargo tauri dev` (nó tự chạy `beforeDevCommand`); `run.ps1 -Target app` thì build
tĩnh rồi mở cửa sổ.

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

Exit codes theo `docs/contracts/errors.md` §4: `0` ok, `2` input/config invalid, `10` policy denied, `11` approval pending, `12` cancelled, `13` verification failed, `14` conflict, `20` workspace error, `70` internal.

## 5. Cấu hình

- `config/wind.toml`, `config/logging.toml`, `config/policy.toml`, `config/sandbox.toml`,
  `config/tools.toml`, `config/agents.toml`, `config/providers.toml` là cấu hình
  workspace thật (không secret).
- Mẫu: `config/*.toml.example`; profile: `config/profiles/<name>.wind.toml` và
  `config/profiles/<name>.logging.toml`; lớp global trong
  `%APPDATA%\WindAgent\config` (hoặc `WIND_GLOBAL_CONFIG_DIR`).
- Precedence và allowlist environment: `config check` / `config show --effective`
  (`infrastructure/platform/wind-platform/src/configuration/loader.rs`).
- Không bao giờ commit API key/token; config chứa secret bị loader từ chối.

## 6. Test offline

- Rust: `cargo test --workspace --locked --all-features` (fixtures là dev-dependency).
- Python: `uv run --locked pytest` (schema contracts + protocol fixture).
- Không cần `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `GOOGLE_API_KEY`, `ANTHROPIC_API_KEY`.
- Fixture dùng `TempWorkspace` — không mutate repo developer.

## 7. Schema

Canonical source: Rust types trong `wind-kernel`/`wind-protocol`
(+ model protocol trong `wind-model`) → `wind schema generate` → `schemas/`.
`wind_runtime::diagnostics::schema::generate_all()`
(`runtime/wind-runtime/src/diagnostics/schema.rs`) ghép hai owner generator:
`wind-protocol` (command/event/error/ids/control/protocol-version) và
`wind-model` (model protocol).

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
| deps check fail | edge vi phạm [13-dependency-model.md](../13-dependency-model.md) | sửa import/dependency; cập nhật policy chỉ khi có ADR |

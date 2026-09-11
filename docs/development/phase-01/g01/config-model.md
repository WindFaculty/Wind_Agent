# G01 — Config Model

Trạng thái: implemented tại G01 (crate `wind-config`). Nguồn: [g01-foundation-and-ci.md](../g01-foundation-and-ci.md) §5, [ADR-011](../../../adr/ADR-011-bootstrap-and-deployment.md).

## 1. Precedence (thấp → cao)

```text
defaults -> global -> workspace -> profile -> environment -> CLI
```

| Layer | Vị trí | Ghi chú |
|---|---|---|
| defaults | built-in | luôn hợp lệ, không cần file |
| global | `%APPDATA%\WindAgent\config\{wind,logging}.toml` hoặc `WIND_GLOBAL_CONFIG_DIR` | thiếu → bỏ qua |
| workspace | `<workspace>\config\{wind,logging}.toml` | thiếu → bỏ qua |
| profile | `<workspace>\config\profiles\<profile>.{wind,logging}.toml` | profile chọn qua `--profile` / `WIND_PROFILE`, mặc định `local` |
| environment | allowlist bên dưới | không nạp toàn bộ environment |
| CLI | `AppOptions.cli_wind/cli_logging` (G01 chưa mở flag public) | thắng tuyệt đối trong phạm vi vận hành |

Merge theo từng field (`Option` layer): layer cao chỉ override field mà nó định nghĩa. Kết quả `EffectiveConfig` là immutable.

## 2. Trường nền tảng

`config/wind.toml`:

| Field | Default | Validation |
|---|---|---|
| `config_version` | `1` | khác `1` → reject |
| `runtime.runtime_root` | `.wind` | non-empty; relative resolve theo workspace root; lexically normalized |
| `runtime.profile` | `local` | `[A-Za-z0-9_-]+` |
| `runtime.shutdown_deadline_ms` | `5000` | `1..=600000` |
| `queue.writer_queue_size` | `1024` | `1..=65536` |
| `queue.enqueue_timeout_ms` | `250` | `1..=60000` |
| `diagnostics.telemetry` | `false` | bool |
| `features` | `[]` | mọi tên phải thuộc `KNOWN_FEATURES` (G01: rỗng) |

`config/logging.toml`:

| Field | Default | Validation |
|---|---|---|
| `level` | `info` | `trace|debug|info|warn|error` |
| `format` | `json` | `json|text` |
| `destination` | `stderr` | `stdout|stderr|file` |
| `file_path` | — | bắt buộc khi `destination="file"`; resolve theo runtime root |
| `max_file_size_mb` | `16` | `> 0` |
| `max_files` | `3` | `> 0` |

Unknown field bị từ chối (`deny_unknown_fields`) theo strictness của protocol-v1 §1.

## 3. Environment allowlist

```text
WIND_PROFILE, WIND_GLOBAL_CONFIG_DIR
WIND_RUNTIME_ROOT, WIND_SHUTDOWN_DEADLINE_MS
WIND_WRITER_QUEUE_SIZE, WIND_ENQUEUE_TIMEOUT_MS
WIND_TELEMETRY
WIND_LOG_LEVEL, WIND_LOG_FORMAT, WIND_LOG_DESTINATION
```

Biến khác không được đọc (test `config_006_environment_is_an_explicit_allowlist`).

## 4. Error contract

`ConfigError` chứa: `kind` (`Io|Parse|UnsupportedVersion|Validation|SecretDetected`), `file`, `field`, `reason`, `expected`, `actual?`.

Ví dụ:

```text
D:\...\config\wind.toml: runtime.shutdown_deadline_ms: invalid value; expected: 1..=600000; actual: 0
```

`wind config check --file <path>` và `wind config check` in location đầy đủ; `wind config show --effective` in JSON đã redact.

## 5. Secret policy

- Key nhạy cảm (`api_key`, `token`, `password`, `authorization`, `secret`, `credential`, `private_key`, ...) trong file config → `SecretDetected`, không parse tiếp.
- Value trông như credential (`sk-`, `gsk_`, `ghp_`, `Bearer `, `AKIA`, ...) → reject.
- Không có secret hợp lệ trong file config ở G01; secret store thuộc G03.
- Thông báo lỗi không chứa giá trị nhạy cảm (test `config_007_*`).

## 6. Invariants

- Config sai **không thể** tới runtime: `load -> merge -> validate` chạy trước `App::bootstrap` bước observability/dependencies.
- `doctor` chỉ đọc; không tạo `.wind`, không migrate.
- `runtime_root` nằm ngoài `allowed_paths` của agent tools (G04) khi ở trong workspace.

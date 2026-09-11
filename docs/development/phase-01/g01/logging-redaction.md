# G01 — Logging & Redaction

Trạng thái: implemented tại G01 (crate `wind-observability`). Nguồn: [g01-foundation-and-ci.md](../g01-foundation-and-ci.md) §6, invariants 65/66.

## 1. Structured logging

- Format: JSON (default) hoặc text; mọi record có `timestamp`, `level`, `target`, fields tùy event.
- Field chuẩn do caller truyền: `component`, `event`, `operation`, `correlation_id`, entity IDs khi có.
- Với bootstrap, `wind-app` luôn truyền `correlation_id` tường minh (không phụ thuộc span context), nên log xuyên component giữ cùng ID kể cả trong shutdown.
- Không có raw object dump: chỉ safe metadata đi vào logger.

## 2. Correlation propagation

```text
wind-cli
  │ correlation_id = corr_...
  ▼
wind-app (bootstrap.started → config.loaded → observability.ready
          → dependencies.validated → app.ready → shutdown)
  │ cùng correlation_id
  ▼
runtime/storage/model/tool (G02+)
```

Helper: `wind_observability::correlation_span(id)` + `component_span(name)`. Test `LOG-002` và `bootstrap_logs_share_the_correlation_id` xác nhận nhiều component cùng ID.

## 3. Redaction (defense in depth)

1. **Typed sensitive fields**: `Secret<T>` render `[REDACTED]` cho mọi `Debug`/`Display`; `Secret::from_sensitive` đăng ký giá trị vào scrubber registry.
2. **Scrubber registry**: `register_secret(value)`; khi ghi log, mọi occurrence (kể cả JSON-escaped) bị thay `[REDACTED]`.
3. **Pattern scrubber**: key nhạy cảm (`api_key: ...`, `authorization: Bearer ...`, `token=...`) và value prefix (`sk-`, `ghp_`, `Bearer `, `AKIA`, ...).
4. **JSON diagnostics redaction**: `redact_value` đệ quy theo key + value; dùng cho export/diagnostics.
5. **Redacting writer**: mọi format (JSON/text, kể cả debug) đi qua `RedactingWriter` trước khi ra stdout/stderr/file/test sink. Không dựa vào UI che chuỗi.

## 4. Coverage test (LOG-001..005)

| Test | Kịch bản | Kết quả |
|---|---|---|
| LOG-001 | Log event có timestamp/level/component/correlation | JSON parse được |
| LOG-002 | Nhiều component trong một bootstrap | Cùng correlation ID, đủ 4 component |
| LOG-003 | `sk-test-secret-value` trong authorization header | 0 raw match toàn log |
| LOG-004 | Debug mode + typed `Secret` + raw `api_key=` | 0 raw match, có `[REDACTED]` |
| LOG-005 | Secret nằm trong wrapped error (`error = %err`) | 0 raw match |

Bổ sung: `redact_json_handles_nested_structures`, `log_text_format_is_also_redacted`, CLI-006 (doctor không lộ secret trong config lỗi).

## 5. Giới hạn đã biết

- Registry là process-global (write-once per value); giá trị secret chưa đăng ký vẫn được pattern scrubber xử lý theo prefix phổ biến.
- File destination mở theo record; rotation/size enforcement thuộc G10.
- G03 phải chạy lại boundary test với provider thật trước khi bật live provider path.

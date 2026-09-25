# ADR-015 — Provider reliability: failure-aware routing, health và circuit breaker

- Trạng thái: **accepted** (P35)
- Owner: model gateway
- Ngày: 2026-09-16
- Giai đoạn sử dụng: P35 trở đi
- Nguồn: [model gateway](../07-model-gateway.md), [ADR-008](ADR-008-stream-commitment-and-budget.md), P34 canary evidence — `WIND_AGENT_RUNTIME.md` đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề

P34 benchmark cho thấy provider reliability là điểm yếu chính:

- KiraAI free pool rate limit ~18 requests/phút, thỉnh thoảng 5xx.
- HTTP status không phản ánh đúng semantic: có trường hợp HTTP 401 nhưng body
  báo `"AI service stream failed: temporarily unavailable"`.
- Gateway cũ retry tối đa `retry_max_attempts` trên cùng một route cho mọi lỗi
  retryable, không fallback (`fallback_enabled = false`): retry mù làm tăng tải,
  tăng latency, phí budget và giết task dù còn provider/model khác usable.

## 2. Ràng buộc

- Invariant replay/tool side effect của P34 là non-regression: missing tool
  result = 0, orphan tool result = 0, duplicate call ids = 0, malformed history
  = 0, duplicate side effects = 0, replay HTTP 400 = 0.
- Router không được parse provider payload; provider-specific parsing thuộc
  adapter/normalizer.
- Không retry/fallback sau commitment (ADR-008 invariant 28/29) và không được
  blind replay sau khi tool call đã emitted.
- `ProviderErrorKind` là frozen contract: chỉ thêm variant, không đổi tên.

## 3. Quyết định

1. **Canonical failure model** (`services/router/wind-model/src/domain/error.rs`):
   `ProviderError` là normalized error. Bổ sung các kind
   `SERVICE_UNAVAILABLE`, `OVERLOADED`, `MODEL_UNAVAILABLE`, `MODEL_NOT_FOUND`,
   `CONTENT_FILTERED`, `PROTOCOL_VIOLATION`; thêm `FailureScope`
   (Request/Model/Provider/Credential/Global) và `RetryDirective`
   (same route / same provider other model / other provider).
2. **Normalization** thuộc adapter (`infrastructure/adapters/wind-adapters/src/providers/normalize.rs`,
   gọi từ `infrastructure/adapters/wind-adapters/src/providers/openrouter_parse.rs`): kết hợp HTTP status + provider code + marker
   hẹp trong body + transport kind. 401 + "temporarily unavailable" là
   `SERVICE_UNAVAILABLE`; 401 + "invalid api key" là `AUTHENTICATION`. Không rõ
   thì giữ default theo status (401 vẫn là auth) chứ không đoán transient.
3. **Retry theo failure kind** (spec §11): transient retry 1 lần cùng route;
   rate limit/model-scope chuyển route ngay; auth/permission/invalid
   request/context/content-filter là terminal. Exponential backoff có bounded
   jitter; `Retry-After` được ưu tiên trong bounded limit.
4. **Provider health runtime-only** (`services/router/wind-model/src/routing/health.rs`), keyed
   theo provider instance và shared process-wide: `RateLimited`, `AuthFailed`,
   `CircuitOpen` + cooldown; sau cooldown chỉ một half-open probe.
5. **Circuit breaker**: threshold 3 lần fail trong window 30s, cooldown 30s,
   1 probe. Chỉ provider-scope transient failures tăng counter; rate limit,
   auth, model-scope, request-scope không tăng (spec §19/§22/§28).
6. **Routing budget per request** (`services/router/wind-model/src/routing/budget.rs`):
   max total attempts (6), provider switches (3), model switches (3); route đã
   bỏ đi không được quay lại (chống A→B→A).
7. **Route candidate** (`services/router/wind-model/src/routing/candidate.rs`): fallback chỉ
   được chọn khi vượt capability gate và budget gate trước dispatch.
8. **Stream safety**: `FailurePhase` phân biệt NotDispatched/RequestSent/
   StreamStarted/PartialOutput/ToolCallEmitted. Sau `PartialOutput` hoặc
   `ToolCallEmitted` không retry, không stitch (spec §23/§24).

## 4. Thay đổi hành vi (không im lặng)

| Khía cạnh | Trước P35 | Sau P35 |
|---|---|---|
| Retry | mọi lỗi retryable retry cùng route tới `retry_max_attempts` rồi fallback | chỉ Timeout/Connection/5xx/Overloaded/Malformed/StreamInterrupted retry cùng route; kind khác chuyển route hoặc terminal |
| Rate limit | retry cùng provider | cooldown provider + chuyển provider |
| Auth | retryable=false nhưng vẫn thử fallback candidate kế tiếp | terminal, mark `AuthFailed` |
| Model unavailable | coi như lỗi provider, có thể retry | chuyển model/provider, không đánh giá provider xấu |
| Provider outage | retry từng request | circuit breaker mở, các request sau skip provider |
| Context | có thể degrade provider | không chạm provider health |
| Tool call emitted rồi stream lỗi | có thể retry/fallback (chưa commit) | terminal, không replay |
| `retry_max_attempts` | số lần thử vật lý tối đa / candidate | giữ nguyên nghĩa: số lần thử vật lý tối đa / route |

## 5. Ảnh hưởng

- `config/providers.toml` `[gateway]` thêm khoá optional
  (`router_max_*`, `circuit_breaker_*`, `rate_limit_cooldown_ms`); file cũ vẫn
  hợp lệ vì mọi khoá mới có default an toàn.
- `schemas/model-protocol.schema.json` chỉ mở rộng enum `providerErrorKind`.
- Observability mới qua `tracing`: `provider.request.attempt/failed`,
  `provider.retry.scheduled`, `provider.cooldown.started`,
  `provider.circuit.open/half_open/closed`, `router.route.selected/skipped`,
  `router.routes_exhausted`.
- Exhaustion trả `GatewayError { exhausted: true }`; `to_runtime_error` đính
  kèm `routes` summary an toàn (không credential).

## 6. Invariants liên quan

26, 27, 28, 29 (ADR-008); I03/I05; replay invariants P34.

## 7. Evidence

- `services/router/wind-model/tests/provider_reliability.rs` — 18 tests:
  fallback 429, cooldown shared, circuit breaker + concurrent storm, exhaustion,
  model-scope, auth terminal, invalid request terminal, context health-neutral,
  tool-call terminal, partial output terminal, pre-stream fallback, budget,
  retry-then-recover, capability-incompatible fallback.
- `infrastructure/adapters/wind-adapters/tests/provider_fault_matrix.rs` — 6 tests: full fault
  matrix theo kind, tool-call disconnect, Retry-After cooldown, 503 burst,
  auth, context.
- `infrastructure/adapters/wind-adapters/src/providers/normalize.rs` — unit tests cho KiraAI
  429 (tiếng Việt), 401 temporary outage, 401 auth thật, OpenRouter matrix.

## 8. Điều kiện còn lại

- Half-open probe chỉ chạy trong process; nhiều process cùng provider sẽ có
  health độc lập (chấp nhận cho single-process runtime hiện tại).
- Chưa có adaptive routing/scoring; thứ tự route vẫn do cấu hình quyết định.

## Ghi chú sau cấu trúc 2026-09

Quyết định giữ nguyên; chỉ cập nhật vị trí file sau khi cây thư mục được dọn lại:

- core/model/wind-model/ → services/router/wind-model/.
- wind-adapters/ (viết tắt) → infrastructure/adapters/wind-adapters/.
- Tài liệu nguồn WIND_AGENT_RUNTIME.md đã bị xoá; dùng
  [model gateway](../07-model-gateway.md) làm tài liệu nguồn thay thế.

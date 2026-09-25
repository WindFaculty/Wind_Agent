# ADR-016 — Model cost / access policy: FREE_ONLY mặc định và explicit paid authorization

- Trạng thái: **accepted** (P36)
- Owner: model gateway (policy) + provider catalog (classification)
- Ngày: 2026-09-16
- Giai đoạn sử dụng: P36 trở đi
- Nguồn: [ADR-015](ADR-015-provider-reliability-routing.md), [model gateway](../07-model-gateway.md), P35 smoke evidence, P36 2-task smoke + FREE_ONLY canary (`benchmark_runs/terminal_bench_2_1/p36_smoke/SMOKE_SUMMARY.md`) — `WIND_AGENT_RUNTIME.md` đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề

P35 đã làm provider routing bền vững (retry/fallback/cooldown/circuit/budget),
nhưng router không biết giá model. Hệ quả:

- Một model trả phí nằm trong `fallback_models` có thể được dispatch âm thầm
  khi free route lỗi — phát sinh chi phí ngoài ý muốn.
- Không có khái niệm "free / paid / unknown" trong canonical model metadata.
- Không có giao kèo backend/config để UI sau này xem cost class và cấp/thu hồi
  quyền dùng paid model.

## 2. Ràng buộc

- Không rewrite P35. Canonical error normalization, retry/fallback semantics,
  provider health, cooldown, circuit breaker, routing budget, stream
  commitment barrier, replay safety, exactly-one terminal Error, tool-call
  side-effect safety, adapter registry `(protocol, provider)` đều giữ nguyên.
- Không suy luận free/paid từ tên model trong routing core
  (`ends_with(":free")`, `contains("free")` bị cấm). Provider metadata được
  normalize ở provider layer thành canonical `ModelCostClass`.
- Paid model chỉ được eligible khi có authorization tường minh ở mức
  `(provider, model)`; fail-closed cho mọi trường hợp thiếu metadata.
- Reliability router không được bypass access gate.

## 3. Quyết định

1. **Canonical vocabulary** (`services/router/wind-model/src/domain/access.rs`):
   - `ModelCostClass { Free, Paid, Unknown }` — không dùng `is_free: bool` vì
     boolean không phân biệt Paid với "metadata unavailable".
   - `CostRoutingMode { FreeOnly, AuthorizedPaidFallback }`, default
     `FreeOnly`. `AuthorizedPaidPreferred` was removed in P37: a paid route
     never precedes an eligible free route in any mode.
   - `UnknownCostPolicy { Deny }` — chỉ tồn tại biến thể fail-closed.
   - `PaidModelAuthorization { provider, model, enabled }` — keyed theo
     provider+model; `enabled=false` lưu trạng thái đã thu hồi.
   - `ModelAccessSkipReason { PaidNotAuthorized, UnknownModelCost,
     PaidDeferredUntilFreeExhausted, ModelAccessDenied }` — typed diagnostics.
2. **Canonical descriptor** (`catalog::ModelRecord`): thêm field `cost_class`.
   Phân loại có nguồn gốc rõ ràng:
   - OpenRouter: từ `pricing` đã xác minh (`pricing_cost_class`): mọi thành
     phần dương `-> Paid`; input+output đã xác minh bằng 0 `-> Free`; thiếu/
     không xác minh được `-> Unknown`.
   - KiraAI: provider metadata khai báo free tier (`glm-5.3-free`,
     `deepseek-v4-flash-free`) `-> Free`; `glm-5.3-flash` chỉ có giá VND
     (không phải USD pricing đã xác minh) `-> Unknown` (default deny).
   - Scripted (deterministic CI/demo provider) `-> Free` vì không phát sinh
     chi phí.
   - Catalog validate: `cost_class` khai báo không được mâu thuẫn với pricing
     đã xác minh (record Free + giá dương bị từ chối).
3. **Access policy** (`routing::access`): `ModelAccessPolicy` pure + snapshot.
   `decide(model)`:
   ```text
   Free                        -> Eligible
   Paid + FreeOnly             -> Denied(PaidNotAuthorized)
   Paid + authorized           -> Eligible (mode AuthorizedPaid*)
   Paid + no/disabled auth     -> Denied(PaidNotAuthorized)
   Unknown (bất kể mode/auth)  -> Denied(UnknownModelCost)
   ```
   `ModelAccessPolicyHandle` giữ revision; mỗi logical request lấy một
   `PolicySnapshot` tại `stream_inner` và giữ nguyên cho mọi retry/fallback.
   Thay đổi config/UI giữa request chỉ ảnh hưởng request mới.
4. **Candidate builder** (`routing::candidate`): áp access gate cùng lúc với
   capability/budget gate. Candidate bị deny vẫn nằm trong danh sách với
   `CandidateAccess::Denied(reason)` để exhaustion summary giải thích lý do;
   ranking stable: eligible free trước eligible paid (Fallback mode), paid
   authorized trước free (Preferred mode), denied luôn cuối. Configured order
   được giữ trong từng rank.
5. **Dispatch** (`application::dispatch`): access gate chạy trước adapter
   lookup, health, credential và `AttemptLedger::authorize`:
   - 0 network dispatch,
   - 0 physical-attempt budget tiêu thụ,
   - `AttemptRecord` additive: `cost_class`, `access_skip_reason`, `attempt=0`,
     `skipped=true`.
   Khi toàn bộ candidate bị deny: terminal `MODEL_ACCESS_DENIED`
   (`ProviderErrorKind` mới, additive) với details `routing_mode`,
   `policy_revision`, số lượng `paid_not_authorized`/`unknown_model_cost`.
6. **Config** (`config/providers.toml`, optional, backward-compatible):
   ```toml
   [routing.cost]
   mode = "free_only"            # free_only | authorized_paid_fallback
   unknown_model_policy = "deny" # chỉ "deny"
   pricing_ttl_ms = 604800000    # P37: pricing evidence max age (7 days mặc định)

   [[routing.cost.authorized_paid_models]]
   provider = "openrouter"
   model = "some/model"
   enabled = true
   ```
   Không có `[routing.cost]` ⇒ FREE_ONLY / DENY / không authorization. Đây là
   behavior change có chủ đích (mục 5).
7. **Provider extensibility**: routing/access core chỉ đọc `ModelRecord`,
   `ModelCostClass`, `ModelAccessPolicy`. Provider mới chỉ cần adapter/catalog
   source + cấu hình; không sửa access-policy algorithm. Thêm provider lần 3
   được chứng minh bằng test `cost10_third_provider_needs_no_core_change`.

## 4. Phân chia trách nhiệm

```text
Cost/Access Policy  quyết định NHỮNG route nào được dùng.
Reliability Router  quyết định eligible route fail/retry/fallback NHƯ THẾ NÀO.
```

Pipeline P36:

```text
Request
  -> resolve provider/model catalog
  -> Candidate Builder
  -> Access/Cost eligibility   (ModelAccessPolicy snapshot)
  -> Capability eligibility
  -> Context/Budget eligibility
  -> Health eligibility
  -> Cost-class ranking
  -> Dispatch (P35 reliability)
```

## 5. Thay đổi hành vi (không im lặng)

| Khía cạnh | Trước P36 | Sau P36 |
|---|---|---|
| Default routing | mọi model cấu hình đều có thể dispatch | FREE_ONLY: paid/unknown bị skip |
| Paid fallback | được dispatch nếu cấu hình | chỉ dispatch khi có authorization provider+model tường minh |
| Unknown pricing | không có khái niệm | deny mặc định, không bao giờ assume free |
| Model name `:free` | không dùng | vẫn không dùng trong routing core |
| Candidate diagnostics | lý do health/capability/budget | thêm `cost_class` + `access_skip_reason` typed |
| `wind setup` default model | `openai/gpt-4o-mini` (paid) | `inclusionai/ling-3.0-flash-vl:free` (verified free; setup tạo config chạy được với FREE_ONLY) |
| `[gateway]` config cũ | hợp lệ | vẫn hợp lệ (mọi khoá mới optional) |

## 6. Invariants (COST-01..COST-12)

```text
COST-01 Default routing mode is FREE_ONLY.
COST-02 Paid model cannot dispatch without explicit authorization.
COST-03 Unknown cost cannot dispatch by default.
COST-04 Fallback cannot bypass paid authorization.
COST-05 Retry cannot bypass paid authorization.
COST-06 Circuit breaker cannot bypass paid authorization.
COST-07 Paid authorization is provider+model scoped.
COST-08 Access policy is snapshotted per logical request.
COST-09 Catalog transition FREE->PAID requires explicit authorization.
COST-10 Adding a provider does not require modifying routing core.
COST-11 Skipped paid candidates do not consume physical-attempt budget.
COST-12 No credential or secret appears in access diagnostics.
```

## 7. Evidence

- `services/router/wind-model/src/domain/access.rs` — unit tests (roundtrip,
  fail-closed, provider+model scope).
- `services/router/wind-model/src/domain/pricing.rs` — `pricing_cost_class` unit
  tests (partial/negative/non-finite metadata là Unknown).
- `services/router/wind-model/src/catalog/static_catalog.rs` — builtin classes +
  declared-class-vs-pricing validation.
- `services/router/wind-model/src/routing/access.rs`, `services/router/wind-model/src/routing/candidate.rs` —
  policy/ranking unit tests.
- `services/router/wind-model/tests/model_access_policy.rs` — 18 integration tests
  (COST-01..COST-12, deterministic scripted ports, không network).
- `infrastructure/platform/wind-platform/src/configuration/provider/tests.rs` — config
  defaults, parse, malformed/duplicate rejection, layering.
- P35 regression giữ nguyên xanh: `provider_reliability` (20),
  `provider_fault_matrix` (6), `gateway_pipeline`, `stream_invariants` (4),
  `model_contract` (11).

## 8. Điều kiện còn lại

- Live provider metadata refresh chưa tồn tại: `cost_class` hiện được khai
  báo trong static catalog từ metadata đã quan sát. Khi có dynamic catalog,
  provider adapter/source normalize `/models` thành `ModelRecord` với
  `cost_class` và `StaticModelCatalog::new` validate như trên.
- UI authorize/revoke: backend contract đã có (`PolicySnapshot`,
  `ModelAccessPolicyHandle::{authorize_paid,revoke_paid}`,
  `ModelFacade::{access_policy,authorize_paid_model,revoke_paid_model}`,
  `wind models --json` cost_class/authorized/eligible, `wind providers` JSON
  `routing.cost`). Persist vào `config/providers.toml` là việc của phase UI.
- `PaidDeferredUntilFreeExhausted` chỉ xuất hiện trong exhaustion summary khi
  budget/deadline kết thúc trước khi paid candidate được chạm tới.

## 9. Addendum P37 — hardening

P36 giữ nguyên semantics; P37 bịt các lỗ hổng vận hành:

1. **Pricing freshness** — `ModelRecord.cost_evidence` (`ModelCostEvidence {
   source, observed_at, ttl_ms }`). `ModelAccessPolicy` có `pricing_ttl_ms`
   (default `DEFAULT_PRICING_TTL_MS` = 7 ngày; config
   `[routing.cost].pricing_ttl_ms`). `ModelRecord::effective_cost_class(now,
   ttl)` fail-closed: Unknown giữ Unknown; non-Unknown thiếu evidence hoặc
   evidence hết hạn → Unknown → deny (kể cả khi đã authorize). Catalog
   validation từ chối non-Unknown class không có evidence/source rỗng.
   `PolicySnapshot::evaluated_at` chốt thời điểm đánh giá cho toàn bộ
   retry/fallback của một logical request.
2. **Routing mode** — chỉ còn `FreeOnly` và `AuthorizedPaidFallback`;
   `authorized_paid_preferred` bị xoá khỏi vocabulary/config/ADR.
3. **Shared provider health** — `ProviderHealthStore` trait (wind-model) với
   `InMemoryProviderHealthStore` (default) và `SqliteProviderHealthStore`
   (wind-adapters, `.wind/state/provider_health.db`, WAL + `BEGIN IMMEDIATE`).
   Key = `provider + credential/account` (`provider_health_key`), wall-clock
   ms, không lưu secret. `ModelGatewayService::with_health_store` là điểm
   inject ở composition root; worker A nhận 429 thì worker/process B skip
   cùng account ngay trước dispatch.
4. **Rate-limit coordination** — `Retry-After` được tôn trọng và bound; khi
   provider không gửi metadata, cooldown escalate theo streak 429 liên tiếp
   (base, 2x, 4x, …, cap `rate_limit_cooldown_max_ms`). Normalizer xếp
   upstream-wrapper 400 (“Provider returned error”) thành
   `ServiceUnavailable` (retryable, switchable) thay vì `InvalidRequest`
   terminal.
5. **Tool-payload compatibility** — catalog chỉ bật `TOOLS` cho model đã
   verify bằng probe với đúng payload Wind (sp-08); model text-only
   (`z-ai/glm-5.2:free`) khai báo `Tools: Unsupported` nên capability gate
   loại trước network dispatch.
6. **Observability** — metrics mới: `paid_dispatch_count`,
   `unknown_dispatch_count`, `rate_limit_events`, `cooldown_skips`,
   `routes_exhausted`.

## Ghi chú sau cấu trúc 2026-09

Quyết định giữ nguyên; chỉ cập nhật vị trí file sau khi cây thư mục được dọn lại:

- core/model/wind-model/ → services/router/wind-model/.
- File cấu hình provider nằm ở `config/providers.toml`.
- Tài liệu nguồn WIND_AGENT_RUNTIME.md đã bị xoá; dùng
  [model gateway](../07-model-gateway.md) làm tài liệu nguồn thay thế.

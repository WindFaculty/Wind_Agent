# ADR-018 — Target v1 baseline: ownership, source-of-truth stores, channel boundaries và strangler migration

- Trạng thái: **accepted** (WA00 — 2026-09-17)
- Owner: runtime composition (task lifecycle) + services/router (request lifecycle); các capability owner theo batch WA02
- Ngày: 2026-09-17
- Giai đoạn sử dụng: WA01 trở đi
- Nguồn: [ADR-017](ADR-017-standalone-router-service-and-request-lifecycle.md), [ADR-004](ADR-004-sqlite-durability-and-writer.md), [ADR-005](ADR-005-filesystem-artifact.md), [ADR-012](ADR-012-schema-and-migration-lifecycle.md), [ADR-013](ADR-013-verification-and-controller-ownership.md), [ADR-015](ADR-015-provider-reliability-routing.md) — bộ tài liệu target v1 (kiến trúc đích, inventory, baseline, claim-evidence, migration-map, acceptance-matrix) đã bị xoá khi dọn lại cây thư mục 2026-09; xem [authority-boundaries](../architecture/authority-boundaries.md) và [capability catalog](../architecture/capability-catalog.json)

## 1. Vấn đề

WA00 xác minh hiện trạng bằng metadata, code graph, test thật và fault harness. Các vấn đề cần một quyết định kiến trúc trước khi WA01 sửa runtime:

1. **Hai owner tiềm năng cho retry/health.** `wind-model` (in-process `ModelGatewayService`) giữ `RetryPolicy`, routing budget, provider health; `wind-router` (ADR-017) cũng sở hữu retry/fallback ở request level và dựng gateway có RetryPolicy bên trong → retry hai tầng khi router bật. Provider health tồn tại hai implementation (`InMemoryProviderHealthStore` trong wind-model, `SqliteProviderHealthStore` trong adapters) cùng hoạt động ở hai composition.
2. **Ranh giới request/task chưa được khóa trong vận hành.** Chọn route bằng env (`WIND_ROUTER_URL/ADDR`) là điểm compatibility duy nhất, nhưng chưa có ADR nào chốt: gateway in-process có còn được phép retry khi nằm dưới router hay không, và client (Wind) được retry gì.
3. **Source-of-truth stores phân tán.** `wind.db` (nghiệp vụ), `router.db` (request lifecycle), `provider_health.db`, intelligence index, artifact bytes + metadata. Chưa có tuyên bố chính thức store nào là authority cho cái gì, dẫn tới nguy cơ hai writer cho cùng policy.
4. **Recovery hold chặn tiếp tục công việc.** Fault harness P3 chứng minh: sau crash tại durable boundary, turn bị `RECOVERY_HOLD` và `wind run` retry cùng idempotency key thất bại, không có đường non-interactive để tiếp tục (F-P3-1).
5. **Nợ cấu trúc.** `wind-adapters` là god-package (948 graph nodes, 28 test target); `tests/README.md` trỏ layout cũ; `runtime/wind-runtime` là composition root fan-out toàn bộ; `tasks`/`agents` chỉ có fixture writer.
6. **Baseline chưa ổn định.** Flake process spawn `CreateProcessW win32 2` dưới tải song song (F-P2-1) làm gate `scripts/check.ps1` fail ~1/10.

## 2. Ràng buộc

- **Non-regression WA00 baseline**: revision `8bf74d5`, `scripts/check.ps1` PASS (rust 1021/0/3 + dependency + schema + python + doctor), scripted success/failure fixtures, fault harness. Không thay behavior trong PR di chuyển file.
- **ADR-017 không bị thay thế**: request lifecycle thuộc router; commitment barrier chuyển từ `StreamAssembler` sang service; **không tạo retry policy thứ ba** — mọi thay đổi retry phải là loại bỏ tầng thừa hoặc forward theo ADR-017 §3.5.
- **Một source-of-truth cho mỗi state machine/table group**; giai đoạn chuyển tiếp cấm hai owner ghi policy cạnh tranh (target §10).
- **Schema forward-only** (ADR-012): migration đã phát hành là immutable; số migration tiếp theo chọn từ inventory thực tế.
- **Không secret qua ranh giới sai**: khi router-backed, Wind không giữ provider credential; attempt log chỉ có `credential_ref`.
- **Strangler, không big-bang**: mỗi batch giữ compile + test + rollback; shim chỉ forward tới một implementation, có consumer list và phase gỡ.

## 3. Quyết định

### 3.1 Owner runtime/router (khóa theo ADR-017 §3.1)

| Vùng | Owner | Ghi chú |
|---|---|---|
| Task lifecycle: mục tiêu task, turn/session state, tool execution, verification, history | Wind runtime (`runtime/wind-runtime` + capability owners) | Giữ nguyên như baseline |
| Request lifecycle: admission, credential/quota, retry/fallback, deadline, persistence, 1 committed outcome | `wind-router` service | Khi router được cấu hình, `RouterModelPort` là route của agent |
| Gateway in-process | `wind-model` (thư viện) | Vẫn dựng cho diagnostics/test đối chiếu; **không phải route của agent khi router bật**; không được retry khi nằm dưới router |

**Quyết định retry**: loại bỏ retry hai tầng theo ADR-017 §3.5(4). Khi router-backed, client chỉ reconnect (`request_id` + `after_seq`) và gửi cancel; `RetryPolicy`/`RoutingBudgetPolicy`/health/cooldown chỉ còn hiệu lực trong service. Việc loại bỏ thuộc WA01.P2 (B04), không thực hiện ở WA00.

### 3.2 Source-of-truth stores

| Store | Authority | Ai ghi | Ghi chú |
|---|---|---|---|
| `wind.db` (`.wind/state/wind.db`) | Nghiệp vụ Wind: sessions/turns/events/tool/approval/verification/artifacts metadata | adapters persistence theo owner | Single-writer qua `writer.lock.db` (ADR-004) |
| `router.db` | Logical request lifecycle + physical attempts + SSE event log | `wind-router` | Không transaction chung với `wind.db`; liên kết bằng ID/cursor (WA01.P1) |
| `provider_health.db` | Provider health | **Chuyển authority về router** khi router-backed; giai đoạn chuyển tiếp giữ store hiện tại nhưng **một owner ghi policy** (WA01.P2, B05) | Không hai writer policy cạnh tranh |
| `.wind/intelligence/` | Code intelligence index | adapters intelligence | **Rebuildable cache**, không phải authority; xóa/rebuild được |
| Artifact bytes (`.wind/artifacts`) + metadata `artifacts`/`artifact_orphans` | Bytes là authority, DB là metadata/ref | ArtifactStore | Hash kiểm tra chéo; recovery scan orphan (ADR-005) |
| `schema_versions` | Lịch sử migration | platform migration runner | Checksum immutable (ADR-012) |

### 3.3 Channel boundaries

| Kênh | Cơ chế | Quy tắc |
|---|---|---|
| CLI ↔ runtime | In-process facade (`WindRuntime`), CLI facade-only | Không import core/adapters; exit code theo contract `docs/contracts/cli.md` |
| Runtime ↔ router | Loopback HTTP/SSE, `WIND_ROUTER_TOKEN`, version header | Payload chỉ chứa ID/cursor/policy constraint; không credential từ Wind |
| Desktop/host (WA03) | Named pipe + allowlist command, peer auth | Không generic shell bridge; không secret qua IPC; mọi command qua execution gate |
| Tool ↔ workspace | `ResolvedWorkspaceContext` + handle-relative mechanics | `cwd` không bao giờ thành authority; sandbox theo side-effect class |

### 3.4 Compatibility và strangler migration

- **Điểm compatibility duy nhất**: chọn route model bằng env/config (`WIND_ROUTER_URL`/`WIND_ROUTER_ADDR`, `RuntimeOptions.router_url`). Không Cargo feature; không nhánh mã nguồn thứ hai.
- **Shim policy**: một forwarder tới một implementation; ghi consumer list + phase gỡ; không giữ hai implementation hoạt động như hai source-of-truth.
- **Batch** (chốt ở `migration-map.md` §4): B0 (WA01, không đổi cây) → B1 kernel/platform + services/router → B2 workspace/security → B3 intelligence/execution → B4 agent + catalog. Mỗi batch tự đứng được (compile + test + rollback), tách behavior fix thành PR riêng.
- **Baseline khóa**: mọi batch phải chạy lại `scripts/check.ps1`, acceptance matrix S01–S16 hiện có, và fault harness `scripts/wa00-fault-harness.ps1`; kết quả ghi vào evidence của phase tương ứng.

### 3.5 Baseline được khóa

Revision `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9` + evidence P1–P3 (`artifacts/evidence/target-v1/WA00/{20260917T144919Z,20260917T152517Z,20260917T160247Z}-8bf74d5/`) là tham chiếu non-regression. Không sửa evidence cũ; phát hiện mới ghi vào run mới.

## 4. Thay đổi hành vi (không im lặng)

| Khía cạnh | Baseline (WA00) | Sau khi thực hiện (WA01/WA02) |
|---|---|---|
| Retry khi router bật | Gateway bên trong service vẫn có RetryPolicy → hai tầng | Một tầng: client chỉ reconnect/cancel; retry/budget/health thuộc service |
| Provider health | Hai store (SQLite adapters + in-memory wind-model) ở hai composition | Một authority (router) + một writer policy; store hiện tại chỉ còn là backend |
| Lost-submit host | Retry cùng key fail exit 70 (RECOVERY_HOLD) | Retry resume đúng logical request hoặc finalize trung thực + đường tiếp tục non-interactive (B02/B03) |
| Flake process spawn | `exec` fail ngẫu nhiên dưới tải (win32 2) | Spawn ổn định dưới tải; p27 + harness stress pass (B01) |
| Tài liệu layout | `tests/README.md` trỏ crate đã xóa | Sửa theo migration-map khi batch chạm tới (WA02.P5) |

## 5. Ảnh hưởng

- **Packages**: `services/router/wind-router` (owner request), `services/router/wind-model` (thư viện dùng chung), `runtime/wind-runtime` (composition), `infrastructure/adapters/wind-adapters` (tách dần theo batch), `apps/cli` (không đổi contract).
- **Test**: thêm fault test host↔router interleaving (B06), stress process spawn (B01), recovery hold (B02/B03); các suite hiện có giữ nguyên.
- **Vận hành**: `wind router` admin/metrics là bề mặt chính thức; `WIND_ROUTER_*` env là cấu hình chuẩn; backup/restore giữ nguyên (ADR-005, WA10).
- **Tài liệu**: inventory/contract-map/migration-map là bản đồ chuẩn; ledger migration trong docs/refactor/ đã bị xoá khi dọn lại cây thư mục 2026-09.

## 6. Invariants liên quan

1. Một logical request → một committed outcome (ADR-017; ADR-008).
2. Không blind replay tool/effect sau crash; operation unknown phải trung thực (ADR-007).
3. Verification deterministic quyết định completion; model text không bao giờ tự đánh dấu hoàn thành (ADR-013).
4. `cwd` không bao giờ là authority; path resolution theo workspace registry (ADR-006).
5. Migration đã phát hành immutable, checksum fail-closed (ADR-012).
6. Không credential trong DTO/event/log/attempt (ADR-001, ADR-017).

## 7. Evidence

- P1 inventory/contract-map: `artifacts/evidence/target-v1/WA00/20260917T144919Z-8bf74d5/`.
- P2 baseline + fixtures: `artifacts/evidence/target-v1/WA00/20260917T152517Z-8bf74d5/` (check-p2-rerun.log, fixtures/t3-*, thư mục p27-parallel).
- P3 claim-evidence + fault harness: `artifacts/evidence/target-v1/WA00/20260917T160247Z-8bf74d5/` (suite-*.log, fixtures/fault-harness-report.json, fixtures/lost-submit).
- Acceptance matrix S01–S16 và claim-evidence là nguồn phân loại CONFIRMED/REFUTED/UNKNOWN.

## 8. Điều kiện còn lại

1. **F-P3-1**: chọn giải pháp tiếp tục sau recovery hold (resume logical request vs finalize + yêu cầu submit mới) — WA01.P1 quyết định trong PR đầu; ADR này chỉ chốt rằng phải có đường non-interactive và không replay effect.
2. **Vị trí health store sau khi gom về router**: **đã chốt (WA01 B05, 2026-09-17)** — router mở store SQLite riêng cạnh `WIND_ROUTER_DB` (`<dir>/provider_health.db`) và là writer duy nhất khi router-backed; runtime Wind không mở `.wind/state/provider_health.db` ở chế độ router (dùng store in-process cho gateway chỉ để diagnostics), store không mở được thì service degrade về in-process. Migration/rollback: không đổi schema; xóa store router = reset health về trạng thái healthy.
3. **Chuyển `docs/adr/` → docs/decisions/**: theo WA02.P5.T2, giữ ID ADR-017/018 ổn định. Chưa thực hiện; thư mục docs/decisions/ không tồn tại.
4. **Disk quota (S15)** và **live provider suites**: owner WA10/WA01 khi có cơ chế đo/grant; chưa có quyết định ở đây.

## Ghi chú sau cấu trúc 2026-09

Quyết định của ADR này **không thay đổi**; phần dưới chỉ ghi nhận việc cây thư mục đã
chuyển xong.

- **Chương trình WA00–WA10 đã hoàn tất.** Bản đồ inventory / baseline /
  claim-evidence / migration-map / acceptance-matrix, cùng windagent_development_plan.md,
  WindAgent_Target_Architecture_v1.md, windagent_target_architecture.md và các
  thư mục docs/development/, docs/refactor/, docs/architecture/target-v1/,
  docs/operations/target-v1/ **đã bị xoá** khi dọn lại cây thư mục; không link
  tới được nữa. Thay vào đó dùng
  [capability catalog](../architecture/capability-catalog.json),
  [authority-boundaries](../architecture/authority-boundaries.md),
  [invariant traceability](../architecture/invariant-traceability.md) và bằng
  chứng dưới `artifacts/evidence/target-v1/`.
- **Vị trí crate đã đổi**: crates/wind-router/ → `services/router/wind-router/`;
  core/model/wind-model/ → `services/router/wind-model/`;
  `runtime/wind-runtime` và `infrastructure/adapters/wind-adapters` giữ nguyên.
- **Quyết định ở §3 vẫn là bản ghi chuẩn**: ownership table, source-of-truth store,
  channel boundary và nguyên tắc strangler không bị sửa bởi lần dọn thư mục này.

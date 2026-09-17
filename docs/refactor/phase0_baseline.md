# Phase 0 Baseline Manifest — Standalone Router Service

Tài liệu này chốt baseline trước khi tách router thành service độc lập
([ADR-017](../adr/ADR-017-standalone-router-service-and-request-lifecycle.md)).
Mọi phase 1→7 so sánh với file này. Số liệu đo trực tiếp ngày **2026-09-17**.

## 1. Định danh baseline

| Trường | Giá trị |
|---|---|
| Baseline branch | `fix/g04-full-stabilization-before-g05` |
| Baseline commit (full) | `c52c7976844f3c449229a9195fb3f95091e55bbe` |
| Baseline commit (short) | `c52c797` |
| Commit subject | `feat: implement provider reliability routing, cost controls, and access policies` |
| Commit time | 2026-09-17 08:04:49 +0700 |
| Ngày ghi nhận | 2026-09-17 |
| Kế hoạch tham chiếu | `wind_agnet_v2.md` (P0 → P7) |

Nguồn: `git rev-parse HEAD`, `git log -1 --format=%H/%s/%ci`.

### 1.1 Trạng thái worktree

```text
 M wind_agnet_v2.md      (kế hoạch đã cập nhật, chưa commit)
?? .tasks/               (thư mục task assignment, untracked)
```

Không có file sản phẩm (`*.rs`, `Cargo.toml`, schema) nào bị sửa ở Phase 0.
Toàn bộ thay đổi Phase 0 nằm trong `docs/` và `.tasks/`.

## 2. Crate và test suite liên quan model/routing

### 2.1 Crate sản phẩm

| Crate | Vai trò | Điểm vào liên quan |
|---|---|---|
| `core/model/wind-model` | Model capability core: domain, catalog, routing, ports, streaming, application (gateway) | `application/{gateway,dispatch,attempt}.rs`, `routing/{access,budget,candidate,health,instance,options,timeouts,backoff}.rs`, `streaming/assembler.rs` |
| `adapters/wind-adapters` | Provider adapters (OpenRouter, Scripted), persistence, secrets, tooling | `src/agent/model.rs` (`GatewayModelPort`), `src/providers/*`, `src/persistence/model/usage.rs`, `src/secrets/*` |
| `runtime/wind-runtime` | Composition root, facade-only runtime | `src/composition/providers.rs` (dựng gateway), `src/facade/{agents,models}.rs` |
| `core/agent/wind-agent` | Agent core: model step, response/failure commit, cancellation | `src/execution/model_step.rs`, `src/execution/{response_commit,failure_commit}.rs`, `src/ports/model_port.rs` |
| `apps/cli` | Thin client, consumer renderer | `src/commands/chat.rs`, `src/commands/tooling.rs`, `src/bin/wind-crash-helper.rs` |
| `core/kernel/wind-kernel` | Id/timestamp vocabulary | `IdSource`, `ToolCallId`, `Timestamp` |
| `platform/wind-platform` | Config/storage/messaging | `configuration/provider`, `database::Storage` |
| `crates/wind-fixtures` | Deterministic fixtures (dev-only) | `src/provider.rs`, `src/legacy.rs` |

`wind-model` production dependency chỉ gồm `wind-kernel`, `serde`,
`serde_json`, `thiserror`, `tracing` (không transport, không storage, không
secret store). Đây là ranh giới phải giữ khi tách service: service tái sử dụng
`wind-model` làm thư viện core, **không fork logic routing**.

### 2.2 Test suite liên quan

| Suite | Số test | Kiểu giả định |
|---|---:|---|
| `core/model/wind-model/tests/model_access_policy.rs` | 23 | in-process gateway + scripted port (COST-01..12) |
| `core/model/wind-model/tests/provider_reliability.rs` | 20 | in-process gateway (P35 retry/fallback/health) |
| `core/model/wind-model/tests/model_contract.rs` | 11 | canonical protocol contract |
| `core/model/wind-model/tests/stream_invariants.rs` | 4 | commitment barrier, one terminal error |
| `core/model/wind-model/tests/model_schema_drift.rs` | 2 | schema drift |
| `adapters/wind-adapters/tests/gateway_pipeline.rs` | 18 | in-process gateway qua adapter |
| `adapters/wind-adapters/tests/scripted_matrix.rs` | 7 | scripted provider matrix |
| `adapters/wind-adapters/tests/provider_fault_matrix.rs` | 6 | fault taxonomy theo kind |
| `adapters/wind-adapters/tests/provider_health_store.rs` | 2 | shared health store (SQLite) |
| `runtime/wind-runtime/tests/g03_chat.rs` | 11 | full runtime in-process (chat) |
| `runtime/wind-runtime/tests/g04_e2e.rs` | 10 | full runtime in-process (e2e) |
| `runtime/wind-runtime/tests/g04_stabilization.rs` | 6 | terminal-state/cancel invariants |
| `runtime/wind-runtime/tests/p15_optimization.rs` | 5 | optimization/usage |
| `runtime/wind-runtime/tests/p19_context_pack.rs` | 4 | context + model |
| `runtime/wind-runtime/tests/p20_verification_auto.rs` | 4 | verification loop |
| `runtime/wind-runtime/tests/p21_closed_loop.rs` | 2 | closed loop |
| `crates/wind-fixtures/tests/fixtures.rs` | 10 | fixture-only legacy gateway |
| `core/kernel/wind-kernel/tests/kernel_purity.rs` | — | purity (nhắc tới gateway vocabulary) |

Các suite in-process ở trên là **hợp đồng non-regression**: chúng phải tiếp tục
xanh khi chuyển sang service, hoặc được chạy song song để đối chiếu kết quả.

## 3. Kết quả test baseline

Lệnh: `cargo test -p wind-model` tại commit `c52c797`.

```text
running 90 tests   (unittests src\lib.rs)                -> ok. 90 passed; 0 failed; 0 ignored
running 23 tests   (tests\model_access_policy.rs)        -> ok. 23 passed; 0 failed; 0 ignored
running 11 tests   (tests\model_contract.rs)             -> ok. 11 passed; 0 failed; 0 ignored
running  2 tests   (tests\model_schema_drift.rs)         -> ok.  2 passed; 0 failed; 0 ignored
running 20 tests   (tests\provider_reliability.rs)       -> ok. 20 passed; 0 failed; 0 ignored
running  4 tests   (tests\stream_invariants.rs)          -> ok.  4 passed; 0 failed; 0 ignored
running  0 tests   (doc-tests)                           -> ok.  0 passed; 0 failed; 0 ignored
```

| Chỉ số | Giá trị |
|---|---:|
| Tổng passed | **150** |
| Failed | 0 |
| Ignored | 0 |

Đối chiếu với kỳ vọng trong task assignment: **150/150 pass** — khớp.

## 4. Bản đồ đường đi model request (call graph & data flow)

### 4.1 Wind runtime → gateway

```text
apps/cli
  chat / run / coding_task
    -> WindRuntime facade (runtime/wind-runtime/src/facade/{agents,models}.rs)
      -> AgentRuntime (core/agent/wind-agent)
        -> execution/model_step.rs::plan_model_step  (build ModelRequest)
        -> execution/model_step.rs::start_model_step (TX1 persist REQUESTED)
        -> execution/model_step.rs::dispatch_model_step (TX2 persist DISPATCHED)
        -> execution/model_step.rs::stream_model_step -> self.model.stream(...)   [ModelPort]
          -> adapters/wind-adapters/src/agent/model.rs::GatewayModelPort::stream   [SOLE production call site]
            -> wind_model::application::ModelGatewayService::stream
```

Construction site duy nhất trong production:
`runtime/wind-runtime/src/composition/providers.rs:259` (`ModelGatewayService::new`),
được bọc vào `GatewayModelPort` tại dòng 308 và inject vào `AgentRuntime`.

### 4.2 Gateway → candidate selection → dispatch → attempt

```text
ModelGatewayService::stream
  -> stream_inner (application/gateway.rs)
       request.validate()
       catalog.resolve() + capability_check()
       routing::select_instance()                      (routing/instance.rs)
       check_budget()
       provider_options_protocol()
       access.snapshot() -> PolicySnapshot             (routing/access.rs)
       build_candidates(...)                           (routing/candidate.rs)
           access.decide() + capability + budget + ranking (free < paid < denied)
       BoundedSemaphore::acquire_timeout()             (application/limits.rs)
       dispatch_candidates(...)                        (application/dispatch.rs)
  -> dispatch loop:
       AttemptLedger::authorize()                      (routing/budget.rs)
       health.acquire() / record_success / record_failure (routing/health.rs)
       resolve_credential()                            (CredentialResolver port)
       effective_timeouts()                            (routing/timeouts.rs)
       run_attempt(...)                                (application/attempt.rs)
  -> surface_terminal() + GatewayError
```

### 4.3 Adapter → stream assembler → consumer

```text
run_attempt (application/attempt.rs)
  -> spawn thread "wind-provider-stream"
       -> ProviderPort::stream(&AdapterRequest, credential, ChannelSink, cancel)
            (adapters/wind-adapters/src/providers/openrouter.rs | scripted.rs)
  -> bounded sync_channel(buffer_events) + first-token/idle/deadline loop
  -> StreamAssembler::observe(event)                   (streaming/assembler.rs)
       first TextDelta = commitment barrier (UserVisibleContent)
       ToolCallStarted/ArgumentsDelta = action-bearing (terminal)
       Completed -> flush_tool_calls() -> build_response()
  -> GatewayConsumer::on_event (forwarded canonical ModelStreamEvent)
       ConsumerBridge (adapters) -> RunConsumer (agent) -> TaskConsumer/CliConsumer (CLI)
```

Commitment được quyết định trong `StreamAssembler`; retry/fallback chỉ hợp lệ khi
`!committed` (dispatch.rs).

### 4.4 Usage / error → database & CLI

```text
usage:
  ModelResponse.usage
    -> execution/response_commit.rs  (UsageRecord + CompleteResponseRequest)
      -> StorageTurnRepository::complete_response  (adapters/persistence/model/usage.rs)
        -> INSERT INTO model_usage(...)
  CLI: apps/cli/src/commands/chat.rs::usage / chat_ui print_session_usage
      -> ModelFacade::usage_totals -> ModelUsageRepository::totals[/_for_session]
  Bất biến: usage thiếu = UNKNOWN (NULL), không bao giờ 0 (I14).

error:
  ProviderError (canonical kind + FailureScope + RetryDirective)
    -> execution/failure_commit.rs (error_kind / error_code / message_safe)
      -> model.request.{failed,cancelled} + turn.{failed,cancelled}
  CLI: print_run_footer -> "[failed] ... kind=... code=... committed=..."
  GatewayError.attempts -> AttemptSummary -> report.attempts (redacted history).
```

## 5. Caller inventory và chiến lược chuyển đổi

### 5.1 Điểm gọi production

| # | File:line | Vai trò | Chiến lược chuyển đổi |
|---|---|---|---|
| G1 | `runtime/wind-runtime/src/composition/providers.rs:259` | Dựng `ModelGatewayService` | Thêm nhánh dựng `RouterModelPort` (client) cạnh gateway cũ; chọn theo cấu hình. Bắt buộc ở Phase 1/6. |
| G2 | `runtime/wind-runtime/src/composition/providers.rs:308` | Bọc `GatewayModelPort` vào `AgentRuntime` | Đổi sang `Arc<dyn ModelPort>`; agent core không đổi. |
| G3 | `adapters/wind-adapters/src/agent/model.rs:80` | `GatewayModelPort::stream` — **call site production duy nhất** | Là điểm thay thế chính. Tạo `RouterModelPort` cùng trait `ModelPort`. |
| G4 | `core/agent/wind-agent/src/execution/model_step.rs:213` | Agent gọi `self.model.stream(...)` | Không sửa agent; chỉ đổi implementation `ModelPort` bên dưới. |
| G5 | `adapters/wind-adapters/src/agent/model.rs:32,48,60` | `resolve` / `instance_id_for_model` / `pricing` (đọc catalog) | Giữ đọc catalog local; instance route do service quyết. Không rò secret. |
| G6 | `runtime/wind-runtime/src/facade/models.rs:42,94,99,106,116` | `credential_present`, `gateway_metrics`, `access_policy`, authorize/revoke | Credential residency chuyển sang service; `wind models/providers` đọc eligibility qua API. |
| G7 | `apps/cli/src/commands/chat.rs:42` (`CliConsumer`) | Consumer renderer | Giữ nguyên; SSE serialize canonical `ModelStreamEvent`. |
| G8 | `apps/cli/src/commands/tooling.rs:181` (`TaskConsumer`) | Consumer coding loop | Giữ nguyên. |
| G9 | `apps/cli/src/bin/wind-crash-helper.rs:70` (`HelperSink`) | Consumer test/tooling | Giữ nguyên. |
| G10 | `runtime/wind-runtime/src/facade/agents.rs:53,69,173` | Truyền consumer/cancel vào agent | Giữ nguyên hợp đồng consumer/cancel; cancel map sang endpoint cancel. |

### 5.2 Điểm gọi test/fixture (giả định gateway in-process)

| # | File | Chiến lược |
|---|---|---|
| T1 | `core/model/wind-model/tests/{model_access_policy,provider_reliability,model_contract,stream_invariants,model_schema_drift}.rs` | Giữ in-process làm đối chứng; Phase 7 thêm biến thể chạy qua service. |
| T2 | `adapters/wind-adapters/tests/{gateway_pipeline,scripted_matrix,provider_fault_matrix,provider_health_store}.rs` | Giữ; bổ sung test service-executable song song. |
| T3 | `runtime/wind-runtime/tests/{g03_chat,g04_e2e,g04_stabilization,p15_optimization,p19_context_pack,p20_verification_auto,p21_closed_loop}.rs` | Non-regression; Phase 6/7 chạy lại qua router client. |
| T4 | `crates/wind-fixtures/src/{provider,legacy}.rs` + `tests/fixtures.rs` | Fixture-only, không production; giữ cho deterministic scripted. |
| T5 | `core/kernel/wind-kernel/tests/kernel_purity.rs` | Không ảnh hưởng; chỉ kiểm purity. |

### 5.3 Bảo đảm không nhân đôi retry

Sau chuyển đổi: `RetryPolicy`, `RoutingBudgetPolicy`, provider health, cooldown,
circuit breaker và fallback **chỉ** hiệu lực trong router service. Client chỉ:

1. submit logical request kèm idempotency key + payload hash;
2. theo dõi SSE bằng `request_id` + `after_seq`;
3. cancel qua endpoint idempotent;
4. khi mất kết nối: query lại request cũ trước, **không** tạo request mới, **không**
   retry provider.

Điều này thoả nghiệm thu Phase 0: mỗi điểm gọi gateway có phương án chuyển đổi và
không tồn tại hai tầng cùng sở hữu retry.

## 6. Đối chiếu invariant hiện hữu (non-regression)

| Invariant | Cơ chế nguồn | Trạng thái Phase 0 |
|---|---|---|
| Replay safety & idempotency | TX1 `start_model_step` / TX2 `dispatch_model_step` (REQUESTED→DISPATCHED), `turn.submit` idempotency key | PASS (giữ nguyên) |
| Stream commitment barrier | `StreamAssembler` (first visible text/external action); dispatch từ chối retry khi `committed`/`ToolCallEmitted` | PASS |
| Cancellation propagation | `CancelToken` + `TurnCancellationRegistry`; `cancel.is_cancelled()` trong attempt loop; `ProviderErrorKind::Cancelled` terminal | PASS |
| Cost & access policy | `ModelAccessPolicy` fail-closed `FreeOnly`; snapshot mỗi logical request; COST-01..12 | PASS |
| Exactly one terminal Error | `surface_terminal` + `attempt.rs` committed path | PASS (I05/ADR-008) |
| Usage missing = UNKNOWN | `UsageRecord` NULL-able; `reconciled()` | PASS (I14) |
| No credential in logs | `CredentialMaterial` không serialize vào event/log | PASS (I01/I19) |

## 7. Ghi chú phương pháp

- Số test đếm bằng `#[test]`/`#[tokio::test]` và xác nhận bằng output
  `cargo test -p wind-model`.
- Call graph dựng từ đọc trực tiếp source tại commit `c52c797`, không suy đoán.
- Phase 0 **không** sửa code sản phẩm; chỉ tạo ADR-017 và baseline này.

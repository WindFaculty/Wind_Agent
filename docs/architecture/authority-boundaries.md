# Authority Boundaries và Ownership Matrix

Trạng thái: chốt ở G00; cập nhật layout sau khi cây thư mục được dịch lại. Nguồn: [authority boundary](../01-authority-boundary.md), [dependency model](../13-dependency-model.md), [ADR-001](../adr/ADR-001-authority-and-dependency.md). Bảng owner hiện hành theo 20 capability: `capability-catalog.json`.

## 1. Nguyên tắc

1. Rust Core là execution authority duy nhất; Python Intelligence chỉ advisory qua IPC.
2. `core/kernel/wind-kernel` thuần (ID/error/time/cancel); `core/protocol/wind-protocol` chứa envelope/port; adapter implements port; `runtime/wind-runtime` là composition root.
3. Không có hai nơi cùng quyết định quyền hạn hoặc cùng commit trạng thái.
4. Mọi mutation quan trọng đi qua transaction ngắn của storage writer (ADR-003/004).
5. Workspace authority được resolve một lần và immutable trong execution scope (ADR-006).

## 2. Ownership matrix

Cột Owner dùng **capability root** hiện hành (20 capability, xem
`capability-catalog.json`); cột cuối là state machine / chokepoint trong code.

| Đối tượng/quyết định | Owner (capability) | Vị trí code | Các thành phần khác được làm gì | Port/chokepoint |
|---|---|---|---|---|
| Session/turn lifecycle | `agent/session` | `agent/session/wind-session/src/lifecycle/` | Gửi command qua port, nhận receipt/event | CommandEnvelope → `SessionStore`/`EventStore` |
| Agent loop, budget, verdict | `agent` | `agent/wind-agent/src/execution/`, `agent/wind-agent/src/verification/` | Provider/Python trả output + evidence | `ModelPort`, `ToolPort` |
| Task readiness/claim (full) | `agent` | `agent/wind-agent/src/tasks/` | MVP local handler; scheduler cạnh tranh ở G07 | `agent/wind-agent/src/scheduler/` |
| Delegation/parent-child | `agent` | `agent/wind-agent/src/scheduler/`, `agent/wind-agent/src/recovery/delegation.rs` | Child không vượt quyền/budget cha | lease/fencing token |
| Workspace authority | `runtime/workspace` | `runtime/workspace/wind-workspace/src/authority.rs` + `runtime/workspace/wind-workspace/src/path.rs` | Agent/tool nhận context immutable | `ResolvedWorkspaceContext` |
| Durable commit ordering | `platform` | `infrastructure/platform/wind-platform/src/database/` | Runtime gửi mutation batch, không SQL trực tiếp | `Storage::commit` / `OwnershipLock` |
| Provider selection/credential | `router` | `services/router/wind-model/src/routing/`, `services/router/wind-router/` | Adapter dịch transport; agent không giữ key | `SecretStore` (`infrastructure/adapters/wind-adapters/src/secrets`) |
| Allow/ask/deny | `security` | `runtime/security/wind-security/src/policy/engine.rs` | Không chạy operation | `PolicyDecision` |
| Quyết định người dùng | `security` | `runtime/security/wind-security/src/approval/` | Lưu grant/deny cụ thể; không gọi executor | `ApprovalStore` |
| Hạn chế OS | `security` | `runtime/security/wind-security/src/sandbox/` | Thực thi hạn chế đã xác định; không tự cấp quyền | `SandboxProfile` |
| Tool/process execution | `execution` | `runtime/execution/wind-tooling/src/`, `infrastructure/adapters/wind-adapters/src/tools/pipeline/` | Chỉ nhận authorization ticket nội bộ | `ToolOperationState` |
| Event append/sequence | `agent` (durable store: `adapters`) | `infrastructure/adapters/wind-adapters/src/persistence/events/`, `infrastructure/adapters/wind-adapters/src/messaging/` | Publish sau commit, replay dữ liệu | `EventBus` (`infrastructure/platform/wind-platform/src/messaging/`) |
| Verification | `agent` | `agent/wind-agent/src/verification/` | Python semantic review là advisory | `VerificationResult` |
| Recording controller | `features` | `features/recording/wind-capture/src/control/recording.rs` | Desktop/browser automation theo policy | `RecordingState` |

## 3. Luồng quyền hạn (bất biến)

```text
Request/Client
   │ principal + workspace id (dữ liệu tra cứu)
   ▼
Workspace Resolver ──► ResolvedWorkspaceContext (immutable)
   │
   ▼
Session/Turn runtime ──► CommandEnvelope (authenticated principal do runtime gắn)
   │
   ▼
Agent runtime ──► ModelGateway ──► Providers (secret chỉ ở đây)
   │
   ▼
CanonicalToolCall ──► Schema ──► Workspace check ──► Policy ──► Approval (nếu ASK)
   │
   ▼
Sandbox profile ──► Tool Executor (job object/AppContainer) ──► Result/Artifact/Audit
   │
   ▼
Verification (Rust) ──► PASS/REPAIR/FAIL
```

Python chỉ xuất hiện ở nhánh advisory: `IntelligenceClient → integrations/host/wind-integration-host → worker` và model call do Rust phục vụ (ADR-009).

## 4. Dependency rules (thực thi ở G01)

Gate hiện hành: `tests/architecture/dependency_direction.rs` (theo `apps/cli/src/deps.rs`) + `tests/architecture/forbidden_imports.rs`.

- `core/kernel/wind-kernel`: cấm SQLite/filesystem/HTTP/provider SDK/Python/desktop/browser.
- `agent/wind-agent`: cấm provider API trực tiếp, SQL trực tiếp, module Python; cũng không
  được phụ thuộc `wind-adapters`/`wind-platform`/`wind-runtime`/`rusqlite`/`reqwest`
  (test `agent_completion_case_never_needs_infrastructure`).
- `services/router/wind-model`: cấm tool execution, workspace mutation.
- `runtime/security/wind-security`: cấm executor implementation.
- `runtime/wind-runtime`: composition root, không chứa agent strategy.
- `infrastructure/adapters/wind-adapters/src/providers`: cấm agent runtime internals.
- Python: cấm SQLite write, storage nội bộ, provider credentials, sandbox bypass, shell authority.
- CI phải kiểm tra các quy tắc trên.

## 5. Transaction boundary

- Mọi mutation + durable event + command receipt nằm trong **một transaction ngắn** (ADR-003/004).
- Không giữ transaction trong lúc chờ model/tool/approval/Python.
- Nếu use case cần transaction qua nhiều repository: dùng port commit batch/unit-of-work; cấm chuỗi `save()` rời được coi là transaction chung.

## 6. Evidence G00

- [SP-01](../architecture/spikes/SP-01-windows-sandbox.md): enforcement OS cho filesystem/network; canonical path.
- [SP-02](../architecture/spikes/SP-02-process-tree.md): process ownership/cleanup.
- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): transaction/idempotency/sequence.
- [SP-04](../architecture/spikes/SP-04-artifact-atomic-write.md): artifact commit.
- [SP-05](../architecture/spikes/SP-05-python-ipc.md): Python boundary + model mediation.
- [SP-06](../architecture/spikes/SP-06-provider.md): credential/canonical provider contract.

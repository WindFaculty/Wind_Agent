# Authority Boundaries và Ownership Matrix

Trạng thái: chốt ở G00. Nguồn: [authority boundary](../01-authority-boundary.md), [dependency model](../13-dependency-model.md), [G00 §5](../development/phase-01/g00-architecture-and-contracts.md), [ADR-001](../adr/ADR-001-authority-and-dependency.md).

## 1. Nguyên tắc

1. Rust Core là execution authority duy nhất; Python Intelligence chỉ advisory qua IPC.
2. `wind-domain` thuần; `wind-contracts` chứa port; adapter implements port; `wind-app` là composition root.
3. Không có hai nơi cùng quyết định quyền hạn hoặc cùng commit trạng thái.
4. Mọi mutation quan trọng đi qua transaction ngắn của storage writer (ADR-003/004).
5. Workspace authority được resolve một lần và immutable trong execution scope (ADR-006).

## 2. Ownership matrix

| Đối tượng/quyết định | Owner (thành phần) | Các thành phần khác được làm gì | Port/chokepoint |
|---|---|---|---|
| Session/turn lifecycle | `wind-session-runtime` | Gửi command qua port, nhận receipt/event | CommandEnvelope → SessionStore/EventStore |
| Agent loop, budget, verdict | `wind-agent-runtime` | Provider/Python trả output + evidence | `ModelGateway`, `IntelligenceClient` |
| Task readiness/claim (full) | `wind-task-runtime` | MVP local handler; scheduler cạnh tranh ở G07 | TaskStore |
| Delegation/parent-child | `wind-orchestrator` (định nghĩa G00, impl G07) | Child không vượt quyền/budget cha | AgentStore/lease |
| Workspace authority | `wind-workspace` resolver | Agent/tool nhận context immutable | `ResolvedWorkspaceContext` |
| Durable commit ordering | `wind-storage` writer | Runtime gửi mutation batch, không SQL trực tiếp | UnitOfWork/commit batch |
| Provider selection/credential | `wind-model-gateway` + `wind-secrets` | Adapter dịch transport; agent không giữ key | `SecretStore` |
| Allow/ask/deny | `wind-policy` | Không chạy operation | PolicyDecision |
| Quyết định người dùng | `wind-approval` | Lưu grant/deny cụ thể; không gọi executor | ApprovalStore |
| Hạn chế OS | `wind-sandbox` | Thực thi hạn chế đã xác định; không tự cấp quyền | SandboxProfile |
| Tool/process execution | `wind-tool-runtime` | Chỉ nhận authorization ticket nội bộ | ToolExecutor |
| Event append/sequence | `wind-event-runtime` | Publish sau commit, replay dữ liệu | EventStore |
| Verification | `wind-agent-runtime/verification` | Python semantic review là advisory | VerificationResult |
| Recording controller | `wind-recording/controller` | Desktop/browser automation theo policy | RecordingStateMachine |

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

Python chỉ xuất hiện ở nhánh advisory: `IntelligenceClient → wind-ipc → worker` và model call do Rust phục vụ (ADR-009).

## 4. Dependency rules (thực thi ở G01)

- `wind-domain`: cấm SQLite/filesystem/HTTP/provider SDK/Python/desktop/browser.
- `wind-agent-runtime`: cấm provider API trực tiếp, SQL trực tiếp, module Python.
- `wind-model-gateway`: cấm tool execution, workspace mutation.
- `wind-policy`: cấm executor implementation.
- `wind-storage`: cấm agent strategy.
- `wind-providers`: cấm agent runtime internals.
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

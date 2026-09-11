# ADR-001 — Authority boundary và dependency direction

- Trạng thái: **accepted** (đã có evidence cơ chế thực thi ở G00)
- Owner: kiến trúc/Rust core
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G01–G04
- Nguồn: [authority boundary](../01-authority-boundary.md), [dependency model](../13-dependency-model.md), [G00 §5](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

Cần chốt ai sở hữu trạng thái, ai được gọi model/tool, ai được commit, để tránh hai nguồn quyết định quyền hạn hoặc hai writer cạnh tranh. Python intelligence và model/provider là untrusted input.

## 2. Ràng buộc

- Invariants 1, 2, 3, 6, 19–25: Rust Core là execution authority duy nhất; Python advisory.
- Không được để runtime gọi SQLite/provider trực tiếp ngoài port.
- Workspace authority immutable trong một execution scope (ADR-006).
- Secret không đi qua agent/Python (ADR-009, ADR-014).

## 3. Quyết định

1. **Domain thuần**: `wind-domain` chỉ chứa ID, state, error taxonomy, value object; không SQLite/HTTP/filesystem/Python/desktop (invariant 88).
2. **Contracts chứa ports**: `wind-contracts` định nghĩa command/event/DTO và các port (`SessionStore`, `EventStore`, `ArtifactStore`, `ToolExecutor`, `ModelGateway`, `SecretStore`, ...). Runtime chỉ phụ thuộc domain + contracts.
3. **Rust giữ execution authority**: session/task/workspace/agent lifecycle, tool execution, provider credentials, model request, policy, approval, sandbox, storage, events, recovery, side effects.
4. **Python advisory**: chỉ nhận typed IPC request, trả PlanDecision/RankingResult/ReviewResult/SummaryResult; Rust validate trước khi dùng (invariants 2, 45, 46).
5. **Adapter implements ports**: `wind-providers`, `wind-storage`, `wind-ipc`, `wind-sandbox` implement port; `wind-app` là composition root.
6. **Transaction qua nhiều repository**: chỉ qua port commit batch/unit-of-work trong contracts; cấm nhiều `save()` rời được coi là transaction chung.
7. **Đường phụ thuộc**: `wind-domain ← wind-contracts ← {session, agent, task, workspace, policy, approval, storage} ← wind-orchestrator ← wind-app`. Providers chỉ đi qua `wind-model-gateway` contracts.
8. **CI phải chặn dependency cấm** (G01): script kiểm tra `Cargo.toml`/import theo danh sách forbidden trong [dependency model](../13-dependency-model.md).

## 4. Phương án đã cân nhắc

- **Python giữ planning authority**: bác bỏ — vi phạm invariant 2, khó recovery.
- **Provider SDK gọi trực tiếp từ agent runtime**: bác bỏ — credential và canonical schema không kiểm soát được.
- **Cho phép runtime giữ kết nối DB riêng để giảm tầng**: bác bỏ — phá single-writer và transaction boundary.
- **Event sourcing thuần (state suy ra từ event)**: bác bỏ cho MVP — thêm độ phức tạp; chọn authority table + durable event cùng transaction (ADR-003).

## 5. Ảnh hưởng

- Ownership matrix chi tiết tại [authority-boundaries](../architecture/authority-boundaries.md).
- G01 phải có dependency-check; G02 tạo port storage; G03 gateway port; G04 tool/policy/approval ports.
- Python G05 chỉ được bổ sung qua IPC contract, không import crate Rust.

## 6. Invariants liên quan

1–3, 6, 7, 15–19, 20–25, 41–48, 88, 94.

## 7. Evidence

- [SP-01](../architecture/spikes/SP-01-windows-sandbox.md): executor/sandbox bị giới hạn bởi OS, canonical path; không có đường vượt authority từ input.
- [SP-02](../architecture/spikes/SP-02-process-tree.md): process chỉ tồn tại trong job do Rust sở hữu.
- [SP-05](../architecture/spikes/SP-05-python-ipc.md): worker không nhận credential/DB path; model call đi qua Rust (IPC-08/09).
- [SP-06](../architecture/spikes/SP-06-provider.md): credential chỉ ở tầng gọi provider; worker/agent không giữ key.

## 8. Điều kiện còn lại

- Dependency check chưa tồn tại (G01).
- Port list đầy đủ cho turn/intelligence/context sẽ chốt ở G01–G05; ADR này khóa nguyên tắc, không khóa danh sách cuối.

# ADR-010 — Windows process control và sandbox

- Trạng thái: **accepted có điều kiện** (filesystem/network/process đã chứng minh; capability mạng chi tiết chưa test)
- Owner: Windows systems/security
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G04/G05
- Nguồn: [security boundaries](../12-security-boundaries.md), [G00 §7](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

Cần cơ chế OS cưỡng chế quyền file/network/process cho tool execution và Python worker, trên Windows, không phụ thuộc admin cho từng lần chạy. Shell parser không được coi là sandbox.

## 2. Ràng buộc

- Invariants 14–19: chỉ executor chạy operation đã authorize; sandbox không quyết định authorization.
- Invariants 91–93: Rust kiểm soát spawn; cleanup bảo đảm khi cancel.
- G00 gate: nếu profile không enforce được thì capability phải bị tắt và báo rõ.

## 3. Quyết định

Bộ cơ chế (đã chạy thật tại G00):

1. **Job Object per run**: tạo job `KILL_ON_JOB_CLOSE`, spawn process `CREATE_SUSPENDED`, `AssignProcessToJobObject`, rồi `ResumeThread`. Cancel/timeout gọi `TerminateJobObject`; host crash đóng handle → cây tự chết. Cấm breakaway.
2. **Filesystem enforcement bằng ACL**: profile `read_only` grant `RX`; `workspace_write` grant `(M,RX)` trên allowed paths; deny ACE hoặc không grant cho phần còn lại. Runtime root không nằm trong grant.
3. **AppContainer (lowbox) cho process không tin cậy**: tạo profile theo user (`CreateAppContainerProfile`), launch bằng `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` — **không cần admin**; mặc định không capability → không network, filesystem deny-by-default.
4. **Network**: mặc định chặn. Muốn mở dùng capability `internetClient` (G04/G05) và/hoặc firewall rule do installer/admin thiết lập; không tự mở.
5. **Canonical path + kiểm tra reparse point** trước mutation (ADR-006); không dùng shell parsing thay thế.
6. **Python worker** chạy trong job object riêng + env tối thiểu; có thể chạy lowbox nếu profile yêu cầu (G05).
7. **Unsupported profile → từ chối dispatch** với audit lý do, không tự hạ cấp xuống full-access.

## 4. Phương án đã cân nhắc

- **Windows Firewall mỗi lần chạy**: cần admin → không phù hợp CLI local thường; dùng như lớp bổ sung.
- **Restricted token thủ công**: phức tạp và cần privilege; AppContainer thay thế tốt hơn.
- **Chỉ dựa vào policy/shell parser**: bác bỏ — không phải OS isolation.
- **AppContainer cho mọi thứ kể cả đọc code**: không cần thiết; đọc dùng profile thường + ACL nếu rủi ro thấp.

## 5. Ảnh hưởng

- `wind-sandbox` có profile read_only/workspace_write/network_restricted/full_access; resolve profile từ `ResolvedWorkspaceContext`.
- Tool runtime phải gán job trước khi resume (bắt buộc) và lưu run → job mapping trong attempt ledger (ADR-007).
- G04 acceptance: ca deny/path escape/process tree/cancel chạy thật trên Windows.

## 6. Invariants liên quan

16, 17, 18, 19, 67–71 (khi extension dùng cùng sandbox), 91, 92, 93, 94.

## 7. Evidence

- [SP-01](../architecture/spikes/SP-01-windows-sandbox.md): T1 canonical/reparse; T2 ACL deny mức OS; T3 AppContainer launch không admin; T4 lowbox fs allow/deny; T5 lowbox network bị chặn; T6 baseline.
- [SP-02](../architecture/spikes/SP-02-process-tree.md): T1 TerminateJobObject cây 4 tầng; T2 kill-on-close mô phỏng host crash; T3 hai run độc lập; T4 timeout; T5 không survivor.
- [SP-05](../architecture/spikes/SP-05-python-ipc.md): worker env tối thiểu, không credential, kill/restart an toàn.

## 8. Điều kiện còn lại (bắt buộc trước khi bật capability tương ứng)

- Chưa test capability `internetClient` + hành vi network khi được cấp; G04 phải test trước khi bật `network_restricted`.
- Chưa test AC + job object cùng lúc; chưa test `cmd.exe`/PowerShell trong lowbox; chưa test write/rename/delete bởi lowbox.
- Chưa test breakaway bị chặn thực tế (chỉ cấu hình không cho breakaway).
- Nếu profile không enforce được trên máy người dùng (ví dụ bản Windows cũ), runtime phải từ chối dispatch và ghi audit.

# ADR-006 — Workspace identity và immutable authority snapshot

- Trạng thái: **accepted** (evidence cơ chế canonical/enforcement)
- Owner: workspace resolver + Windows security
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G02/G04
- Nguồn: [workspace authority](../09-workspace-authority.md), [G00 §6](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

Request/agent/tool/Python đều có thể gửi workspace ID hoặc path. Nếu quyền truy cập suy ra từ dữ liệu đó, kẻ tấn công hoặc model có thể vượt workspace. Đồng thời workspace có thể bị đổi qua junction/reparse point giữa lúc kiểm tra và thực thi.

## 2. Ràng buộc

- Invariants 8–13: mọi agent run có workspace authority immutable; request body/query/header/Python không override; resolve đúng một lần mỗi execution scope.
- Invariant 89: path canonicalize trước authorization.
- Invariant 90: symlink/junction/reparse point kiểm tra trước mutation.

## 3. Quyết định

1. **`ResolvedWorkspaceContext` tạo một lần** ở đầu execution scope (session/turn/agent run) từ principal + workspace registry; agent/tool/Python nhận bản immutable, không tự đổi root.
2. Trường tối thiểu: workspace_id, repository_id, principal_id, canonical_root, allowed_paths, network_policy, sandbox_profile, authority_snapshot_version, resolved_at.
3. **Canonicalize bắt buộc**: dùng `GetFinalPathNameByHandle`/`std::fs::canonicalize`; so sánh theo thành phần path sau canonical, không theo chuỗi con.
4. **Kiểm tra lại ngay trước dispatch** (chống TOCTOU): mở handle theo canonical path, đối chiếu với allowed_paths trên handle/path đã resolve; nếu workspace bị đổi thì dừng dispatch, không dùng snapshot cũ để vượt thu hồi quyền.
5. **ID client gửi chỉ là input tra cứu**, không phải quyền; quyền lấy từ registry + principal.
6. **Worktree**: mỗi agent run mutating có workspace root riêng do `wind-workspace` cấp (G07); MVP một workspace một active turn (ADR-002).
7. Runtime root (`.wind/`) là vùng được bảo vệ: không nằm trong allowed_paths của tool; ACL/token của sandbox không được grant.

## 4. Phương án đã cân nhắc

- **Tin path do client/agent gửi**: bác bỏ (invariant 10–12).
- **Chỉ kiểm tra lexical `starts_with`**: bác bỏ — SP-01 chứng minh junction lọt qua kiểm tra lexical.
- **Resolve lại mỗi tool call**: chấp nhận cho kiểm tra lại quyền hiện hành, nhưng context gốc vẫn immutable; thay đổi quyền chỉ làm dừng dispatch, không mở rộng.

## 5. Ảnh hưởng

- G02 tạo registry principal/workspace + resolver.
- G04 dùng context trong pipeline tool; audit ghi authority_snapshot_version.
- Sandbox profile nằm trong context (ADR-010).

## 6. Invariants liên quan

8, 9, 10, 11, 12, 13, 89, 90, 56, 57.

## 7. Evidence

- [SP-01](../architecture/spikes/SP-01-windows-sandbox.md) T1: junction `ws\link → outside` bị canonicalize và từ chối trong khi kiểm tra lexical cho qua; `..` cũng bị chặn.
- [SP-01](../architecture/spikes/SP-01-windows-sandbox.md) T2/T4: ACL deny và AppContainer lowbox giới hạn ghi/đọc ngoài vùng grant ở mức OS.

## 8. Điều kiện còn lại

- Chưa test TOCTOU thực tế (đổi junction giữa check và execute); G04 phải test thêm và ưu tiên thao tác trên handle.
- Chưa test worktree/merge (G07).

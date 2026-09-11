# M1 Scope — Coding agent MVP

Trạng thái: khóa tại G00-01. Thay đổi phạm vi phải cập nhật file này + [mvp-acceptance](../../operations/mvp-acceptance.md) trước khi implement.

## 1. Tuyên bố phạm vi

M1 là **coding agent CLI cục bộ trên Windows**: mở repository, đọc code, đề xuất và áp dụng patch, chạy test, xem diff, duyệt thao tác, hủy, restart/resume. Một người dùng, một máy, một runtime sở hữu writer cho mỗi storage root.

Luồng chính:

```text
Create Session → Open Repository → Read File → Understand Task → Propose Modification
→ Request Approval nếu cần → Modify File → Run Test → Inspect Diff → Verify Result → Complete
```

## 2. In-scope (G00–G04)

| Nhóm | Trong M1 | Ghi chú |
|---|---|---|
| Sản phẩm | CLI local Windows, một người dùng | Không daemon/API/TUI/Desktop |
| Runtime | Một active turn/session; một agent xử lý turn; nhiều session lưu được | Không scheduler song song |
| Model | Một adapter thật (OpenRouter) + scripted adapter CI; streaming + tool-call contract | Không multi-provider routing |
| Coding | Read/search/glob, write/edit/patch, shell/test, git status/diff (read-only) | Git mutation/push để sau |
| Quyền | Workspace authority, allow/ask/deny, approval, OS sandbox, secret isolation | |
| Dữ liệu | SQLite, artifact, history, snapshot, recovery, backup cơ bản | Không memory/retrieval |
| Python | Contract + spike worker boundary | Không intelligence production (G05) |
| Video | Feasibility matrix | Không capture/recording production |

## 3. Out-of-scope / deferred (khóa)

Các capability sau **không thuộc M1**; không được trở thành dependency bắt buộc của G01–G04:

- Multi-agent và task DAG (G07).
- Browser automation và desktop automation (G11).
- Recording/capture/video intelligence (G12).
- Dynamic plugin, hooks, skills runtime động, MCP (G09).
- Semantic memory, advanced retrieval, embedding/vector DB, code index AST/LSP (G06).
- Multi-provider routing/catalog đầy đủ, quota/circuit breaker (G08).
- Daemon/API/TUI/Desktop nhiều client (G10).
- Parallel coding agents, Git worktree tự động, merge tự động (G07).
- Git push / remote side effects mặc định (G04).
- Multi-user/remote principal (chưa trong kiến trúc local-first).

Quy tắc: nếu một tính năng ngoài danh sách này trở thành dependency bắt buộc để M1 pass, đó là **scope regression** và phải mở quyết định phạm vi mới, không được lặng lẽ thêm vào.

## 4. Capability phải disable nếu thiếu kiểm chứng

Theo [mvp-acceptance §1.1](../../operations/mvp-acceptance.md):

- OS sandbox filesystem/network nếu profile chưa enforce trên máy chuẩn → từ chối dispatch hoặc chế độ `unsandboxed-explicit` có cảnh báo; **không silent fallback**.
- Git worktree/merge tự động nếu chưa có test quyền + cleanup.
- Multi-agent song song nếu chưa có worktree isolation + lease.

## 5. Acceptance

- 12 scenario [M1-A01..M1-A12](m1-acceptance-scenarios.md) mỗi scenario có happy path + failure/cancel/recovery path.
- Mỗi capability map về G01/G02/G03/G04 và bộ test ID tương ứng ([g00-test-report](g00-test-report.md)).
- Môi trường chuẩn: [reference-environment.md](reference-environment.md).

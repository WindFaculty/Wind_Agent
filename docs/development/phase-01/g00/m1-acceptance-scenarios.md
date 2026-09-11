# M1 Acceptance Scenarios (M1-A01..M1-A12)

Trạng thái: khóa tại G00-01. Nguồn canonical: [mvp-acceptance](../../operations/mvp-acceptance.md) (UC-01..UC-12) — file này chuẩn hóa theo định dạng scenario của G00. Không nghiệm thu bằng tự đánh giá của model.

Quy ước: `EV = docs/operations/evidence/<UC-ID>/`; mỗi UC có `run.log`, `db-dump.txt`, `events.jsonl`, `metrics.json`, `verdict.md`.

---

## M1-A01 — Create coding session (UC-01)

| Field | Nội dung |
|---|---|
| Precondition | Runtime booted; principal dev tồn tại; workspace registry trỏ `fixtures/repo-mini` |
| Input | `wind-agent session new --workspace fixtures/repo-mini` |
| Authority involved | `wind-workspace` resolve context; `wind-session-runtime` commit session; `wind-storage` transaction |
| Expected commands/events | `session.create` → receipt `accepted`; `session.created`, `session.started`; event cursor trả về |
| Expected state transitions | Session `CREATED → ACTIVE`; turn chưa tạo |
| Expected artifacts | Hàng `sessions` + `events` sequence 1..n; receipt idempotent |
| Failure behavior | Workspace không resolve → từ chối trước khi tạo session; principal sai → `NOT_FOUND`/`AuthorizationError` |
| Acceptance criteria | 1 session đúng principal/workspace; canonical root đúng; không absolute path ngoài allowed trong event; replay dựng lại state |

## M1-A02 — Read source file (UC-03 bước đọc)

| Field | Nội dung |
|---|---|
| Precondition | Session ACTIVE; file thuộc `allowed_paths` |
| Input | Turn yêu cầu đọc `src/calc/statistics.py` |
| Authority involved | `wind-workspace` (canonical path), `wind-tool-runtime` (executor), `wind-policy` |
| Expected commands/events | `turn.submit`; `tool.call.requested/validated/completed` cho `fs.read` |
| Expected state transitions | Turn `CREATED→RUNNING`; tool attempt `PREPARED→DISPATCHING→RUNNING→COMPLETED` |
| Expected artifacts | Bounded output + tool result; audit entry |
| Failure behavior | File thiếu `NOT_FOUND`; path escape `PATH_OUTSIDE_WORKSPACE` (executor không chạy); file lớn → spill artifact |
| Acceptance criteria | Nội dung đọc đúng hash; không mutation nào xảy ra; output vượt cap bị truncate/spill đúng |

## M1-A03 — Model đề xuất thay đổi (UC-03)

| Field | Nội dung |
|---|---|
| Precondition | Context turn có nội dung file; model/tool schema hợp lệ |
| Input | Prompt "fix failing test" với scripted/live adapter |
| Authority involved | `wind-model-gateway` request; `wind-tool-runtime` canonicalize tool call |
| Expected commands/events | `model.request.started/completed`; `tool.call.requested` (chưa dispatch) |
| Expected state transitions | Agent `RUNNING→WAITING_MODEL→WAITING_TOOL`; tool `REQUESTED→VALIDATED` |
| Expected artifacts | `model_requests`/`model_usage`; canonical `ToolCall` với arguments normalized + hash |
| Failure behavior | Tool fragment malformed → `INVALID_COMMAND`, không dispatch; provider lỗi trước commit → retry/fallback theo ADR-008 |
| Acceptance criteria | `tool_call_id` do Rust tạo; arguments đủ để approval; không side effect trước policy/approval |

## M1-A04 — Apply patch (UC-03, UC-09)

| Field | Nội dung |
|---|---|
| Precondition | File đọc trước đó với hash; patch hợp lệ; policy cho `fs.write` |
| Input | Tool call write/edit với `expected_hash` |
| Authority involved | `wind-workspace` + `wind-policy` + `wind-approval` (nếu ASK) + `wind-tool-runtime` |
| Expected commands/events | `tool.call.*`; khi ASK: `approval.requested → approval.granted → tool.call.completed` |
| Expected state transitions | Tool `VALIDATED→APPROVAL_REQUIRED→AUTHORIZED→DISPATCHING→RUNNING→COMPLETED` |
| Expected artifacts | Diff + file hash sau ghi; audit; checkpoint nếu bật |
| Failure behavior | Người dùng sửa file trước apply → `PRECONDITION_MISMATCH`, không ghi đè; path escape → deny, executor không chạy |
| Acceptance criteria | Chỉ file trong `allowed_paths` bị sửa; thay đổi người dùng còn nguyên khi mismatch; patch lặp không tạo hiệu ứng phụ |

## M1-A05 — Run test command (UC-03, UC-04)

| Field | Nội dung |
|---|---|
| Precondition | Patch đã apply; policy `shell.exec` ASK/ALLOW; sandbox profile resolve |
| Input | `shell.exec` chạy test đích (ProcessSpec: executable+argv hoặc script bound) |
| Authority involved | `wind-policy` → `wind-approval` → `wind-sandbox` → `wind-tool-runtime` (job object) |
| Expected commands/events | `tool.call.*` cho shell; `verification.*` sau khi có kết quả |
| Expected state transitions | Tool attempt `DISPATCHING→RUNNING→COMPLETED`; turn `VERIFYING` |
| Expected artifacts | stdout/stderr bounded; exit code; process identity; evidence cho verification |
| Failure behavior | Test fail → exit code lưu, verification `REPAIR`/`FAIL` (task không COMPLETED); timeout → terminate tree; deny → executor không chạy |
| Acceptance criteria | Test fail trước / pass sau patch; output vượt cap spill artifact; không process sống sót sau timeout |

## M1-A06 — Inspect git diff (UC-03)

| Field | Nội dung |
|---|---|
| Precondition | Temp workspace là git repo (G04 `git init` sau copy fixture) |
| Input | `git.status`/`git.diff` read-only |
| Authority involved | `wind-tool-runtime` (read-only), `wind-policy` |
| Expected commands/events | `tool.call.completed` với diff output |
| Expected state transitions | Tool attempt terminal `SUCCEEDED`; không mutation Git |
| Expected artifacts | Diff artifact/evidence gắn task; audit |
| Failure behavior | Git unavailable → `CAPABILITY_UNSUPPORTED`, **không** fallback shell tùy ý; repo dirty bất thường → báo rõ |
| Acceptance criteria | Diff phản ánh đúng thay đổi; không implicit Git mutation (commit/branch/push); output không chứa secret |

## M1-A07 — Approval accepted (UC-04)

| Field | Nội dung |
|---|---|
| Precondition | Operation ở `WAITING_APPROVAL`; operation hash còn khớp |
| Input | `approval.decide` grant với `operation_hash` + `decision_version` |
| Authority involved | `wind-approval` (quyết định) → `wind-tool-runtime` (executor sau grant) |
| Expected commands/events | `approval.decide` → `approval.granted`; sau đó `tool.call.*` |
| Expected state transitions | Tool `APPROVAL_REQUIRED→AUTHORIZED→DISPATCHING→RUNNING` |
| Expected artifacts | Approval record (principal, hash, scope, expiry); audit |
| Failure behavior | Hash/scope đổi → `APPROVAL_MISMATCH` (đánh giá lại); hết hạn → `APPROVAL_EXPIRED`; grant không dùng lại cho operation khác |
| Acceptance criteria | Executor chỉ chạy đúng operation được grant; grant không mở rộng scope; grant cũ không tái sử dụng |

## M1-A08 — Approval rejected (UC-04)

| Field | Nội dung |
|---|---|
| Precondition | Operation `WAITING_APPROVAL` |
| Input | `approval.decide` deny (hoặc để expire) |
| Authority involved | `wind-approval` |
| Expected commands/events | `approval.denied` / `approval.expired`; tool kết thúc `DENIED` |
| Expected state transitions | `APPROVAL_REQUIRED→DENIED`; turn/task nhận kết quả theo policy |
| Expected artifacts | Audit lý do; **không** có tool result thực thi |
| Failure behavior | Executor tuyệt đối không được gọi; không side effect; không retry ngầm khi chưa có quyết định mới |
| Acceptance criteria | 0 log executor cho deny/expire; audit code ổn định; workflow kết thúc xác định (skip/fail theo policy) |

## M1-A09 — Cancel đang chạy process (UC-06)

| Field | Nội dung |
|---|---|
| Precondition | Shell command đang chạy với process tree 3 tầng thuộc run |
| Input | `turn.cancel` (hoặc session cancel) khi command đang chạy |
| Authority involved | `wind-session-runtime` → `wind-tool-runtime` → OS job object |
| Expected commands/events | `turn.cancel` → `turn.cancelled`; `tool.call.failed` + `effect_status` |
| Expected state transitions | Turn `RUNNING→CANCELLED`; tool attempt `RUNNING→CANCELLED` |
| Expected artifacts | Kết quả hủy, PID accounting, thời gian cancel→tree chết |
| Failure behavior | Process con sống sót sau grace period → FAIL; detached chỉ khi khai báo rõ (G07) |
| Acceptance criteria | 100% descendant PID thuộc run không còn sống; tree dừng ≤5 s sau lệnh hủy (SP-02 evidence); session vẫn dùng được |

## M1-A10 — Runtime restart + resume (UC-07)

| Field | Nội dung |
|---|---|
| Precondition | Kill host tại 1 trong 3 điểm: sau persist trước dispatch / sau dispatch trước receipt / sau receipt trước commit turn |
| Input | `wind-agent resume --session <id>` |
| Authority involved | `wind-app` bootstrap + `wind-storage` recovery + `wind-session-runtime` |
| Expected commands/events | `session.resume`; recovery events persist; attempt treo chuyển `RECOVERY_HOLD` |
| Expected state transitions | Session `PAUSED/ACTIVE→ACTIVE` sau check; attempt `DISPATCHING/RUNNING` giữ nguyên với `effect_status=UNKNOWN` tới reconcile |
| Expected artifacts | Event replay; snapshot derived; receipt idempotent |
| Failure behavior | Terminal turn không mở lại; side effect chưa rõ không được phát lại mù; nếu không reconcile được → blocked-for-review |
| Acceptance criteria | Committed state đọc được; không `state exists/event missing`; resume idempotent; UNKNOWN được xử lý trước khi chạy tiếp |

## M1-A11 — Model failure (UC-08)

| Field | Nội dung |
|---|---|
| Precondition | Provider stream; fixture cắt kết nối sau N token |
| Input | `wind-agent chat/run` |
| Authority involved | `wind-model-gateway` (stream commitment + budget) |
| Expected commands/events | `model.request.failed` (hoặc completed với `finish_reason=error`); không provider switch sau commit |
| Expected state transitions | Agent `WAITING_MODEL→RUNNING/FAILED`; turn kết thúc lỗi rõ nếu không phục hồi |
| Expected artifacts | Transcript giữ phần đã nhận; usage/cost reconcile bảo thủ |
| Failure behavior | Lỗi trước token đầu → retry/fallback; sau commitment → kết thúc stream lỗi, **không ghép** stream/provider khác |
| Acceptance criteria | 0 lần ghép stream sau token đầu; output đã hiển thị đọc lại được từ transcript; không treo runtime |

## M1-A12 — Tool failure (UC-09, UC-11)

| Field | Nội dung |
|---|---|
| Precondition | Tool executor gặp lỗi/timeout/precondition mismatch |
| Input | Tool call đã authorize |
| Authority involved | `wind-tool-runtime` (outcome/effect status), `wind-agent-runtime` (repair policy) |
| Expected commands/events | `tool.call.failed` với `effect_status` (`NONE/PARTIAL/UNKNOWN`); `recovery.retry/replan` nếu phù hợp |
| Expected state transitions | Tool attempt terminal `FAILED`; task/turn không COMPLETED khi verification chưa PASS |
| Expected artifacts | Error code ổn định, evidence, audit; artifact giữ nguyên khi thất bại |
| Failure behavior | Crash sau side effect trước receipt → `UNKNOWN` + reconcile; hết repair budget → task FAILED kèm evidence; không retry mù |
| Acceptance criteria | Tool fail không đưa task vào COMPLETED; repair ≤ budget cấu hình; mọi kết quả UNKNOWN có đường reconcile |

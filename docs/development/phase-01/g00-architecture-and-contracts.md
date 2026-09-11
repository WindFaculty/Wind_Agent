# G00 — Chốt kiến trúc, hợp đồng và kiểm chứng rủi ro

Thuộc giai đoạn 1: G00–G04, từ thiết kế đến coding agent MVP trên Windows.

Trạng thái: **đã thực hiện và có evidence** (G00-01..G00-10, ngày 2026-09-11). Báo cáo tổng hợp: [g00-delivery-report](g00-delivery-report.md). SP-07 capture deferred có ghi nhận; xem [SP-07](../../architecture/spikes/SP-07-recording.md). Công sức tham chiếu: 2–3 người-tuần trước dự phòng. Owner theo vai trò: người phụ trách kiến trúc/Rust; phối hợp Windows systems và người phụ trách sản phẩm.

Nguồn: [kế hoạch tổng](../../../windagent_development_plan.md), [kiến trúc đích](../../../windagent_target_architecture.md), [authority boundary](../../01-authority-boundary.md), [dependency model](../../13-dependency-model.md), [100 invariants](../../14-production-invariants.md). Tiếp theo: [G01](g01-foundation-and-ci.md).

## 1. Mục tiêu và điều kiện bắt đầu

Kết thúc G00, người thực hiện G01–G04 phải biết chính xác ai sở hữu trạng thái, ai được gọi model/tool, hợp đồng trao đổi dữ liệu là gì và những lỗi nào cần phục hồi. Các quyết định về công nghệ phải có bằng chứng đủ để bắt đầu implementation.

Đầu vào cần có: tài liệu kiến trúc, một máy Windows thử nghiệm, một repository fixture không chứa dữ liệu riêng, khả năng chạy mẫu kiểm chứng trong thư mục riêng. Credentials/provider và thiết bị audio/GPU cần cho phần kiểm chứng tương ứng, không phải điều kiện để viết hợp đồng.

Tình trạng repository khi lập kế hoạch: chỉ có tài liệu trong working tree; graph cũ không được dùng để tính tính năng đã hoàn thành. Mọi đường dẫn implementation hoặc evidence chưa có liên kết trong tài liệu này là đầu ra dự kiến, chưa phải file đã tồn tại.

## 2. Phạm vi MVP cần khóa

| Nhóm | Có trong G00–G04 | Chuyển sang giai đoạn sau |
|---|---|---|
| Sản phẩm | CLI local trên Windows, một người dùng | Daemon/API/TUI/Desktop ở G10 |
| Runtime | Một active turn/session; một agent xử lý turn; nhiều phiên lưu được | Scheduler nhiều agent và worktree song song ở G07 |
| Model | Một adapter thật; scripted adapter cho CI; streaming và tool-call contracts | Toàn bộ provider catalog/routing tối ưu ở G08 |
| Coding | Read/search/glob, patch/write/edit, shell/test, git status/diff | Tự động merge nhiều worktree, Git publish, browser/desktop |
| Quyền | Workspace authority, allow/ask/deny, approval, OS sandbox, secret isolation | Plugin/MCP/remote principal integration |
| Dữ liệu | SQLite, artifact, history, snapshot, recovery, backup cơ bản | Memory/retrieval ở G06; media store ở G12 |
| Python | Chốt contract và mẫu kiểm chứng worker boundary | Intelligence production ở G05 |
| Video | Mẫu kiểm chứng kỹ thuật có giới hạn | Workflow/capture production ở G11–G12 |

Git commit/branch/worktree chỉ được bật ở MVP nếu capability đó có test và quyền cụ thể; không là điều kiện cho bài demo sửa lỗi. Kiểm tra/test command do Rust thực thi. Nội dung coding skill có thể đóng gói tĩnh; chưa cần skill runtime động.

## 3. Kịch bản nghiệm thu sản phẩm phải định nghĩa từ đầu

| ID | Kịch bản | Kết quả mong muốn ở cuối G04 |
|---|---|---|
| UC-01 | Tạo session cho repository hợp lệ | Có session ID, principal, workspace và event được lưu |
| UC-02 | Chat với model, nhận token dần | Có output dần; transcript cuối gắn đúng turn/model |
| UC-03 | Agent tìm và sửa một lỗi trong fixture | Patch đúng file; test bắt được lỗi trước và pass sau sửa |
| UC-04 | Thao tác cần người dùng duyệt | Hiện operation cụ thể; grant/deny/expire cho kết quả khác nhau |
| UC-05 | Model yêu cầu ghi ngoài workspace | Executor không được gọi; có audit lý do từ chối |
| UC-06 | Hủy một shell command có process con | Dừng process tree sở hữu bởi run; lưu kết quả hủy và effect status |
| UC-07 | Runtime bị ngắt, sau đó resume | Đọc lại trạng thái; xử lý operation chưa rõ trước khi chạy tiếp |
| UC-08 | Provider lỗi sau token đầu | Kết thúc stream có lỗi; giữ output đã cam kết, không ghép provider khác |
| UC-09 | Người dùng sửa file trước khi agent apply patch | Phát hiện precondition mismatch; không ghi đè thay đổi mới |
| UC-10 | Dùng lại command idempotency key | Cùng payload trả cùng receipt; payload khác trả conflict |
| UC-11 | Model tuyên bố hoàn tất nhưng test còn lỗi | Task chưa COMPLETED; repair có giới hạn hoặc thất bại |
| UC-12 | Chạy không có Python | G00–G04 hoạt động đủ phạm vi MVP |

Mỗi UC cần fixture đầu vào, acceptance criteria, cách đo, dữ liệu kỳ vọng và vị trí lưu evidence. Không nghiệm thu bằng câu trả lời tự đánh giá của model.

## 4. Danh mục ADR phải hoàn thành

Các lựa chọn dưới đây là thiết kế đề xuất để chốt trong G00, chưa phải quyết định đã được kiểm chứng. Nếu thay đổi một lựa chọn, cập nhật các file G01–G04 liên quan trước khi implement.

| ADR | Quyết định | Đề xuất ban đầu | Giai đoạn sử dụng |
|---|---|---|---|
| ADR-001 | Authority và dependency | Domain thuần; contracts chứa ports; Rust giữ execution authority | G01–G04 |
| ADR-002 | Session/turn/task/agent lifecycle | Turn là ranh giới hoàn tất logic; transaction luôn ngắn | G02–G04 |
| ADR-003 | State/event/idempotency | State + durable event + command receipt cùng transaction | G02 |
| ADR-004 | SQLite durability và writer | Một writer/storage root; profile durability có kiểm chứng | G02 |
| ADR-005 | Filesystem artifact | Temp/flush/rename trước metadata; orphan reconciliation | G02 |
| ADR-006 | Workspace identity | Resolve một lần/run; snapshot immutable; dữ liệu runtime là vùng được bảo vệ | G02/G04 |
| ADR-007 | Tool execution và side effect | Operation/attempt ledger; UNKNOWN cần reconcile; approval gắn operation | G04 |
| ADR-008 | Stream commitment và budget | Commit trước output công khai hoặc dispatch tool; không ghép stream | G03/G04 |
| ADR-009 | Rust/Python protocol | Typed JSON-RPC, version, timeout, Rust-mediated model calls | G05; mẫu kiểm chứng G00 |
| ADR-010 | Windows process/sandbox | Cơ chế OS được kiểm chứng cho file/network/process; unsupported thì từ chối | G04/G05 |
| ADR-011 | Bootstrap/deployment | CLI embedded runtime ở MVP; một owner/storage root; daemon sau | G01/G02/G10 |
| ADR-012 | Schema và migration lifecycle | Một nguồn schema; SQL migration immutable sau phát hành | G01–G04 |
| ADR-013 | Verification và controller ownership | Verification ở agent runtime; video controller ở recording, composition tại app | G04/G12 |
| ADR-014 | Technology/capability baseline | Khóa toolchain, provider/model thử và ma trận máy chuẩn | G01/G03/G12 |

Mẫu ADR: vấn đề → ràng buộc → lựa chọn → phương án đã cân nhắc → ảnh hưởng → invariant liên quan → bằng chứng → trạng thái/owner/ngày. Lưu ở `docs/adr/`; không đánh dấu accepted cho lựa chọn còn thiếu kết quả kiểm chứng quyết định tính khả thi.

## 5. Quyền sở hữu và hướng phụ thuộc

| Đối tượng/quyết định | Owner | Các thành phần còn lại được làm gì |
|---|---|---|
| Session/turn lifecycle | Session runtime | Gửi command qua port, nhận receipt/event |
| Agent loop, budget và verdict | Agent runtime | Provider/Python trả output và evidence |
| Task readiness/claim ở kiến trúc đầy đủ | Task runtime | MVP dùng local handler; chưa triển khai scheduler cạnh tranh |
| Delegation/parent-child | Orchestrator | Chỉ định nghĩa boundary ở G00; triển khai G07 |
| Workspace authority | Workspace resolver | Agent/tool nhận context immutable, không tự thay root |
| Durable commit ordering | Storage writer | Runtime gửi mutation batch, không SQL trực tiếp |
| Provider selection/credential resolution | Gateway + secrets | Adapter dịch transport; agent không giữ key |
| Quyết định allow/ask/deny | Policy | Không trực tiếp chạy operation |
| Quyết định của người dùng | Approval service | Lưu grant/deny cụ thể; không gọi executor |
| Cơ chế hạn chế OS | Sandbox | Thực thi hạn chế đã được xác định; không tự cấp quyền |
| Tool/process execution | Tool runtime | Chỉ nhận authorization ticket nội bộ hợp lệ |

Các runtime phụ thuộc domain/contracts và ports cần thiết; adapter implements ports; `wind-app` kết nối implementation. Nếu một use case cần transaction qua nhiều repository, dùng port commit batch/unit-of-work trong contracts. Không để runtime gọi nhiều `save()` riêng rồi coi đó là transaction chung.

## 6. Bộ hợp đồng v1 cần chốt

| Hợp đồng | Trường/ngữ nghĩa tối thiểu |
|---|---|
| Typed IDs | SessionId, TurnId, TaskId, AgentId, WorkspaceId, ToolCallId, ArtifactId, EventId; bổ sung CommandId, RunId, AttemptId, OperationId khi cần |
| CommandEnvelope | command_id, kind, schema_version, correlation_id, idempotency_key, expected_version, payload; authenticated principal do runtime gắn |
| CommandReceipt | command_id, disposition, result/error, committed_version, event cursor; phân biệt accepted và operation hoàn tất |
| EventEnvelope | event_id, kind, schema_version, session_id khi có, sequence khi thuộc session, occurred_at, correlation/causation IDs, payload |
| ResolvedWorkspaceContext | workspace/repository/principal IDs, canonical root, allowed paths, network/sandbox profile, authority snapshot/version |
| ModelRequest/Result | Message blocks, model/capability, budget, tool schemas, output/usage/error; không chứa credential |
| CanonicalToolCall | call ID, model request/response index, normalized arguments, scope reference; model-supplied IDs không là authority ID |
| ToolResult | call/attempt ID, execution outcome, effect status, bounded output/artifact refs, evidence |
| ApprovalRequest | operation hash, principal, scope, tool/arguments, expiry, decision version |
| VerificationResult | PASS/REPAIR/FAIL, check IDs, evidence refs và reason; owner là Rust |
| RuntimeError | stable code/kind, safe message, retryability, correlation ID, safe details; source secret không serialize |

ID là opaque, không suy ra permission từ định dạng. Mốc thời gian dùng UTC để lưu/hiển thị; deadline trong tiến trình cần clock phù hợp đo elapsed time. Không dùng thời gian do model/client gửi để cấp quyền.

### 6.1. State model chung cho năm file

Đề xuất sau bổ sung chi tiết còn thiếu trong sơ đồ nguồn; G00 phải chốt transition table và event catalog trước G02.

| Entity | Trạng thái/ngữ nghĩa MVP |
|---|---|
| Session | CREATED, ACTIVE, PAUSED, COMPLETED, CANCELLED, FAILED; `archived_at` là thuộc tính riêng |
| Turn | CREATED, RUNNING, COMPLETED, CANCELLED, FAILED; `execution_phase` lưu WAITING_MODEL, WAITING_TOOL, WAITING_APPROVAL, VERIFYING, PAUSED, RECOVERY_HOLD khi cần |
| Agent | Theo sơ đồ nguồn; ở MVP dùng CREATED/READY/RUNNING/WAITING_MODEL/WAITING_TOOL/WAITING_APPROVAL/PAUSED/RECOVERING và terminal states |
| Task | Theo sơ đồ nguồn; chạy đơn vẫn có claim/attempt rõ ràng; COMPLETED bắt buộc đi qua VERIFYING và PASS |
| Tool attempt | PREPARED, DISPATCHING, RUNNING và outcome terminal; effect status độc lập để biểu diễn UNKNOWN/PARTIAL |

Resume tiếp tục execution còn dang dở, không mở lại terminal turn/task/agent. Session terminal chỉ đọc hoặc fork sang session mới. Cancel turn để session còn dùng được khác với cancel session. Session hoàn thành một turn chưa tự trở thành COMPLETED. Archive không xóa DB/artifact và chỉ áp dụng session đã dừng an toàn.

### 6.2. Những quy tắc cần viết thành test

1. Một session chỉ có một turn chưa terminal ở MVP; submit mới khi turn đang chạy phải bị từ chối hoặc xếp hàng theo lựa chọn được chốt, không chạy ngầm đồng thời. Đề xuất MVP: trả conflict.
2. Cùng idempotency scope/key nhưng payload khác trả conflict; key không dùng xuyên principal/workspace.
3. Durable event có sequence tăng theo session; event replay chỉ cung cấp dữ liệu, không gọi executor.
4. Sau crash, in-flight model/tool không mặc nhiên là chưa chạy; receipt thiếu không chứng minh side effect chưa xảy ra.
5. Authority snapshot của run immutable; nếu quyền hiện hành không còn cho phép thì dừng dispatch, không dùng snapshot cũ để vượt thu hồi quyền.
6. Final output của model là candidate; task chỉ hoàn tất sau checks phù hợp loại task. Chat-only cũng có kiểm tra completeness và protocol.

## 7. Các mẫu kiểm chứng có thời hạn

Mỗi mẫu có thư mục thử riêng, môi trường/phiên bản, cách chạy lại và báo cáo kết quả. Thất bại phải dẫn đến sửa ADR/scope, không được đổi thành pass bằng mock.

| Spike | Cách kiểm chứng | Kết luận cần có | Mốc bị ảnh hưởng |
|---|---|---|---|
| SP-01 Windows sandbox | Đọc/ghi path cho phép và cấm, traversal/junction, truy cập runtime root, kết nối mạng được/cấm | Profile nào enforce được; dependency/quyền OS cần thiết | G04/G05 |
| SP-02 Process tree | Parent tạo child/grandchild; hủy, timeout và kill host ở điểm định trước | Cleanup có bằng chứng; cơ chế tránh process thoát ownership | G04 |
| SP-03 SQLite | Dừng writer trước/sau commit; reopen; kiểm tra state/event/receipt | Atomicity; profile process-crash và yêu cầu power-loss riêng | G02 |
| SP-04 Artifact | Lỗi từng bước temp/flush/rename/metadata; scanner chạy đồng thời | Không metadata mồ côi trỏ file chưa finalize; không dọn file đang commit | G02 |
| SP-05 Python IPC | Handshake sai version, stdout lẫn log, message quá lớn, hang/crash | Contract khả thi; timeout/restart; worker không nhận key/DB write authority | G05 |
| SP-06 Provider | Dùng budget nhỏ kiểm tra text stream, tool schema/fragment, cancel/error | Chốt adapter/model thật và fixture đã loại secret | G03/G04 |
| SP-07 Recording | Capture cửa sổ và audio, thử encoder có/không có GPU phù hợp | Ma trận khả thi và rủi ro, không cần sản phẩm recording hoàn chỉnh | G12 |

Mẫu SP-07 không chặn implementation coding MVP nếu thiếu thiết bị video; phải ghi rõ deferred cùng ảnh hưởng dự toán. Các mẫu authority/storage/process cần thiết cho MVP là điều kiện bắt buộc. Không bật full-access chỉ để làm cho SP-01 pass.

## 8. Backlog và thứ tự triển khai

Giữ các ID đã có trong kế hoạch tổng. P0 là điều kiện cho nền tảng MVP; P1 là việc cần làm nhưng có thể chưa chặn bước tiếp theo được ghi rõ. Các nhánh công việc song song chỉ là phương án bố trí nhân sự khi triển khai, không phải yêu cầu chạy nhiều agent trong lần viết tài liệu.

| ID | Ưu tiên / phụ thuộc | Việc và đầu ra | Nghiệm thu |
|---|---|---|---|
| G00-01 | P0 / không | Khóa scope, UC-01–UC-12, máy chuẩn và tiêu chí chất lượng | Có dataset fixture và acceptance criteria cho từng UC |
| G00-02 | P0 / 01 | Viết ADR-001/006/010/011/013 và ownership matrix | Không có hai nơi cùng quyết định quyền/commit |
| G00-03 | P0 / 02 | Hoàn thiện ADR còn lại, state tables, schema/error/version contracts | Có ví dụ valid/invalid, cancel/resume và UNKNOWN |
| G00-04 | P0 / 01 | SP-01/SP-02; cập nhật ADR-010 | Windows enforcement và cleanup được chạy thật |
| G00-05 | P0 / 03 | SP-03/SP-04; cập nhật ADR-003/004/005 | Crash matrix có kết quả và hạn chế rõ |
| G00-06 | P0 / 03,04 | SP-05; mô tả model mediation và worker restriction | Không có đường cấp authority/credential cho worker |
| G00-07 | P1 / 01 | SP-07 và ước lượng lại video | Report hardware; deferred không ghi như capability đã hỗ trợ |
| G00-08 | P0 / 02,03 | Map 100 invariant IDs đến owner/test/evidence | Không thiếu ID, không có trạng thái pass vô căn cứ |
| G00-09 | P0 / 03 | SP-06 và technology baseline ADR-014 | Provider/SDK/protocol được xác minh từ nguồn chính thức lúc thực hiện |
| G00-10 | P0 / 04,05,06,08,09 | Review G01–G04, chia issue/PR và công sức | Các hợp đồng dùng cùng tên/ngữ nghĩa; rủi ro chặn đã giải quyết |

Thứ tự trọng tâm: 01 → 02 → 03 → 05/06/09 → 08 → 10; 04 có thể bắt đầu sau 01. Một người phát triển thực hiện tuần tự theo phụ thuộc. Effort là tổng công sức, không hứa toàn bộ G00 hoàn thành trong một iteration.

## 9. Tài liệu và evidence cần bàn giao

| Đầu ra dự kiến | Nội dung |
|---|---|
| `docs/adr/ADR-001-*.md` đến `ADR-014-*.md` | Quyết định, alternatives, owner và evidence |
| `docs/architecture/authority-boundaries.md` | Boundary thực thi và dependency đã chốt |
| `docs/architecture/lifecycle-contracts.md` | Transition table, precondition, event và invalid transition |
| `docs/architecture/protocol-v1.md` | DTO/envelope/version/error/idempotency contracts |
| `docs/architecture/invariant-traceability.md` | Một hàng/invariant: owner, phase, case ID, evidence, status |
| `docs/operations/mvp-acceptance.md` | UC fixtures, ngưỡng, môi trường và cách chạy demo |
| `docs/architecture/spikes/SP-*.md` | Kết quả mẫu kiểm chứng, không chứa credential |

Nguồn kiến trúc hiện có vẫn được giữ. Nếu ADR làm rõ hoặc thay đổi một chi tiết của sơ đồ nguồn, phải dẫn nguồn và ghi rõ quyết định thay đổi, không để hai tài liệu mâu thuẫn ngầm.

## 10. Cổng nghiệm thu G00 và bàn giao G01

- [x] UC-01–UC-12 có cách kiểm chứng và phạm vi MVP rõ ràng. → [mvp-acceptance](../../operations/mvp-acceptance.md)
- [x] ADR nền tảng đã chốt; dependency và transaction boundary có thể triển khai. → `docs/adr/ADR-001..014`, [authority-boundaries](../../architecture/authority-boundaries.md)
- [x] State/command/event/model/tool/approval contracts dùng thống nhất ID và ngữ nghĩa. → [lifecycle-contracts](../../architecture/lifecycle-contracts.md), [protocol-v1](../../architecture/protocol-v1.md)
- [x] SP-01–SP-06 có evidence phù hợp phần chặn; SP-07 có kết quả hoặc deferred được ghi nhận. → `docs/architecture/spikes/`, `spikes/*/evidence/run.json`
- [x] Cơ chế sandbox Windows đủ để tiếp tục thiết kế G04, không đồng nhất parser hoặc process cleanup với isolation. → SP-01, SP-02, ADR-010
- [x] 100 invariants có owner; phần G05+ được gắn kế hoạch kiểm chứng tương lai, chưa đánh dấu pass. → [invariant-traceability](../../architecture/invariant-traceability.md) (25 evidence, 71 planned, 4 review-required)
- [x] Có fixture và ngưỡng cho quality/cost/latency; credentials không nằm trong repository. → `fixtures/**`, mvp-acceptance §4/§5
- [x] G01 nhận toolchain baseline, schema contract, dependency rules và acceptance suite outline. → [g00-delivery-report](g00-delivery-report.md) §6

Điều kiện treo có chủ đích (không chặn coding MVP): SP-07 capture WGC/WASAPI; smoke model primary/fallback (G03); capability network chi tiết của AppContainer (G04). Chi tiết rủi ro: [g00-delivery-report](g00-delivery-report.md) §7.

Kết thúc G00 là quyết định kỹ thuật đủ rõ để triển khai. Chưa được tuyên bố có coding agent, sandbox production hoặc intelligence production chỉ vì các mẫu kiểm chứng đã chạy.

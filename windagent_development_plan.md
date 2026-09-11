# Kế hoạch phát triển WindAgent theo kiến trúc đích

Ngày lập: 11/09/2026. Trạng thái: đề xuất triển khai; chưa bắt đầu lập trình.

Tài liệu gốc: [windagent_target_architecture.md](windagent_target_architecture.md). Đặc tả hành vi được đối chiếu với [WIND_AGENT_RUNTIME.md](WIND_AGENT_RUNTIME.md) và [bộ tài liệu kiến trúc](docs/README.md), đặc biệt [ranh giới quyền hạn](docs/01-authority-boundary.md), [mô hình lưu trữ](docs/04-storage-model.md), [hướng phụ thuộc](docs/13-dependency-model.md) và [100 production invariants](docs/14-production-invariants.md).

Chi tiết **giai đoạn 1 — từ nền tảng đến coding agent MVP** được tách thành năm file. Các tài liệu này cụ thể hóa G00–G04; schema/defaults mới là đề xuất cần chốt khi thực hiện G00, chưa phải kết quả triển khai.

| Mã | Kế hoạch chi tiết | Trọng tâm |
|---|---|---|
| G00 | [Kiến trúc và hợp đồng](docs/development/phase-01/g00-architecture-and-contracts.md) | Use cases, ADR, authority, protocol, Windows/storage/IPC spikes |
| G01 | [Nền tảng và CI](docs/development/phase-01/g01-foundation-and-ci.md) | Workspace, domain/contracts, config, logging, schema, CLI và CI |
| G02 | [Durable runtime](docs/development/phase-01/g02-durable-runtime.md) | Transaction, lifecycle, event replay, artifact, backup và recovery |
| G03 | [Model gateway và chat](docs/development/phase-01/g03-model-gateway-and-chat.md) | Provider, secrets, context, streaming, budget và cancellation |
| G04 | [Tools và coding MVP](docs/development/phase-01/g04-tools-and-coding-mvp.md) | Policy/approval/sandbox, tool ledger, file/process safety và verification |

## 1. Điểm xuất phát và định hướng

Tại thời điểm khảo sát, thư mục làm việc chỉ có tài liệu và `.git`; các thư mục mã nguồn và manifest cũ đang được Git ghi nhận là đã xóa. Knowledge graph vẫn chứa cấu trúc của phiên bản cũ nên không đủ căn cứ để khẳng định có tính năng hiện hành nào đã hoàn thành. Kế hoạch này lấy việc xây dựng implementation mới theo kiến trúc đích làm điểm xuất phát. Nếu tái sử dụng code từ lịch sử Git, cần đánh giá riêng trước khi đưa vào backlog; không tính code đó là sản phẩm đã nghiệm thu.

Kiến trúc đích bao gồm 35 Rust crates, 5 nhóm Python và 5 ứng dụng đầu cuối. Cây thư mục mô tả vị trí và phạm vi thành phần; các hợp đồng giao tiếp, cách xử lý lỗi và tiêu chí sản phẩm vẫn cần được cụ thể hóa.

Giả định lập kế hoạch:

- Bản dùng được đầu tiên là coding agent cục bộ trên Windows, thao tác qua CLI. Đây là ưu tiên đề xuất để kiểm chứng đường thực thi lõi; có thể đổi thứ tự giao diện nếu sản phẩm ưu tiên Desktop.
- Rust giữ quyền quản lý trạng thái, quyền truy cập, model request và mọi thao tác có tác động bên ngoài. Python chỉ trả về đề xuất có cấu trúc.
- Một máy, một người dùng cục bộ và một runtime sở hữu writer của mỗi kho dữ liệu ở các mốc đầu. Đa người dùng từ xa cần phạm vi triển khai riêng.
- SQLite lưu trạng thái có cấu trúc; filesystem lưu nội dung lớn. Không thêm database server, message broker hay distributed scheduler vào mốc đầu.
- Mỗi giai đoạn tạo ra một luồng sử dụng xuyên suốt có thể chạy và kiểm chứng. Crate/module được tạo khi có implementation sử dụng nó; không lấy số thư mục đã tạo làm thước đo tiến độ.
- Windows là nền tảng phát hành đầu tiên. Linux/macOS cho core/CLI được hoàn thiện ở G13; parity của desktop automation và recording ngoài Windows chưa được kiến trúc hiện tại mô tả.

Phân biệt ba mức hoàn thành: **đã định nghĩa hợp đồng**, **đã tích hợp chạy được**, **đã đạt tiêu chí phát hành**. Một module có schema hoặc bản mô phỏng chưa được tính là hoàn thành tính năng.

## 2. Các mốc sản phẩm

| Mốc | Điều kiện | Người dùng làm được gì |
|---|---|---|
| M0 — Nền móng | G00–G02 | Khởi động runtime, tạo phiên, đọc lịch sử, phục hồi trạng thái sau khi dừng tiến trình |
| M1 — Coding agent MVP | G03–G04, trên M0 | Chat, đọc code, đề xuất và áp dụng patch, chạy kiểm tra, duyệt thao tác, hủy và tiếp tục phiên |
| M2 — Agent có lập kế hoạch | G05–G06 | Phân rã công việc, tìm context, dùng memory và review; vẫn chạy được khi Python không khả dụng |
| M3 — Nền tảng agent mở rộng | G07–G10 cùng các phụ thuộc | Nhiều agent, nhiều provider, MCP/plugin/skill/hook, TUI và Desktop/API |
| M4 — Automation và video | G11–G12 cùng các phụ thuộc | Điều khiển browser/desktop, ghi hình có khả năng phục hồi, thực thi storyboard |
| M5 — Hoàn thiện phạm vi kiến trúc | G13 sau G00–G12 | Bản phát hành có bộ cài, kiểm chứng độ bền, backup/restore và ma trận hỗ trợ công khai |

M1 là một bản có thể dùng để phát triển tiếp WindAgent. M5 là mốc hoàn thiện toàn bộ phạm vi đích; không nên yêu cầu mọi khả năng video hoặc mọi provider có mặt mới bắt đầu sử dụng M1.

## 3. Thứ tự và phụ thuộc

| Giai đoạn | Trọng tâm | Phụ thuộc để nghiệm thu | Kết quả chính |
|---|---|---|---|
| G00 | Chốt hợp đồng và kiểm chứng rủi ro kiến trúc | Không | ADR, scope MVP, mẫu kiểm chứng Windows/IPC/storage |
| G01 | Workspace phát triển, cấu hình, CI | G00 | Build tái lập, schema/config hợp lệ, test harness |
| G02 | Trạng thái bền vững và command/event runtime | G01 | Session/turn/task/agent cơ bản, storage, replay, recovery |
| G03 | Model gateway và chat đơn agent | G02 | Streaming qua Rust, credential isolation, context tối thiểu |
| G04 | Tool execution và coding agent MVP | G03 | Policy → approval → sandbox → tool → verification |
| G05 | Python IPC và planning/review | G04 | Advisory worker có giới hạn quyền và fallback |
| G06 | Code intelligence, context và memory | G05 | Context theo scope, retrieval, compaction, research |
| G07 | Task DAG và nhiều agent | G04, G05 | Scheduler, delegation, worktree, lease/fencing |
| G08 | Mở rộng provider và điều phối model | G03, G04 | Catalog, routing, quota, circuit breaker, adapter coverage |
| G09 | Skills, hooks, plugins và MCP | G04, G05 | Extension chạy qua cùng một pipeline quyền hạn |
| G10 | Daemon, API, TUI và Desktop | G04 cho lõi; G07–G09 cho đầy đủ màn hình | Nhiều client cùng dùng runtime và event stream |
| G11 | Browser và desktop automation | G04, G10 phần daemon/Desktop | Hành động UI có scope, evidence và cơ chế dừng |
| G12 | Recording và video intelligence | G02, G05, G11 | Capture → segment → remux, storyboard có kiểm chứng |
| G13 | Hoàn thiện, kiểm thử độ bền và phát hành | G00–G12 | Release candidate đạt các cổng nghiệm thu |

Đường đi để có MVP: **G00 → G01 → G02 → G03 → G04**. Đây là thứ tự triển khai mặc định khi chỉ có một luồng phát triển.

Sau G04, nếu có nhân sự, G05–G07, G08, phần lõi G10 có thể phát triển đồng thời theo hợp đồng đã ổn định; G09 bắt đầu sau hạ tầng worker ở G05. Các màn hình agent/provider/extension của G10 chỉ nghiệm thu sau backend tương ứng. Các thử nghiệm kỹ thuật G11–G12 có thể làm sớm ở G00, nhưng chưa tính là đã tích hợp sản phẩm.

## 4. G00 — Chốt hợp đồng và kiểm chứng kiến trúc

**Mục tiêu:** giải quyết các điểm có thể buộc phải sửa nhiều thành phần nếu phát hiện muộn.

**Công việc:**

1. Định nghĩa use case M1: tạo phiên trên repository, đọc file, sửa lỗi nhỏ, chạy kiểm tra, xem diff, duyệt/từ chối thao tác, hủy, resume.
2. Viết ADR cho các quyết định trong bảng dưới; bổ sung transition table đầy đủ cho session, turn, task, agent và tool attempt.
3. Xác định canonical DTO, ID, error taxonomy, schema version, idempotency key, event sequence và correlation ID. Hợp đồng sở hữu ở `wind-domain`/`wind-contracts`; Python và client dùng schema sinh ra.
4. Làm mẫu kiểm chứng nhỏ cho sandbox Windows, kill process tree, worker IPC, SQLite crash/reopen và atomic artifact write. Thử WGC/audio/encoder ở mức xác định khả thi để đánh giá sớm rủi ro video.
5. Chọn một provider/model đáp ứng streaming và tool call cho MVP; chốt thiết bị Windows dùng kiểm chứng. Phiên bản SDK/API và thư viện được xác minh theo tài liệu chính thức lúc triển khai.
6. Đưa 100 invariants vào bảng theo dõi: ID → owner → giai đoạn → loại kiểm chứng → đường dẫn bằng chứng. Chỉ đánh dấu đạt khi có bằng chứng.

| Quyết định cần chốt | Hướng đề xuất | Lý do |
|---|---|---|
| Quyền của session/turn | Turn có ranh giới hoàn tất logic; dùng nhiều transaction ngắn | Không giữ SQLite transaction trong lúc chờ model, tool hoặc approval |
| State và event | Authority tables và durable event cùng transaction; publish sau commit | Tránh state đổi nhưng mất event; replay dựng lại projection, snapshot chỉ là dữ liệu dẫn xuất |
| Durability | Kiểm chứng `synchronous=NORMAL` trong tài liệu; cân nhắc `FULL` theo yêu cầu chịu mất điện | Phục hồi sau process crash và bảo toàn commit khi mất điện là hai yêu cầu khác nhau |
| Tác động bên ngoài | Persist operation/attempt trước dispatch; lưu receipt; reconcile khi kết quả chưa rõ | DB transaction không rollback được một lệnh shell hay request đã gửi ra ngoài |
| Scheduler | Task runtime quyết định task sẵn sàng; orchestrator cấp agent/budget; agent loop chạy iteration | Tránh ba bộ lập lịch tranh quyền sở hữu cùng một trạng thái |
| Model cho Python | Rust gọi gateway rồi cung cấp dữ liệu cho worker; nếu cần callback thì qua RPC được giới hạn | Planner/embedding/reviewer không nhận API key hoặc tự mở đường gọi provider |
| Python isolation | Worker dùng tiến trình có giới hạn OS, env tối thiểu, scratch riêng, quyền mạng/file theo profile | Việc chỉ ghi “advisory only” trong code không tự ngăn quyền của tiến trình |
| Verification và video controller | Verification trong `wind-agent-runtime/verification`; controller trong `wind-recording/controller`, ghép nối tại `wind-app` | Hai tên xuất hiện ở sơ đồ hành vi nhưng chưa có crate riêng trong cây đích |
| Một writer, nhiều client | `wind-app` là composition root; daemon sở hữu runtime, client gửi command | Desktop/API/CLI không được vô tình tạo các authority writer cạnh tranh |
| Authority workspace | Resolve một lần ở đầu execution scope từ principal và workspace registry | ID do client gửi chỉ là đầu vào tra cứu, không phải quyền truy cập |
| Schema/migration | Schema sinh từ một nguồn; thêm migration theo feature, số thứ tự tăng dần | Danh sách 0001–0011 trong cây đích chưa là schema SQL đã chốt |
| Contract ports còn thiếu | Chốt thêm port cần cho turn, intelligence, context/code index và giao tiếp worker | Tránh runtime phải import implementation storage/provider/Python trực tiếp |

**Đầu ra:** ADR, đặc tả protocol v1, ma trận invariants, checklist MVP, báo cáo các mẫu kiểm chứng và backlog G01–G04.

**Cổng nghiệm thu:** mỗi quyết định có owner và kết luận; chứng minh được đường kiểm soát process/filesystem trên Windows; có test fixture cho model/tool/worker; không còn điểm mơ hồ về ai được commit state hoặc execute tool. Nếu profile sandbox chưa thực hiện được trên OS, capability tương ứng phải bị tắt và báo rõ; G04 chưa được tính đạt cho capability đó.

## 5. G01 — Nền tảng repository, build và CI

**Mục tiêu:** có môi trường phát triển tái lập trước khi thêm nghiệp vụ.

**Thành phần:** Cargo workspace; Python/uv workspace; `wind-domain`, `wind-contracts`, `wind-config`, `wind-observability`, `wind-app`; CLI bootstrap; `schemas/`, `scripts/`, `.github/workflows/`.

**Công việc:**

1. Tạo manifest, lockfile, toolchain constraints, scripts bootstrap/build/test/lint và cấu trúc test thực sự được runner phát hiện.
2. Đặt domain ID, errors, command/event envelope và DTO đầu tiên. Sinh schema và kiểm tra khác biệt schema trong CI.
3. Tạo loader/validator cho `wind.toml`, `logging.toml`; quy tắc cấu hình global/workspace/profile/environment và lỗi cấu hình có vị trí rõ ràng. Các file cấu hình khác bổ sung theo feature sở hữu chúng.
4. Structured logs với correlation ID và redaction từ đầu; không đưa nội dung nhạy cảm vào lỗi debug mặc định.
5. CLI có `doctor`, kiểm tra config, phiên bản và bootstrap runtime. `wind-app` ghép dependency qua interface.
6. Kiểm tra dependency bị cấm trong CI. Chuẩn bị scripted provider, fake clock, fake tool và worker fixture, không cần credential để chạy CI thông thường.

**Đầu ra:** một checkout sạch có thể build/test bằng hướng dẫn trong README; CLI chẩn đoán được cấu hình; CI Rust và schema hoạt động. Python test job được kích hoạt khi có package chạy ở G05, hoặc với protocol fixture tối thiểu ở giai đoạn này.

**Cổng nghiệm thu:** bootstrap thành công trên Windows sạch; dependency graph không có vòng hoặc import bị cấm; config sai bị từ chối trước khởi động; schema generation lặp lại không tạo khác biệt; dữ liệu bí mật mẫu bị che trong logs.

**Phạm vi để sau:** provider thật, agent loop, shell tool và UI sản phẩm.

## 6. G02 — Storage và runtime bền vững

**Mục tiêu:** session, turn, task và agent có trạng thái rõ ràng, có thể phục hồi sau dừng tiến trình.

**Thành phần:** `wind-storage`, `wind-command-runtime`, `wind-event-runtime`, `wind-session-runtime`, `wind-artifacts`; phần identity/authority của `wind-workspace`; model trạng thái trong `wind-domain`; bootstrap/recovery tại `wind-app`.

**Công việc:**

1. Cài SQLite migration runner, foreign keys, WAL, busy timeout, bounded writer và nhiều read connection. Định nghĩa storage root `.wind/` cùng quyền đọc/ghi; không suy ra quyền từ cwd ngẫu nhiên.
2. Tạo schema tối thiểu cho principal/workspace, session/turn, task/task attempt, agent/agent run, command idempotency, events và artifact metadata. Task/agent lúc này chưa có scheduler song song.
3. Cài create/start/pause/cancel/resume/fork/archive cho session theo transition table. Fork có ID và lineage mới, không tái thực thi tool cũ.
4. Command validation và idempotency: cùng key/cùng payload trả lại kết quả; cùng key/khác payload báo conflict.
5. Commit mutation và durable event trong cùng transaction; sequence tăng theo session. Subscriber nhận event sau commit, có cursor để đọc bù, xử lý event giao lặp.
6. Artifact store: temp write → flush phù hợp OS → rename → metadata transaction; hash/size/provenance; scanner phát hiện orphan và chỉ dọn sau thời gian an toàn, không xóa file đang finalize.
7. Snapshot có version/checksum/event cursor. Recovery ưu tiên authoritative state, dựng lại projection; không yêu cầu Python tồn tại.
8. Phân loại durable event và event streaming tạm thời. Token delta có thể batch; các state transition và kết quả đã cam kết phải có dữ liệu phục hồi.
9. CLI hỗ trợ xem session/history, fork, archive và tiếp tục phiên mô phỏng. Tạo đường backup/restore tối thiểu và kiểm tra mở lại DB.

**Đầu ra:** demo session lifecycle tồn tại qua restart; event replay tái tạo trạng thái quan sát được; artifact có checksum kiểm tra được.

**Cổng nghiệm thu:** inject crash trước/sau transaction cho kết quả all-or-nothing; retry command không tạo thêm mutation; mỗi session không có sequence trùng; artifact metadata không trỏ tới file chưa finalize; snapshot hỏng không làm mất authority state; schema nâng cấp từ phiên bản fixture trước đó thành công.

**Phạm vi để sau:** model thật, external side effects, task DAG, lease đa agent. Các bảng approval/tool/model usage được bổ sung trước tính năng tương ứng ở G03–G04.

## 7. G03 — Model gateway và chat đơn agent

**Mục tiêu:** người dùng chat và nhận streaming qua runtime Rust, có giới hạn tài nguyên và lịch sử bền vững.

**Thành phần:** `wind-model-gateway`, `wind-providers`, `wind-model-catalog`, `wind-secrets`, `wind-agent-runtime`; bản tối thiểu `wind-context-core`, `wind-instruction-runtime`; CLI chat/run.

**Công việc:**

1. Cài canonical model request/response/tool-call/usage/error, kiểm tra capability; một scripted adapter và một adapter thật cho MVP. Danh sách provider đầy đủ xử lý ở G08.
2. Cài secret reference và OS credential store; config lưu tham chiếu thay cho key. Agent và Python không được nhận credential; provider transport chỉ nhận credential tại ranh giới có thẩm quyền.
3. Catalog tĩnh đầu tiên: model ID/alias, context limit, capability, pricing metadata có nguồn và thời điểm; giá chưa biết phải thể hiện là chưa biết.
4. Agent state machine với direct strategy, WAITING_MODEL, COMPLETED/CANCELLED/FAILED; giới hạn iteration/time/token/model concurrency.
5. Context gồm instruction hierarchy, task/turn, history trong token budget. Nội dung file/tool/model là dữ liệu không tin cậy, không được nâng thành policy.
6. Streaming assembler, cancellation, timeout và bounded buffers. Model request/usage và kết quả cuối được lưu với session/turn liên quan.
7. Implement stream commitment: lỗi trước nội dung hiển thị đầu tiên có thể retry/fallback; sau commitment thì kết thúc stream với lỗi rõ ràng. Tool call chỉ có thể dispatch sau khi parse/validate đầy đủ; commitment phải tính cả việc tool được giao để thi hành.
8. Kiểm tra schema cho provider-specific options; chưa có schema thì từ chối passthrough tùy ý.

**Đầu ra:** CLI chat với provider thật, trả token dần, hủy được, xem lại lịch sử và model usage; chạy demo tương tự bằng fixture trong CI.

**Cổng nghiệm thu:** không ghép hai stream provider sau commitment; input vượt budget/capability bị từ chối có lý do; provider timeout và malformed stream không treo runtime; hủy request giải phóng tài nguyên; key không xuất hiện trong event/log/context.

**Phạm vi để sau:** thực thi tool do model đề xuất, semantic planning, routing tối ưu nhiều provider. Lúc này tool call được chuẩn hóa và lưu/hiển thị, chưa thực thi.

## 8. G04 — Tool execution và coding agent MVP

**Mục tiêu:** hoàn thành một tác vụ lập trình nhỏ trên repository thật với quyền thực thi được kiểm soát.

**Thành phần:** `wind-tool-runtime`, `wind-policy`, `wind-approval`, `wind-sandbox`, `wind-workspace`; loop/verification/recovery trong `wind-agent-runtime`; config `tools.toml`, `policy.toml`, `sandbox.toml`, `agents.toml`.

**Công việc:**

1. Tool registry và schema; builtins đọc/tìm file, write/edit/patch, shell exec/stdin/process, git status/diff. Commit/branch/worktree đi qua cùng pipeline; chỉ bật khi đã có kiểm chứng quyền tương ứng.
2. Tạo immutable `ResolvedWorkspaceContext` từ principal và registry. Canonicalize path; kiểm tra traversal, symlink, Windows junction/reparse point và thay đổi đường dẫn giữa lúc kiểm tra/thực thi.
3. Pipeline duy nhất: validate → workspace check → policy allow/ask/deny → approval nếu cần → sandbox → execute → normalize → persist result/artifact → audit. DENY và approval bị từ chối/hết hạn phải kết thúc trước executor.
4. Approval gắn operation cụ thể: tool, normalized arguments/hash, workspace, principal, scope và thời hạn. Khi input hoặc quyền thay đổi phải đánh giá lại; token approval không dùng được cho thao tác khác.
5. OS sandbox profile cho read-only/workspace-write/network-restricted; full-access chỉ qua cấu hình và quyền rõ ràng. Shell parser/rule matcher hỗ trợ phân quyền, nhưng không được tính là OS sandbox.
6. Process tree management, timeout, cancellation, stdout/stderr limits và spill output lớn sang artifact. Concurrency giới hạn cho cả tool và model.
7. Persist tool call/attempt trước dispatch. Với kết quả chưa rõ sau crash, chuyển sang reconcile/blocked-for-review; chỉ retry tự động nếu chứng minh an toàn hoặc có idempotency được endpoint hỗ trợ.
8. Agent loop model → tool → model; deterministic verification cho task trước COMPLETED, dựa trên yêu cầu tác vụ và bằng chứng như exit code, diff, file/hash. Retry/repair có budget và stop condition.
9. Checkpoint trước mutation khi phù hợp; phát hiện file người dùng đã thay đổi trước khi apply/rollback; không tự rollback dữ liệu ngoài checkpoint. Completion commit là commit trạng thái turn, không mặc định là Git commit.
10. CLI trình bày diff, tool progress, approval, kết quả kiểm chứng; hỗ trợ cancel/resume. Thêm general/coder/tester definitions và skill coding tối thiểu dưới dạng nội dung; runtime skill động ở G09.

**Đầu ra / demo M1:** trên repository fixture có một lỗi, agent đọc code → sửa file → chạy test → báo diff và evidence; một thao tác bị từ chối không chạy; một phiên bị ngắt được tiếp tục với trạng thái giải thích được.

**Cổng nghiệm thu:**

- Tất cả mutation đi qua pipeline; các ca deny/expired approval/path escape/argument tampering không chạm executor.
- Hủy session dừng process tree do session sở hữu; không còn process con ngoài các trường hợp detached được định nghĩa rõ.
- Test thất bại không thể đưa task vào COMPLETED; repair dừng khi hết budget.
- Crash ở khoảng sau side effect nhưng trước lưu receipt không gây phát lại thao tác mù.
- Có kiểm chứng chạy thật trên Windows cho file/process sandbox, ngoài unit test và mock.

**Phạm vi để sau:** nhiều agent sửa song song, Python intelligence, MCP/plugin, browser/desktop. Đây là mốc MVP; các quyền an toàn và recovery cơ bản là yêu cầu của mốc này.

## 9. G05 — Python intelligence qua IPC

**Mục tiêu:** bổ sung planning và review mà Rust vẫn hoạt động độc lập khi Python lỗi.

**Thành phần:** `wind-ipc`, `python/wind_intelligence`, `python/wind_evaluation`; plan-execute/replan/semantic review bridge của agent runtime; Python process manager do Rust sở hữu.

**Công việc:**

1. JSON-RPC qua stdio trước; handshake, protocol/schema version, request ID, cancellation, timeout, giới hạn message size và số request đồng thời. stdout chỉ chứa protocol, logs sang stderr.
2. Rust spawn/health/heartbeat/monitor/restart/shutdown worker, có backoff và restart budget; stale response sau timeout/restart bị bỏ qua theo generation/request ID.
3. Hạn chế env, handles, filesystem và network của worker theo kết quả G00; chỉ cấp snapshot/context được phép và scratch được quản lý. Python không truy cập DB authority hoặc workspace thật để ghi.
4. Cài classify_task, choose_strategy, create_plan, replan, review_result, semantic_verify; API rank/summarize có hợp đồng nhưng chất lượng retrieval phát triển tiếp ở G06.
5. Python trả `PlanDecision`, `ReviewResult` và dữ liệu advisory. Rust kiểm tra schema, DAG/cycle, tool names, scope, budget, provenance và state version trước khi chấp nhận plan.
6. Model inference phục vụ intelligence do Rust gateway thực hiện; callback nếu có phải qua protocol được chốt ở G00, giới hạn mục đích và budget, không trao API key.
7. Review semantic là bằng chứng bổ sung. Rust giữ quyết định cuối; điểm confidence cao không được thay thế deterministic check bắt buộc.
8. Lập evaluation harness, dataset task nhỏ và graders để so sánh direct strategy với plan-execute; version prompt/config/model của từng lần đánh giá.

**Đầu ra:** tác vụ nhiều bước được lập plan, Rust chấp nhận rồi thực thi; người dùng xem được plan và review. Khi worker bị tắt, runtime có direct strategy hoặc thông báo phần advisory không khả dụng.

**Cổng nghiệm thu:** sai version/schema bị từ chối; plan vượt quyền/cyclic/response cũ không được áp dụng; worker crash/hang không mất session hoặc làm chạy lặp tool; thử đọc secret/ghi authority state từ worker bị ngăn; fallback hoạt động trong bài kiểm tra không có Python.

**Phạm vi để sau:** tối ưu embedding/retrieval, adaptive strategy đầy đủ và video planning.

## 10. G06 — Context, code intelligence, memory và research

**Mục tiêu:** tìm đúng dữ liệu cho task lớn hơn và giữ lịch sử trong budget mà không làm mất ranh giới quyền hạn.

**Thành phần:** `wind-context-core`, `wind-instruction-runtime`, `wind-code-intelligence`, `wind-memory-core`; context/retrieval/embeddings/memory/summarizer của `wind_intelligence`; `wind_research`, `wind_evaluation`.

**Công việc:**

1. Hoàn thiện thứ tự instruction đã mô tả trong [context architecture](docs/06-context-architecture.md), WIND.md/AGENTS.md/CLAUDE.md compatibility và directory scope; có provenance và quy tắc giải quyết xung đột.
2. Rust quản lý code index: lexical search/repository map trước, sau đó Tree-sitter AST, symbols, references, definitions, call/dependency graph và LSP diagnostics theo ngôn ngữ hỗ trợ.
3. Python rank/rerank/query expansion/hybrid retrieval nhận candidates từ Rust. Embedding inference qua gateway hoặc compute worker được cấp quyền rõ; việc publish index/cache bền vững do Rust kiểm soát.
4. Context builder kiểm tra scope, freshness, provenance và token budget sau khi nhận đề xuất; có deterministic fallback khi Python không hoạt động.
5. Compaction và summary versioned, giữ link tới history/evidence gốc. Summary không sửa task state, approval, quyền hay nội dung authoritative history.
6. Working/episodic/semantic/project memory: Rust quản lý ghi/đọc/retention/deletion; Python đề xuất extraction/consolidation. Tách dữ liệu giữa workspace/principal, có quyền xem và xóa memory.
7. Research pipeline: query planning → Rust web/browser fetch → source ranking/extraction → synthesis/citation/fact check. Python không tự thực hiện request mạng thay mặt runtime.
8. Bộ đánh giá retrieval relevance, citation correctness, context budget, tỉ lệ hoàn thành task và cost/latency; so sánh với baseline G05 trên cùng dataset.

**Đầu ra / demo M2:** hỏi về một luồng code rồi sửa lỗi liên quan nhiều file; context có nguồn; phiên dài tiếp tục được sau compaction; research trả dẫn nguồn có thể kiểm tra.

**Cổng nghiệm thu:** không lấy context/memory từ workspace ngoài scope; file đổi làm index/candidate lỗi thời bị phát hiện; compaction giữ nguyên authority state; prompt injection trong file/tool/memory không thay đổi quyền; benchmark cải thiện theo ngưỡng chốt trên baseline mà không vượt budget đã công bố.

**Phạm vi để sau:** không đặt vector database ngoài tiến trình làm điều kiện cho mốc này. `wind_experiments` chỉ chứa thử nghiệm, chưa được dùng như dependency của runtime production.

## 11. G07 — Task DAG và orchestration nhiều agent

**Mục tiêu:** nhiều agent phối hợp có giới hạn, có trạng thái bền vững và không ghi đè workspace của nhau.

**Thành phần:** `wind-task-runtime`, `wind-orchestrator`; delegation trong `wind-agent-runtime`; worktree/lock/checkpoint/merge của `wind-workspace`; lease/task dependency/agent message repositories.

**Công việc:**

1. Task graph với dependency, ready queue, claim, attempt, retry và terminal states; phát hiện cycle và dependency không thể hoàn thành.
2. Supervisor quản lý parent/child, spawn/delegate/replace/escalate; mỗi agent có session, immutable workspace authority, context và budget riêng.
3. Phân quyền giảm dần từ parent tới child; reserve budget trước khi spawn để nhiều child không cùng tiêu toàn bộ budget parent. Giới hạn depth, agent/task/tool/model/intelligence concurrency.
4. Scheduler có priority/fairness và bounded queue; task runtime sở hữu readiness/claim, orchestrator sở hữu phân công actor và tài nguyên.
5. Agent mailbox bền vững, message ID/idempotency, ordering đã định nghĩa và backpressure; không dùng bộ nhớ tiến trình làm nguồn duy nhất.
6. Agent sửa code song song dùng Git worktree; kiểm tra repo dirty, phân công worktree, khóa, diff, merge conflict và cleanup an toàn. Chỉ cleanup khi đã giải quyết output và quyền sở hữu.
7. Lease/heartbeat/fencing ở claim, mutation và tool dispatch; worker cũ mất lease không được commit. Side effect đã gửi ra ngoài cần reconcile nếu endpoint không hỗ trợ fencing/idempotency.
8. Cancellation parent → child → tool/process; parent chỉ hoàn tất sau khi child resolution policy được áp dụng. Detached agents phải có owner, budget, lifecycle và khả năng quan sát riêng.
9. Failure policies retry/replace/partial/skip/escalate/fail-parent, tất cả có giới hạn và evidence. Agent lỗi không tự kéo theo retry mọi task trong graph.
10. Tạo và kiểm chứng definitions general/planner/explorer/coder/reviewer/debugger/tester/security/researcher; role video hoàn thiện ở G12.

**Đầu ra:** explorer phân tích, coder sửa trong worktree riêng, tester kiểm tra và reviewer phản hồi; root tổng hợp kết quả với evidence. Khôi phục được công việc khi một agent hoặc runtime bị ngắt.

**Cổng nghiệm thu:** hai worker tranh một task chỉ có một owner hợp lệ; fencing từ chối stale commit; tổng budget được reserve không vượt parent; agent song song không sửa chung working tree; mất lease/crash không gây phát lại side effect chưa rõ; cancellation và parent completion đúng policy; merge conflict được báo và giữ lại dữ liệu để giải quyết.

**Phạm vi để sau:** cluster nhiều máy, distributed leases và autoscaling không thuộc kiến trúc local-first hiện tại.

## 12. G08 — Provider coverage, catalog và routing

**Mục tiêu:** đổi model/provider theo capability, chất lượng, sức khỏe và budget mà không thay đổi logic agent.

**Thành phần:** `wind-model-gateway`, `wind-providers`, `wind-model-catalog`, `wind-secrets`, `wind-observability`; routing recommendations của Python; `models.toml`, `providers.toml`.

**Công việc:**

1. Tách provider identity, provider instance, model ID và alias. Mỗi adapter khai báo auth, request schema, capability và mapping lỗi/usage/streaming.
2. Hoàn thiện các adapter trong cây đích theo đợt: OpenAI-compatible và Ollama; OpenAI/Anthropic/Google; sau đó Groq/Mistral/OpenRouter/OpenCode/Zen/KiraAI/NVIDIA. Đây là thứ tự triển khai đề xuất, không khẳng định API của các dịch vụ tương đương nhau.
3. Với từng tên provider: xác minh sản phẩm/endpoint chính xác, tài liệu chính thức, cơ chế auth và bộ capability thực tế lúc triển khai. Dùng adapter chung chỉ khi contract test chứng minh tương thích.
4. Catalog discovery, metadata, alias, pricing và benchmark metadata có nguồn/version/freshness. Capability chưa được kiểm chứng phải hiển thị unknown/unsupported.
5. Routing dựa trên capability match, health, latency, quota và cost; Rust kiểm tra recommendation của Python trước quyết định cuối.
   Hoàn thiện lựa chọn direct/plan-execute/ReAct/delegate/adaptive trong agent runtime dựa trên capability và kết quả đánh giá; Python đề xuất chiến lược, Rust kiểm tra quyền, budget và điều kiện dừng trước khi chuyển.
6. Rate limit, concurrency, quota, retry có backoff/jitter, circuit breaker và fallback trước commitment; tôn trọng tín hiệu giới hạn từ provider khi có.
7. Budget accounting: reserve trước request, reconcile theo usage thực tế; xử lý request bị hủy/usage thiếu một cách bảo thủ, không giả sử chi phí bằng 0.
8. Contract fixtures cho text, tool-call fragments, malformed output, rate limit, timeout, cancellation và stream commitment. Live smoke test tách khỏi CI offline, có credential và budget riêng.

**Đầu ra:** model/provider registry và màn hình/CLI lựa chọn; báo cáo routing/usage; ma trận tích hợp cho tất cả provider được liệt kê trong kiến trúc đích.

**Cổng nghiệm thu:** mỗi adapter được công bố hỗ trợ có contract test và live smoke evidence; provider-specific field ngoài schema bị từ chối; fallback không ghép stream; định tuyến không chọn model thiếu capability hoặc vượt budget; lỗi một provider được cô lập. Provider chưa xác định được endpoint hoặc chưa test thật phải giữ trạng thái pending, không tính hoàn tất phạm vi provider đó.

**Phạm vi để sau:** tối ưu tự động dựa trên benchmark chỉ được bật sau khi có dữ liệu đủ dùng; không dùng tên provider để suy đoán chất lượng hay giá.

## 13. G09 — Skills, hooks, plugins và MCP

**Mục tiêu:** mở rộng khả năng của agent mà mọi action vẫn chịu cùng chính sách thực thi.

**Thành phần:** `wind-skill-runtime`, `wind-hook-runtime`, `wind-plugin-runtime`, `wind-mcp`; manifests và schema; `skills.toml`, `hooks.toml`, `mcp.toml`; `skills/`, `plugins/`, `prompts/`.

**Công việc:**

1. Skill parser/registry/matcher/lifecycle, scope và provenance; nạp nội dung theo nhu cầu. Skill chỉ đưa hướng dẫn, không cấp permission mới.
2. Hooks tại các event được khai báo: session/turn/model/tool/approval/agent. Giới hạn thời gian, recursion depth và cách lỗi hook ảnh hưởng workflow; hook chạy shell/HTTP phải qua policy và executor.
3. Plugin manifest có version/capability/permission/dependency; lifecycle install/enable/disable/update, isolation và xử lý crash. Quyền mở rộng phải được cấu hình rõ, không thừa hưởng ngầm từ host.
4. MCP client registry/discovery, tools/resources/prompts/search; stdio trước, HTTP và SSE theo phiên bản protocol và nhu cầu tương thích được chốt. Không giả định mọi server hỗ trợ mọi transport.
5. Normalize MCP/plugin tool vào canonical ToolCall/ToolResult; dùng chung schema validation, workspace authority, approval, sandbox, timeout, output cap và audit.
6. MCP server của WindAgent công bố tập capability được cấp quyền, có auth/scope và cancellation; không biến việc expose server thành một đường bypass tool runtime.
7. Prompt/resource/tool output bên ngoài giữ nhãn dữ liệu không tin cậy. Kiểm tra hướng dẫn giả mạo, schema thay đổi và tool description cố mở rộng scope.
8. Cài các plugin builtin filesystem/developer-tools/GitHub; browser plugin được tích hợp và kiểm chứng tiếp tại G11. Hoàn thiện CLI `skills`, `plugins`, `mcp`.

**Đầu ra:** cài/bật một skill và plugin, kết nối MCP server mẫu, gọi tool có approval; quan sát lỗi và tắt extension mà runtime vẫn chạy.

**Cổng nghiệm thu:** cùng operation qua native/MCP/plugin cho cùng quyết định quyền; hook không tạo vòng lặp vô hạn; extension crash hoặc output lớn không làm sập host; permission expansion không tự được chấp nhận; schema thay đổi được phát hiện; MCP server không truy cập workspace ngoài principal scope.

**Phạm vi để sau:** marketplace công cộng, thanh toán và hệ thống phân phối plugin không được cây kiến trúc này yêu cầu.

## 14. G10 — Daemon, API, TUI và Desktop

**Mục tiêu:** các giao diện cùng sử dụng một runtime và một hệ trạng thái, có thể kết nối lại sau gián đoạn.

**Thành phần:** `wind-api`, `wind-app`, `apps/daemon`, `apps/web-api`, `apps/cli`, `apps/tui`, `apps/desktop`; named pipe/client IPC của `wind-ipc`.

**Công việc:**

1. Daemon làm chủ bootstrap/shutdown/recovery và worker manager. Khóa quyền sở hữu runtime theo storage root; khởi động thêm client không được tạo writer độc lập.
2. `wind-api` triển khai route/middleware/auth/streaming; `apps/web-api` là entrypoint triển khai. Nếu chạy standalone thì phải tuân thủ cùng cơ chế ownership và không cạnh tranh với daemon.
3. Hoàn thiện API sessions/turns/tasks/agents/models/providers/tools/approvals/workspaces/artifacts/events/health. Schema dùng lại từ contracts; client không được gửi authority context để backend tin trực tiếp.
4. Local authentication, authorization theo principal/workspace và ACL cho IPC. HTTP bind loopback mặc định; remote exposure cần cấu hình triển khai, authentication, TLS và đánh giá scope riêng.
5. Event stream có cursor, replay khi reconnect, dedup, bounded buffer và resync từ snapshot/read API. Client chậm không được chặn authority writer.
6. CLI hoàn thiện run/chat/exec/resume/fork/agents/sessions/models/providers/mcp/skills/plugins/doctor/config.
7. TUI có chat, task/agent tree, diff, approval, session và settings; không đặt business state machine trong UI.
8. Desktop Tauri có session/chat, progress, agent/task, diff, approvals, artifacts, provider/settings và diagnostics. Sidecar Rust/Python có version, lifecycle và permission rõ ràng; native command chỉ chuyển tiếp vào cùng application core.
9. Kiểm thử nhiều client mở một session, trả lời approval đồng thời, client mất kết nối, daemon restart, cập nhật schema và stale UI state.

**Đầu ra / demo M3:** bắt đầu task trên CLI, theo dõi và duyệt trên Desktop, mở TUI để xem agent; đóng giao diện không làm mất phiên; kết nối lại có lịch sử đầy đủ.

**Cổng nghiệm thu:** không có authority mutation riêng trong UI; hai câu trả lời approval chỉ có một quyết định hợp lệ được commit; API từ chối authority override/cross-workspace access; replay không nhân đôi trạng thái; hủy từ bất kỳ client có quyền nào đều truyền tới runtime; bộ cài thử có thể tìm/khởi động đúng sidecar.

**Phạm vi để sau:** kiến trúc hiện có `apps/web-api`, chưa có ứng dụng web frontend độc lập. Không tự thêm SaaS dashboard hoặc cloud control plane. Giao diện recording được bổ sung ở G12.

## 15. G11 — Browser và desktop automation

**Mục tiêu:** agent thao tác trình duyệt và ứng dụng Windows với mục tiêu hành động rõ ràng, có thể dừng và kiểm chứng.

**Thành phần:** `wind-browser-runtime`, `wind-desktop-runtime`, browser/image/user-input tools; policy desktop/network/download; browser plugin và skills browser/desktop.

**Công việc:**

1. Browser manager quản lý Chromium, profile, page/tab, navigation, DOM, action, screenshot và download; tài nguyên thuộc session và có cleanup.
2. Cô lập profile/session; auth state và cookie không đi vào context/log mặc định. Download được kiểm tra scope và lưu qua artifact/workspace policy; truy cập URL tuân thủ network policy.
3. Desktop Windows: khám phá application/window, accessibility tree, keyboard/mouse/typing, screen capture và vision bridge. Rust thực thi input; model/Python chỉ đề xuất mục tiêu/hành động.
4. Ràng buộc action với application/window/page cụ thể; xác minh foreground/focus và trạng thái quan sát đủ mới trước khi gửi input, đặc biệt khi UI thay đổi giữa các bước.
5. UI-action policy, approval theo action cụ thể, nút dừng khẩn và can thiệp của người dùng. Hành động có tác động bên ngoài như gửi form/xóa dữ liệu phải áp dụng policy tương ứng.
6. Verification trước/sau action: DOM/accessibility assertion hoặc screenshot evidence có provenance; không coi việc API click trả thành công là tác vụ đã hoàn thành.
7. Browser crash, cửa sổ đóng, display scale thay đổi, focus sai, màn hình khóa hoặc desktop không khả dụng đều có cách kết thúc/recover hữu hạn.
8. Tích hợp các màn hình trạng thái và approval vào Desktop; thông báo phần UI đang được agent điều khiển, quản lý screenshot và dữ liệu nhạy cảm theo retention policy.

**Đầu ra:** agent thực hiện workflow có kiểm chứng trên website fixture và ứng dụng Windows fixture; người dùng dừng được giữa chừng; screenshot gắn với task/action.

**Cổng nghiệm thu:** URL/path/window ngoài scope bị chặn; không gõ vào cửa sổ không đúng mục tiêu khi đổi focus; hủy workflow dừng input tiếp theo và xử lý process thuộc session; browser crash không làm mất task state; thao tác không đạt trạng thái mong muốn được báo thất bại hoặc repair trong budget.

**Phạm vi để sau:** automation trên Linux/macOS và mọi ứng dụng Windows tùy ý không mặc nhiên được hỗ trợ. Công bố ma trận application/capability đã kiểm chứng.

## 16. G12 — Recording và video intelligence

**Mục tiêu:** biến kế hoạch video thành các hành động và bản ghi có nguồn gốc rõ ràng, phục hồi được phần đã hoàn tất.

**Thành phần:** `wind-recording`, `python/wind_video_intelligence`; video agent/skill/prompts; recording UI; `recording.toml`; artifact/storage/recovery.

**Công việc:**

1. Recording controller/state machine có start/pause/resume/stop/finalize/cancel/error; phiên recording liên kết session/task, artifact và action timeline.
2. Capture window/display qua WGC và D3D11; audio system/microphone qua WASAPI theo quyền đã cấp; input events có timestamp cùng clock/timeline được xác định.
3. Encoder capability detection; NVENC khi phần cứng/driver đáp ứng, FFmpeg/software fallback khi profile hỗ trợ. Giới hạn resolution/FPS/bitrate theo capability công bố.
4. Ghi MKV segments với manifest/checksum và trạng thái finalize; phục hồi segments hoàn tất sau crash, xử lý segment dang dở rồi remux MP4. Không cam kết bảo toàn đoạn chưa ghi bền vững.
5. Bounded capture/encode queues, quy tắc backpressure/drop, disk quota/free-space check và diagnostics cho dropped frames, encode latency, A/V drift.
6. Python xử lý episode/script/storyboard/scene/action plan/pacing/correction/narration; Rust validate rồi giao action cho desktop/browser/tool runtime. Narration synthesis nếu cần provider hoặc process phải qua gateway/executor được cấp quyền.
7. Điều phối IDE/browser/presentation automation theo action plan; checkpoint ở ranh giới scene, evidence trước chuyển scene và retry hữu hạn. Recording không được cấp thêm quyền điều khiển desktop.
8. Preview, timeline, segment status, export/cancel/recovery trong Desktop. Metadata và provenance nối plan → action → recording → final artifact.
9. Kiểm chứng output: file decode được, duration/stream/audio phù hợp, sync trong ngưỡng; semantic review script/scene chỉ là một phần của verification.

**Đầu ra / demo M4:** nhận brief → tạo storyboard → thực thi một demo code/browser → ghi và export MP4. Ngắt tiến trình giữa bản ghi vẫn phục hồi được các segment đã finalize.

**Cổng nghiệm thu:** chạy thành công trên ma trận thiết bị/profile đã công bố, gồm máy không có NVENC nếu công bố software fallback; disk-full/encoder crash không làm hỏng metadata của segment hoàn tất; pause/resume giữ timeline nhất quán; artifact có hash/provenance; caption/narration/scene verification không tự phê duyệt UI action.

**Ngưỡng benchmark đề xuất để kiểm chứng:** thử profile 1080p/30 FPS trong 30 phút, dropped frames dưới 1%, A/V drift dưới 100 ms. Đây là mục tiêu ban đầu, chưa phải kết quả đo hoặc cam kết hỗ trợ mọi máy; chốt cấu hình chuẩn và điều chỉnh bằng quyết định có ghi nhận sau mẫu kiểm chứng G00.

## 17. G13 — Kiểm thử độ bền, hoàn thiện nền tảng và phát hành

**Mục tiêu:** đưa các thành phần đã tích hợp đến mức có thể cài đặt, nâng cấp, vận hành và chẩn đoán theo phạm vi công bố.

**Thành phần:** toàn hệ thống; bổ sung Linux/macOS adapters cho sandbox/core/CLI, release/build/diagnostics scripts, documentation, benchmarks và CI còn lại.

**Công việc:**

1. Đối chiếu lại từng module trong kiến trúc đích và từng invariant với bằng chứng. Hoàn thiện các lifecycle branch, config profile/feature flags và error path còn thiếu; không dùng số test hoặc số thư mục thay cho coverage hành vi.
2. Chaos tests: kill runtime/worker/tool/encoder, mất kết nối provider, DB busy/disk full, artifact finalize lỗi, event subscriber chậm, lease hết hạn, shutdown đang chờ approval hoặc đang dispatch side effect.
3. Đánh giá riêng process crash, OS crash và mất điện theo durability profile được chọn. Kiểm thử reconcile cho tác động bên ngoài có kết quả chưa rõ; không tuyên bố exactly-once nếu endpoint không cung cấp cơ chế đó.
4. Security tests xuyên ranh giới principal/workspace/IPC/provider/plugin/MCP/browser/desktop; kiểm chứng worker/process isolation thực tế, secret redaction và path escape trên OS hỗ trợ.
5. Port và kiểm chứng core/CLI cùng sandbox profiles trên Linux/macOS theo ma trận phát hành. Capability không implement phải trả unsupported và không được fallback sang full-access âm thầm.
6. Performance/soak cho writer queue, event replay, nhiều session/agent, code index, model/tool runtime và recording. Đặt resource limits, quan sát memory growth, p95 latency và queue depth.
7. Backup/restore DB và artifact nhất quán; integrity scanner; migration compatibility và quy trình quay về phiên bản cũ bằng backup khi migration không đảo ngược được. Có hướng dẫn xử lý dừng nâng cấp giữa chừng.
8. Đóng gói CLI/daemon/Desktop cùng Python environment/sidecar và phụ thuộc native được khóa phiên bản; build provenance, dependency inventory/license, signing khi kênh phân phối yêu cầu.
9. Hoàn thiện `.github/workflows/` cho Rust/Python/SQLite/IPC/E2E/Windows/security/recording/release; GPU/UI tests chạy trên runner phù hợp, không gán kết quả mock thành kết quả hardware test.
10. README/WIND.md, architecture/ADR/API/security/providers/agents/skills/plugins/operations, cấu hình mẫu, runbook recovery và diagnostics export có redaction. Chạy dogfood theo dataset đã khóa rồi sửa regression.

**Đầu ra / M5:** release candidate, installers/packages, ma trận capability/OS/provider, báo cáo evaluation/performance/chaos, hướng dẫn cài đặt/nâng cấp/khôi phục và release notes.

**Cổng nghiệm thu:** toàn bộ feature trong scope phát hành có kiểm chứng; 100 invariants có test hoặc bằng chứng review phù hợp và owner; không còn lỗi nghiêm trọng về vượt quyền, mất authoritative state hoặc lặp side effect đã biết; clean install/upgrade/restore đã chạy trên máy chuẩn; các ngưỡng chất lượng và tài nguyên đã được đo.

Nếu provider/capability thuộc kiến trúc đích còn pending, phải thể hiện là chưa hoàn tất phần đó. Có thể phát hành bản giới hạn với scope rõ ràng, nhưng không gắn nhãn đã hoàn thiện toàn bộ kiến trúc.

## 18. Ma trận bao phủ thành phần

Một thành phần có thể bắt đầu sớm rồi được mở rộng ở giai đoạn sau. Các mốc dưới đây là trách nhiệm triển khai và tích hợp, không phải chỉ tạo skeleton.

| Thành phần trong kiến trúc đích | Bắt đầu | Hoàn thiện trọng tâm |
|---|---|---|
| `wind-domain`, `wind-contracts` | G01 | Hợp đồng bổ sung theo feature; kiểm chứng toàn bộ G13 |
| `wind-config`, `wind-observability`, `wind-app` | G01 | G08/G10/G13 |
| `wind-storage`, `wind-event-runtime`, `wind-command-runtime`, `wind-session-runtime`, `wind-artifacts` | G02 | G04/G07/G12/G13 |
| `wind-workspace` | G02 | Authority G04; worktree/merge G07; đa nền tảng G13 |
| `wind-agent-runtime` | G03 | Tools G04; planning G05; delegation G07; adaptive G08 |
| `wind-model-gateway`, `wind-providers`, `wind-model-catalog`, `wind-secrets` | G03 | G08/G13 |
| `wind-context-core`, `wind-instruction-runtime` | G03 | G06/G09 |
| `wind-tool-runtime`, `wind-policy`, `wind-approval`, `wind-sandbox` | G04 | G09/G11/G13 |
| `wind-ipc` | G05 | Worker G05; client/daemon transport G10 |
| `wind-code-intelligence`, `wind-memory-core` | G06 | G06/G13 |
| `wind-task-runtime`, `wind-orchestrator` | G07 | G07/G13; task/agent data models có từ G02 |
| `wind-skill-runtime`, `wind-hook-runtime`, `wind-plugin-runtime`, `wind-mcp` | G09 | G09; browser plugin G11 |
| `wind-api` | G10 | G10/G13 |
| `wind-browser-runtime`, `wind-desktop-runtime` | G11 | G11/G12/G13 |
| `wind-recording` | G12 | G12/G13 |
| `python/wind_intelligence` | G05 | Planning/review G05; context/memory G06; routing G08 |
| `python/wind_research` | G06 | G06; browser-backed research G11 |
| `python/wind_evaluation` | G05 | Bộ benchmark mở rộng qua mọi giai đoạn sau |
| `python/wind_video_intelligence` | G12 | G12/G13 |
| `python/wind_experiments` | G00 khi cần mẫu kiểm chứng | Không phụ thuộc production; kết quả phải chuyển thành module có kiểm chứng |
| `apps/cli` | G01 | Chat G03; coding G04; toàn bộ command G10 |
| `apps/daemon`, `apps/web-api`, `apps/tui`, `apps/desktop` | G10 | G10; recording UI G12; packaging G13 |
| `agents/`, `skills/`, `plugins/`, `prompts/` | G03/G04 | Agent roles G07; extension G09; automation/video G11/G12 |
| `config/`, `schemas/`, `migrations/`, `runtime/` | G01/G02 | Bổ sung cùng capability; runtime data không commit vào Git |
| `scripts/`, `tests/`, `benchmarks/`, `docs/`, `.github/` | G00/G01 | Tăng dần cùng feature; hoàn thiện G13 |

Tất cả 35 Rust crates đã có giai đoạn phụ trách. Hợp đồng task/agent ở G02 không đòi hỏi phải khởi tạo scheduler/orchestrator trước G07.

## 19. Theo dõi 100 invariants và chiến lược kiểm chứng

Bảng này phân công nhóm invariant theo số thứ tự của [tài liệu gốc](docs/14-production-invariants.md). Khi thực thi G00, tách thành từng ID để gắn test case và evidence; bảng dưới chưa phải chứng nhận đã đạt.

| Invariant ID | Nội dung chính | Giai đoạn chịu trách nhiệm |
|---|---|---|
| 1–2 | Rust authority, Python advisory | G00/G05 |
| 3–13 | Session/turn/task/agent và immutable workspace | G02/G04/G07/G10 |
| 14–19 | Policy/approval/sandbox/executor | G04/G05 |
| 20–29 | Credentials, canonical provider schema, stream commitment | G03/G08 |
| 30–40 | SQLite/filesystem, transaction, idempotency, event, snapshot | G02/G04 |
| 41–48 | Recovery độc lập Python, advisory validation | G02/G05/G06/G08 |
| 49–57 | Delegation, budget, concurrency và worktree isolation | G04/G05/G07 |
| 58–64 | Verification, audit, tool identity và approval scope | G04/G07 |
| 65–66 | Không lộ secrets trong event/log | G01/G03, kiểm tra lại G13 |
| 67–71 | MCP/plugin/browser/desktop/recording qua authority pipeline | G09/G11/G12 |
| 72–78 | Cancellation, child lifecycle, fencing và side effects | G04/G07/G13 |
| 79–85 | Context/memory/model/Python/skill/plugin/hook không tự cấp quyền | G04/G05/G06/G09 |
| 86–90 | Provider transport, domain isolation, canonical paths/symlinks | G01/G03/G04/G08 |
| 91–98 | Process ownership/cleanup, Python lifecycle và IPC | G04/G05 |
| 99–100 | Durable recovery events và Rust fallback | G02/G05/G13 |

Áp dụng bốn lớp kiểm chứng:

1. **Unit/contract:** state transitions, policy precedence, scope, idempotency, schema/version, parsers. Dùng scripted fixtures để kết quả ổn định và không tốn provider quota.
2. **Component/integration:** SQLite thật, filesystem thật, process/IPC thật, gateway bằng server fixture, worktree và API. Kiểm tra cùng operation đi qua các entrypoint khác nhau.
3. **E2E/acceptance:** task người dùng từ đầu đến cuối, provider live có budget, browser/desktop app fixture và recording trên phần cứng chuẩn.
4. **Recovery/chaos/performance:** dừng tiến trình tại điểm cụ thể, phụ thuộc bị lỗi/chậm, backpressure, lease race, disk full, soak và usage/cost regression.

Definition of Done cho mỗi giai đoạn:

- Có demo/use case chạy qua các thành phần thật của giai đoạn; capability đang mock phải được ghi rõ.
- Test liên quan pass, regression không tăng ngoài ngưỡng đã chốt; có bằng chứng lỗi và recovery quan trọng.
- Mutation có authority, idempotency, audit và cách xử lý kết quả chưa rõ phù hợp.
- Schema/config/migration/docs được cập nhật cùng feature; dependency direction không bị phá.
- Có hướng hạ cấp/tắt feature hoặc phục hồi dữ liệu khi cần; không mở quyền tự động khi gặp lỗi.
- Cổng nghiệm thu của giai đoạn và các invariant đã áp dụng được đánh dấu dựa trên evidence.

Các ngưỡng chất lượng cần khóa ở G00: dataset task, model/config, số lần chạy, success rate theo nhóm tác vụ, cost/token budget, latency và máy chuẩn. Có thể lấy mốc khởi đầu 20 task coding đại diện và mục tiêu ít nhất 80% hoàn thành đúng acceptance criteria; đây là đề xuất để hiệu chỉnh bằng baseline, không phải kết quả đo. Các kiểm tra chống vượt quyền và state corruption mang tính bắt buộc, không được bù bằng điểm chất lượng trung bình.

## 20. Ước lượng công sức và cách bố trí nhân sự

Đây là ước lượng sơ bộ có độ tin cậy thấp, phục vụ chia phạm vi. Giả định lập mới, kỹ sư có kinh nghiệm tương ứng, ưu tiên Windows, đã có máy thử và quyền truy cập provider cần thiết. Một **người-tuần** tương đương khoảng 5 ngày làm việc tập trung, bao gồm implement, review, test và tài liệu trong giai đoạn; không đồng nghĩa một tuần lịch phát hành.

| Giai đoạn | Công sức sơ bộ, người-tuần | Vai trò trọng tâm |
|---|---:|---|
| G00 | 2–3 | Kiến trúc/Rust + Windows systems |
| G01 | 1–2 | Rust + tooling/CI |
| G02 | 3–5 | Rust runtime/storage |
| G03 | 2–4 | Rust + provider integration |
| G04 | 5–8 | Rust runtime + Windows security/process |
| G05 | 3–5 | Rust IPC + Python intelligence |
| G06 | 4–7 | Code intelligence/retrieval + Python |
| G07 | 5–8 | Rust concurrency/orchestration |
| G08 | 3–5 | Provider integration + evaluation |
| G09 | 4–6 | Rust extension/runtime security |
| G10 | 5–8 | Rust API/Tauri + UI |
| G11 | 5–9 | Browser/Windows automation |
| G12 | 6–12 | Windows graphics/audio/video + Python |
| G13 | 4–7 | QA/reliability/release + OS portability |
| **Tổng nền** | **52–89** | Chưa cộng dự phòng |

MVP G00–G04 tương ứng khoảng **13–22 người-tuần** trước dự phòng. Dự trù thêm khoảng 25–35% cho rủi ro tích hợp, sandbox đa nền tảng, provider không tương thích và phần cứng recording; tổng toàn phạm vi khi đó xấp xỉ **65–120 người-tuần**. Các con số này cần ước lượng lại sau G00, M1 và mẫu kiểm chứng recording; không dùng làm cam kết ngày giao.

Với một người phát triển, theo đường phụ thuộc và hạn chế mở nhiều giai đoạn cùng lúc. Với đội khoảng 3 người, có thể phân vai Rust core; Python/context/provider; Windows/Desktop/video, luân phiên review và integration. QA là phần công việc của mọi giai đoạn, cần người phụ trách rõ ràng trước G13. Không chia tổng effort cho số người một cách máy móc vì G00–G04 có nhiều phụ thuộc nối tiếp.

Các điều kiện bên ngoài cần chuẩn bị theo mốc: credentials và budget smoke test cho provider ở G03/G08; máy Windows và quyền cài dependency ở G00; runner UI/GPU và thiết bị audio ở G11/G12; kênh phân phối/chứng thư nếu cần signing ở G13. Chưa có những điều kiện này không ngăn việc làm contract/fixture, nhưng ngăn nghiệm thu phần tích hợp thật tương ứng.

## 21. Backlog khởi động

Đây là thứ tự công việc đầu tiên khi bắt đầu triển khai. Mỗi hàng nên trở thành issue có owner và evidence; mã backlog không biểu thị công việc đã làm.

| ID | Việc cần làm | Phụ thuộc | Bằng chứng hoàn thành |
|---|---|---|---|
| G00-01 | Khóa use case M1 và danh sách capability chưa thuộc MVP | Không | Acceptance scenarios; OS/provider/máy chuẩn; định nghĩa thành công |
| G00-02 | Chốt authority và dependency ADR | G00-01 | Bảng owner cho state, scheduler, writer, gateway, worker và executor |
| G00-03 | Chốt state/command/event/IPC/schema contracts | G00-02 | Transition tables, envelope, version, idempotency và lỗi chuẩn |
| G00-04 | Kiểm chứng Windows sandbox và process cleanup | G00-01 | Chạy thật ca path escape, process tree, network/file profile và cancellation |
| G00-05 | Kiểm chứng SQLite/artifact durability | G00-03 | Crash/reopen report, event/state atomicity, artifact orphan reconciliation |
| G00-06 | Kiểm chứng worker boundary và model mediation | G00-03, G00-04 | Worker nhận/trả JSON-RPC, bị giới hạn quyền, crash không ảnh hưởng host |
| G00-07 | Thử capture/audio/encoder tối thiểu và ghi nhận giới hạn | G00-01 | Ma trận phần cứng/phụ thuộc; quyết định giữ hoặc điều chỉnh dự toán G12 |
| G00-08 | Gắn 100 invariants vào owner và test strategy | G00-02, G00-03 | Từng ID có giai đoạn, loại kiểm chứng và chỗ lưu evidence |
| G01-01 | Tạo Cargo/uv workspace và bootstrap scripts | Cổng G00 | Checkout sạch build được; lockfile và phiên bản được xác định |
| G01-02 | Domain/contracts/config/observability tối thiểu | G01-01 | Schema generation, config validation, redaction và dependency checks |
| G01-03 | Scripted fixtures, test registration và CI | G01-02 | Test được discover/chạy trong CI; không cần API key |
| G02-01 | Vertical slice create session → commit state/event → read history | Cổng G01 | CLI gọi application core; SQLite thật; restart giữ kết quả |

Nhịp thực hiện đề xuất: iteration một tuần để demo và điều chỉnh backlog. Iteration đầu tập trung G00-01/G00-02/G00-03 và khởi động G00-04; lượng việc còn lại phụ thuộc người thực hiện và kết quả kiểm chứng. Chỉ chuyển sang implementation G01 khi các quyết định chặn nền tảng đã được giải quyết. Đây là cổng kỹ thuật, không có nghĩa phải xin lại phê duyệt cho từng việc đã nằm trong phạm vi triển khai được giao.

Sau mỗi iteration, cập nhật: use case chạy được, invariant đã có evidence, rủi ro chưa giải quyết, effort còn lại và phạm vi của iteration kế tiếp. Khi thay đổi ưu tiên sản phẩm, điều chỉnh thứ tự giao diện/video nhưng giữ các phụ thuộc authority, storage, tool safety và recovery.

## 22. Các rủi ro cần theo dõi

| Rủi ro | Dấu hiệu cần chú ý | Cách xử lý trong kế hoạch |
|---|---|---|
| Phạm vi lớn làm chậm bản dùng được | Nhiều skeleton, chưa có use case hoàn chỉnh | M1 kết thúc G04; thêm module theo luồng sản phẩm |
| Python có quyền vượt thiết kế | Worker nhìn thấy key/DB/workspace có quyền ghi | Mẫu kiểm chứng G00, OS isolation và boundary test G05 |
| Side effect bị chạy lặp sau restart | Không phân biệt requested/dispatched/unknown/completed | Operation ledger G04; reconcile và fencing G07/G13 |
| SQLite writer trở thành điểm nghẽn | Queue tăng, transaction kéo dài, stream bị chậm | Transaction ngắn G02; token batching/backpressure; benchmark G13 |
| Multi-agent gây lỗi scope/budget/worktree | Child nhận quyền rộng, budget bị tiêu trùng, merge phá dữ liệu | Delegation giảm quyền, reserve budget, worktree và fencing G07 |
| Provider có semantics khác nhau | Tool-call fragment/usage/error không khớp adapter chung | Contract và live smoke cho từng adapter G08 |
| Windows automation/video phụ thuộc máy | Focus sai, driver/encoder lỗi, A/V drift | Thử sớm G00; capability matrix và kiểm chứng hardware G11/G12 |
| UI tạo nguồn trạng thái thứ hai | Client ghi DB hoặc tự tính quyết định approval/task | Command/event contracts, single runtime ownership và parity tests G10 |
| Tái sử dụng code cũ sai ranh giới | Mang theo provider call hoặc state write từ Python | Đánh giá từng phần trước khi tái sử dụng; dependency và authority gate |

Bước triển khai đầu tiên được đề xuất là **G00-01 → G00-02 → G00-03**, đồng thời chuẩn bị mẫu kiểm chứng Windows ở G00-04 nếu có người phụ trách phù hợp. Tài liệu này chỉ lập kế hoạch; các giai đoạn, test và benchmark nêu trên chưa được thực hiện trong lần lập kế hoạch này.

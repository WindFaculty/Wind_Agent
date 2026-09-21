# WindAgent — Kế hoạch hoàn thiện sản phẩm và nghiệm thu thực tế v3

Ngày lập: 21/09/2026  
Nguồn đầu vào: `Đã dán markdown (1)(20260921-161904).md`, báo cáo đối chiếu FX00–FX19 trên HEAD `ed8f01f` cộng working tree chưa commit.  
Phạm vi: Windows 11 desktop app, coding, browser/desktop automation, COURSE, FILM, scheduler, Unity, memory/skills/beta và release.  
Trạng thái tài liệu: kế hoạch triển khai; chưa phải báo cáo đã thực thi hoặc xác nhận PASS.

## 1. Mục tiêu và nguyên tắc quyết định

Hoàn thiện phần đang có thành sản phẩm chạy qua executable thật. Tái sử dụng modules, contract và test hữu ích; không khởi động một đợt viết lại kiến trúc toàn hệ thống.

Thứ tự sản phẩm: **coding đáng tin cậy → desktop coding → COURSE → FILM → hoàn thiện năng lực mở rộng → release đầy đủ**. Mỗi phase phải bàn giao một đường chạy thực tế, có lỗi được kích hoạt có chủ đích và có đầu ra kiểm chứng độc lập.

Không lấy tổng số test, tỷ lệ hoàn thành định tính hoặc số module làm tiêu chí release. Một capability chỉ được công bố hỗ trợ khi đường production của capability đó đã được nghiệm thu. Không có API key, GPU, editor hoặc interactive session thì ghi BLOCKED_EXTERNAL; không dùng fixture để đóng phần nghiệm thu này.

Thông tin hiện trạng dưới đây lấy từ báo cáo, chưa được tác giả kế hoạch kiểm tra trực tiếp trên máy Windows. Phase P00 phải xác minh lại SHA, đường dẫn crate, executable, tên test, dependency và cấu hình thực tế. Không coi các tên file/test đề xuất trong tài liệu là thứ đã tồn tại.

### Các điều kiện sản phẩm phải giữ

- Chạy local trên Windows 11; nhập API key một lần qua app, lưu bằng OS credential store; config chỉ giữ secret reference.
- Stable và beta chạy tách biệt về code, dữ liệu ghi và cấu hình; quota/budget chung được quản lý có chủ đích. Beta không tự promote stable.
- Session và task có lifecycle riêng; task terminal không bắt buộc session ACTIVE phải terminal.
- Router sở hữu retry/provider admission; runtime không tạo vòng retry chồng lên router. Giữ request-response giữa Wind và router nhưng cancellation/status phải còn phản hồi khi chờ quota.
- Profile trình duyệt Edge riêng, người dùng đăng nhập lần đầu. Không dùng profile cá nhân đang mở làm mặc định.
- Recorder tối thiểu nghiệm thu 1920×1080/60 FPS; mic/system audio tách track. Profile 2560×1600/60 FPS có gate riêng, không suy ra từ 1080p.
- Agent có thể chuẩn bị và chạy tác vụ trong beta; promotion sang stable thuộc quyết định của Khoa.
- Coding ngang Codex/Claude là mục tiêu đánh giá, không phải lời công bố trước khi có đối chứng phù hợp.

## 2. Quy ước nghiệm thu bắt buộc cho mọi phase

### 2.1. “Test thật” nghĩa là gì?

| Loại test | Vai trò | Có đóng gate sản phẩm không? |
|---|---|---|
| Unit/contract với fixture | Kiểm logic, parser, state machine, edge case nhanh | Không, nếu đứng một mình |
| Process E2E với provider giả có kiểm soát | Dùng host/process/IPC/DB/tool thật để kích hoạt lỗi chính xác | Đóng phần fault recovery, không chứng minh model live |
| Native E2E | Dùng Windows, Edge, VS Code, WGC/WASAPI, Blender/Unreal/Unity thật | Đóng phần native tương ứng |
| Live E2E | Gọi provider/service thật với credential và budget được cấp | Đóng phần live tương ứng |
| Product acceptance | Người dùng bắt đầu từ app đóng gói và nhận deliverable thật | Đóng workflow sản phẩm |

Fault injection được phép thay phản hồi bên ngoài để ép 429, mất ACK hoặc disk error. Process, persistence, dispatch, cancellation và recovery đang nghiệm thu vẫn phải là đường production. Không gọi trực tiếp một hàm trong thư viện rồi mô tả là đã đi qua executable/IPC.

Test thành công và test lỗi phải có oracle. Ví dụ: file có nội dung đúng, test dự án exit 0, process con đã thoát, video chứa đúng màn hình, editor mở lại project đúng revision. Log tự ghi SUCCESS không phải oracle đủ mạnh.

### 2.2. Quy trình đóng phase

1. Kiểm tra gate đầu vào và candidate base của phase trước.
2. Viết rõ acceptance ID, expected result và oracle trước khi sửa code.
3. Triển khai production path cùng failure handling; chạy targeted tests khi phát triển.
4. Build executable từ candidate commit sạch. Evidence nằm ngoài tracked source hoặc được publish ở commit riêng.
5. Chạy toàn bộ acceptance bắt buộc của phase, regression bị ảnh hưởng và smoke của các sản phẩm đã bàn giao.
6. Khi lỗi: lập defect → xác định nguyên nhân → sửa → tạo candidate mới → chạy lại test lỗi và vùng ảnh hưởng. Gate phải đánh giá candidate cuối, không ghép PASS từ nhiều SHA không tương thích.
7. Xuất verdict, evidence và handover. Chỉ đóng phase khi mọi acceptance bắt buộc đạt.

Cho phép ghi PASS ở nhóm con, nhưng phase vẫn BLOCKED khi còn acceptance bắt buộc chưa chạy. Có thể làm phần độc lập của phase sau; không được tuyên bố đã đóng chuỗi sản phẩm phụ thuộc phase đang blocked.

Không tự sửa expected result để hợp thức hóa lỗi. Nếu requirement cần đổi, ghi quyết định thay đổi, lý do và tác động; giữ nguyên kết quả fail trước đó. Không bỏ test đỏ khỏi suite để công bố sạch.

### 2.3. Evidence chuẩn

Đề xuất thư mục mới trong repository:

```text
artifacts/product-completion/Pxx/<run-id>/
  manifest.json
  acceptance-results.json
  commands.jsonl
  defects.md
  report.md
  logs/
  outputs/
```

Manifest bắt buộc: phase, run ID, source base SHA, candidate SHA, dirty state, executable hashes, build profile/features, OS/toolchain, versions của external tools, backend thật/fixture, config revision, test IDs, start/end UTC, exit code, timeout/cancel status, artifact hashes, verdict và lý do blocked. Với provider thêm endpoint identity đã redact, model ID, request/attempt IDs, usage và cost status; không lưu key/token/cookie.

Evidence cũ giữ nguồn và SHA, chỉ lập index tham chiếu; không đổi nhãn thành evidence mới. Nếu cần tương thích quy ước FX cũ, tạo mapping từ FX-ID tới evidence phase mới, không nhân bản báo cáo hoặc giả lập lần chạy.

Verdict: `PASS`, `FAIL`, `BLOCKED_EXTERNAL`, `NOT_RUN`. Thuộc tính test ghi riêng `CONTRACT`, `PROCESS`, `NATIVE`, `LIVE`, `PRODUCT`. Một phase có yêu cầu LIVE mà chỉ CONTRACT PASS thì không được phase PASS.

### 2.4. Chính sách regression và thời gian chạy

- Mỗi phase: build production, affected regression, acceptance riêng và smoke workflow đã hỗ trợ.
- Full workspace regression bắt buộc tại P00 sau sửa baseline, P03, P04, P09, P11 và P14; chạy thêm nếu thay đổi xuyên nhiều crate có rủi ro cụ thể.
- Theo dõi riêng restore/download, compile, test execution và teardown. Không coi compile lâu là test timeout.
- Runner phải chạy nền, ghi stdout/stderr, PID, stage, heartbeat và exit code; cho phép polling mà không giết suite vì một lượt gọi tool hết thời gian.
- Chọn deadline theo loại test ở P00 và lưu cấu hình: test đơn, E2E, live provider, editor, soak khác nhau. Deadline hết thì thu diagnostics rồi terminate process tree; không tăng vô hạn.
- Liệt kê tất cả test ignored cùng điều kiện chạy. Live test được chạy riêng khi đủ điều kiện; không tính ignored là pass.

## 3. Lộ trình tổng thể và bao phủ FX

| Phase | Sản phẩm bàn giao | FX liên quan | Phụ thuộc chính |
|---|---|---|---|
| P00 | Baseline sạch, runner và evidence đáng tin | FX00, FX18 | Báo cáo hiện trạng |
| P01 | Durable execution/cancel/recovery | FX01 | P00 |
| P02 | Provider live, credential, quota và budget durable | FX02 | P01 |
| P03 | Production integration dispatch và receipts durable | FX03 | P01–P02 |
| P04 | Desktop coding alpha dùng được | FX04, phần FX19 | P01–P03 |
| P05 | VS Code extension và desktop input thật | FX05–FX06 | P03–P04 |
| P06 | Edge backend/profile thật | FX07 | P03–P05 |
| P07 | WGC video và recorder độc lập | FX08 | P03–P05 |
| P08 | WASAPI, recovery, soak và profile recording | FX09 | P07 |
| P09 | COURSE-01 end-to-end | FX10 | P04–P08 |
| P10 | Asset → Blender → Unreal render thật | FX12–FX14 | P03–P04; thực hiện sau P09 theo ưu tiên |
| P11 | FILM-01 end-to-end | FX15 | P10 |
| P12 | Scheduler, resources và resume dài | FX11 | P09, P11 |
| P13 | Unity, memory/skills, beta evolution | FX16–FX17 | P03, P12 |
| P14 | Coding evaluation, release và acceptance cuối | FX18–FX19 | Các phase bắt buộc phía trước |

Thực hiện theo thứ tự bảng để hạn chế đổi ngữ cảnh. Các dependency bảo vệ tài nguyên cơ bản như project/desktop/GPU lease phải đưa vào phase đầu tiên cần chúng, không đợi P12 mới bổ sung. P12 hoàn thiện scheduling tổng thể.

Không ấn định ngày hoàn thành trước P00: báo cáo còn thiếu dữ liệu về effort native backend. Sau P00, ước lượng từng phase theo task đã xác minh; sau mỗi gate cập nhật forecast. Thiếu credential/license là dependency cần chuẩn bị sớm, không phải thời gian coding.

## 4. P00 — Khóa baseline, bảo toàn tiến độ và làm sạch regression

**Mục tiêu:** mọi kết quả tiếp theo truy được về source và binary cụ thể; không mất 38 file sửa/untracked được báo cáo.

### Công việc theo thứ tự

1. Kiểm tra repository thực, AGENTS.md, HEAD/branch/worktrees và trạng thái working tree. Không reset/clean.
2. Lập danh sách tracked diff/untracked; sao lưu nội dung trước thao tác Git. Kiểm secrets, generated files và migration chưa commit.
3. Tạo/chuẩn bị integration branch từ base chứa đúng công việc; không tùy tiện chuyển sang nhánh còn ở eea879a rồi bỏ sót thay đổi mới. Commit các nhóm thay đổi có thể review; ghi manifest bảo toàn.
4. Kiểm `0007_control_execution.sql` theo báo cáo: migration registration, fresh DB, upgrade DB cũ và compatibility. Tên/version phải xác minh trước.
5. Lập matrix: capability → entrypoint → adapter → persistence → test → bằng chứng → thiếu gì. Xác định integration nào thật sự reachable từ production.
6. Hoàn thiện runner theo mục 2.4. Build production và chạy full suite không loại trừ test `e2e_06`.
7. Điều tra lỗi baseline: product bug thì sửa; test sai thì sửa test có giải thích; môi trường thiếu thì ghi blocked và tạo đường tái chạy. Chưa có verdict đầy đủ thì chưa đóng P00.
8. Hạ các công bố readiness vượt bằng chứng; lưu WP↔FX↔P mapping.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P00-A01 | Checkout candidate sang worktree sạch; build locked production | Exit 0, SHA/binary hash rõ, không phụ thuộc file untracked ở cây gốc |
| P00-A02 | Chạy full workspace suite qua runner nền | Có verdict cuối và counts; không che failure; ignored được giải thích |
| P00-A03 | Chạy test process cancel đang bị loại trừ trên Windows | Process con thật dừng theo contract; test kết thúc, không orphan |
| P00-A04 | Upgrade bản sao DB cũ và khởi động host; fresh DB riêng | Dữ liệu cũ còn, schema đúng, host đọc/ghi được |
| P00-A05 | Test runner timeout trên process thử nghiệm bị treo | Thu log/PID, báo TIMEOUT, cleanup process tree; không nhầm PASS |

**Đầu ra:** baseline commit, environment manifest, runner, baseline verdict, capability matrix. Không yêu cầu đóng native/live của mọi FX tại đây; các gate đó thuộc phase tương ứng.

## 5. P01 — Durable execution và lifecycle đúng khi crash/cancel

**Mục tiêu:** coding task qua control client → named pipe → host → tool pipeline → verifier → durable delivery hoạt động và phục hồi đúng.

### Công việc theo thứ tự

1. Đối chiếu phần FX01 đã có; giữ acceptance/idempotency/execution read path đạt yêu cầu.
2. Tách rõ session/task/execution/delivery; define terminal transitions, cancel acknowledgement và effect-stop state.
3. Persist acceptance trước ACK; transactional enqueue/outbox hoặc cơ chế hiện có bảo đảm không accepted rồi mất task.
4. Thêm failpoints chỉ bật trong test harness; production mặc định không nhận điều khiển failpoint.
5. Hoàn thiện lease heartbeat, generation fencing và stale worker commit rejection.
6. Reconcile tool effect bằng operation ID/receipt/postcondition; không hứa exactly-once với external system không hỗ trợ.
7. Quy định cancel-vs-complete bằng durable transition; không có hai terminal result mâu thuẫn.
8. Snapshot/event tail có cursor/generation; reconnect không mất trạng thái hoặc phát duplicate effect.

### Nghiệm thu thật

| ID | Thao tác trên host process thật | Kết quả/oracle |
|---|---|---|
| P01-A01 | Submit goal sửa project nhỏ; tool ghi code, verifier chạy process | File thay đổi đúng, verifier thật pass, delivery đọc lại từ DB |
| P01-A02 | Hai client submit cùng key/payload; sau đó cùng key khác payload | Một execution/effect; request khác payload bị conflict |
| P01-A03 | Kill trước acceptance commit rồi khởi động lại | Không có phantom accepted task; retry an toàn |
| P01-A04 | Kill sau commit trước ACK; client retry | Trả execution cũ; không tạo task thứ hai |
| P01-A05 | Kill sau external effect trước receipt | Reconcile nhận effect đã có hoặc NEEDS_ATTENTION; không blind replay |
| P01-A06 | Kill sau verifier trước terminal persist | Xác minh lại theo policy; không báo completed thiếu evidence; verifier có side effect không tự chạy lại mù |
| P01-A07 | Worker mất lease, worker mới tiếp quản, worker cũ trả kết quả | Stale generation bị từ chối; không ghi đè kết quả mới |
| P01-A08 | Ép cancel và completion cạnh tranh tại barrier | Một terminal result nhất quán; cancel ACK không bị dùng thay bằng chứng process đã dừng |
| P01-A09 | Task dài ở client A, health/cancel ở B; reconnect C | Control vẫn đáp ứng; snapshot/tail khớp durable state |
| P01-A10 | Verifier exit nonzero | FAILED với nguyên nhân và log; session vẫn theo lifecycle riêng |

**Gate:** tất cả cửa sổ crash có kết quả xác định; không task accepted bị mất, false success, duplicate effect đã biết hoặc process orphan. Live model acceptance nằm ở P02; P01 được dùng provider test để kích hoạt lỗi có tính quyết định.

## 6. P02 — Provider live, credential và ngân sách bền vững

**Mục tiêu:** dùng được model live qua production host; restart không mất key, reservation hoặc làm ngân sách quay về 0.

### Công việc theo thứ tự

1. Xác minh endpoint/model IDs/capabilities bằng cấu hình được cấp và live probes. Các tên trong báo cáo là mục tiêu cần kiểm, không mặc nhiên còn được provider cung cấp.
2. Chốt một model chính và một dự phòng để mở coding path. Lập matrix riêng cho bốn model mục tiêu được báo cáo; model unavailable phải có evidence, không gán PASS.
3. Sửa parser stream: content/reasoning/tool delta riêng; tool arguments phân mảnh, nhiều tool call, finish reason, cancelled stream và replay hợp lệ.
4. Empty completion có taxonomy; retry hữu hạn thuộc router, không ghép reasoning thành answer để che lỗi.
5. Persist budget reserve/settle/unknown; unique attempt IDs; crash settlement idempotent. Stable/beta dùng một authority cho cap chung, không hai ledger độc lập đều cho tiêu hết cap.
6. Quota scope xác định theo provider/account/project/key. Hai key cùng Google project không tự tạo hai quota; provider khác chỉ coi độc lập khi cấu hình/evidence xác nhận.
7. Giữ health/cancel responsive khi synchronous request chờ quota; bounded queue, backoff, Retry-After, fairness và deadline.
8. Pin effective policy revision của request; config reload áp dụng rõ cho request mới. Không để config đổi giữa chừng làm sai audit/cost.
9. Nối OS credential store vào production; startup resolve ref; diagnostics redact. Implement Google wire path nếu nằm trong supported scope; nếu chưa, giữ unavailable và chưa đóng phần Google.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P02-A01 | Host gọi model live, sửa bug trong repo nhỏ, chạy tests | Patch có thay đổi thực, independent test pass, model/endpoint/attempt evidence đủ |
| P02-A02 | Lưu credential qua production service, restart host, chạy task live nữa | Không nhập lại key; không key plaintext trong config/log |
| P02-A03 | Replay captured stream đã redact qua adapter thật, gồm reasoning_content/tool fragments | Tool JSON đúng; không nhầm reasoning thành answer; cancelled phát terminal event đúng |
| P02-A04 | Host/router qua fault server trả 429 rồi 200; cancel khi đang chờ | Retry theo policy; cancel kết thúc chờ; không retry storm |
| P02-A05 | 401/403/400 và empty completion có kiểm soát | Không loop vô hạn; lỗi được phân loại, task không completed giả |
| P02-A06 | Kill sau reserve, sau dispatch và giữa settlement; restart | Không cấp vượt cap; settled attempt không cộng đôi; usage unknown giữ trạng thái chưa xác định |
| P02-A07 | Stable/beta cùng reserve sát cap | Tổng reservation/spend tuân cap chung; không race overspend phía local admission |
| P02-A08 | Hai key cùng quota scope; reload config khi request cũ chạy | Limiter chung đúng scope; request cũ/new có revision đúng |
| P02-A09 | Live probes cho từng model/capability định hỗ trợ, kể cả ảnh thật nếu quảng cáo vision | Báo supported/unsupported/unknown bằng evidence; model catalog không suy diễn |

**Gate:** A01–A08 pass; A09 đạt cho supported matrix đã chốt. Thay đổi model mục tiêu phải ghi scope decision, không âm thầm bỏ gate. Giá/usage chưa biết được báo UNKNOWN; không cam kết chi phí chính xác nếu provider không trả dữ liệu.

## 7. P03 — Production integration dispatch và durable receipt

**Mục tiêu:** capability được host production gọi thật, không chỉ tồn tại trong dev-dependencies/test.

### Công việc theo thứ tự

1. Lập call graph từ tool schema → dispatcher → adapter/process → receipt. Đăng ký ở composition root phù hợp; không chuyển hàng loạt dependency mà không có call site.
2. Capability discovery theo installed/configured/healthy; adapter fixture chỉ trong test build, production thiếu backend phải unavailable.
3. Bind GateStore/operation records vào persistent store hiện có với migration/versioning. Không để MemoryGateStore là mặc định production.
4. Hoàn thiện framed RPC: size cap, correlation IDs, schema/version, timeout, stderr redaction, bounded queue.
5. Persist intent trước effect, receipt sau effect; startup reconcile theo owner/generation.
6. Launcher verify digest, handshake, watchdog, cancellation và process-tree cleanup.
7. Thống nhất lease acquire order cho project/profile/desktop; GPU lease thêm trước render/capture cạnh tranh.
8. Dùng Blender native có sẵn làm đường tích hợp đầu tiên: inspect/import/export đơn giản qua host thật.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P03-A01 | Production host dispatch Blender import/export | Process Blender thật, file output mở/kiểm được, operation và receipt durable |
| P03-A02 | Kill integration sau effect trước receipt; restart host | Reconcile đúng output/hash; không thực hiện lại effect không rõ |
| P03-A03 | Plugin sai digest/protocol, response oversize/malformed | Bị reject rõ; host vẫn healthy, bộ nhớ bounded |
| P03-A04 | Child process treo/spawn grandchild; cancel/timeout | Process tree được cleanup; receipt không ghi success |
| P03-A05 | Hai task cùng ghi project; stale owner quay lại | Một writer; lease/generation ngăn ghi chồng |
| P03-A06 | Gỡ executable integration trên profile test | Capability unavailable và tool call fail rõ, không fallback fixture |

**Gate:** production binary từ clean build thực hiện A01–A06; full regression có verdict sạch cho phạm vi bắt buộc. Artifact inventory thể hiện executable nào thực thi từng operation.

## 8. P04 — Desktop coding alpha

**Mục tiêu:** Khoa dùng app từ shortcut để giao coding task và xem kết quả đã verify.

### Công việc theo thứ tự

1. Dùng hướng desktop shell đã chọn của dự án; nếu chưa có, chốt ADR cho Tauri/Rust theo định hướng hiện tại. UI tái sử dụng view models; không đặt DB/scheduler/API key vào renderer.
2. Đóng gói UI + host/router lifecycle; không yêu cầu người dùng chạy Cargo hoặc terminal quản trị.
3. Onboarding: workspace, credential, model profile, budget, dependency probe; phân biệt Empty/Offline/Error/Ready.
4. Màn hình mission/runs: goal, task tree, real events, quota wait, verifier, diff và artifact.
5. Pause/resume/cancel/emergency stop theo capability hỗ trợ; chưa hỗ trợ thì disable và giải thích, không nút giả.
6. Snapshot + cursor reconnect; UI đóng/crash không làm mất host task; đổi generation phải resnapshot.
7. Effective settings revision, stable/beta badge, build digest và diagnostic export.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P04-A01 | Mở app bundle từ shortcut, onboarding, nhập key | GUI thật, key persisted qua OS store, dependency status đúng |
| P04-A02 | Giao bug fix live từ app, xem diff/tests/output | File trên disk đúng diff; verifier thật; UI khớp DB |
| P04-A03 | Đóng/kill renderer khi task đang chạy rồi mở lại | Task tiếp tục theo policy, không submit trùng, kết quả hiện lại |
| P04-A04 | Host restart khi app đang mở | UI reconnect/resnapshot, không giữ progress giả |
| P04-A05 | Task đang chờ quota; cancel từ UI | Lý do chờ rõ, request dừng đúng, controls không treo |
| P04-A06 | Offline/invalid credential/verifier failure | UI phân biệt lỗi, không báo completed; diagnostic không lộ secret |

**Gate:** A01–A06 pass và full regression. Nhãn cho phép: `DESKTOP_CODING_ALPHA`; chưa tuyên bố COURSE/FILM hoặc coding parity.

## 9. P05 — VS Code extension và quyền sở hữu desktop input

**Mục tiêu:** mở, trình diễn, sửa và chạy code trong VS Code thật; desktop input có một owner và user takeover thực tế.

### Công việc theo thứ tự

1. Tạo VS Code extension package cài được, handshake có version/session/workspace identity và auth local phù hợp.
2. Hỗ trợ open/reveal/edit/run theo allowlist; structured result gắn document version. Không overwrite unsaved buffer khi version conflict.
3. Presentation actions có dwell/marker/checkpoint; trạng thái phản ánh file/terminal thực.
4. Windows UIA backend tối thiểu: enumerate/attach/observe/invoke/value/focus; target identity gồm PID/start/generation, không chỉ HWND.
5. Một desktop writer lease; user takeover và emergency hotkey cắt input đang xếp hàng. Ghi nhận latency thực tế, chốt mục tiêu trước test.
6. Check locked session, stale window, DPI/resize, elevated target và secure desktop; park/block rõ, không tự nâng quyền.
7. Postcondition đọc lại UI/document/output; hành động “đã gửi click” không đồng nghĩa thành công.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P05-A01 | App yêu cầu VS Code mở file, reveal dòng, sửa và chạy test | Extension cài thật; editor text/disk và test output đúng |
| P05-A02 | Người dùng sửa unsaved buffer trước agent edit | Conflict rõ, không mất nội dung người dùng |
| P05-A03 | Restart VS Code/extension giữa operation | Generation mới, reconcile, không replay command không rõ effect |
| P05-A04 | UIA thao tác app thử nghiệm thật; đóng/mở window và đổi DPI | Target stale bị reject; postcondition đúng window hiện tại |
| P05-A05 | Hai task cùng muốn keyboard; user takeover/emergency pause | Một writer; không input tiếp sau stop boundary đã xác nhận |
| P05-A06 | Lock Windows hoặc gặp target không đủ quyền | WAITING_INTERACTIVE_SESSION/BLOCKED; không gửi input sai cửa sổ |

**Gate:** đủ A01–A06 trên Windows thật. Evidence gồm extension version, PID/generation, document revision và video minh họa ngắn đã tránh secrets.

## 10. P06 — Edge backend và profile bền vững

**Mục tiêu:** browser automation thật qua production host, không FixtureBrowser.

### Công việc theo thứ tự

1. Implement Edge launch/attach qua backend CDP/Playwright được dự án chọn, pin tương thích thực tế.
2. Dedicated profile, single owner; kiểm process identity, startup/reconnect, không chiếm profile đang dùng khác.
3. Structured observe/navigation/click/fill/download; explicit timeout, postcondition và trạng thái login.
4. Lưu browser session metadata cần thiết, không export cookie hoặc mật khẩu vào log.
5. Download receipt kiểm file thực, hash, size, path safety; interrupted download không completed.
6. Lần đầu người dùng đăng nhập account riêng; expired login → NEEDS_LOGIN, không tự vượt challenge.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P06-A01 | App điều khiển Edge thật mở trang test local, điền form, submit | DOM/server nhận đúng dữ liệu, URL/state postcondition đúng |
| P06-A02 | Download file từ server test qua Edge | File hoàn chỉnh, hash bằng nguồn; receipt durable |
| P06-A03 | Restart host/browser rồi dùng profile cũ | Profile/session theo policy vẫn dùng được; không tạo owner thứ hai |
| P06-A04 | Hai browser jobs cùng profile; profile ngoài đang bị khóa | Serialize hoặc blocked rõ, không profile corruption |
| P06-A05 | Ngắt download, crash browser, đổi target tab | Không false success; resume/retry theo idempotency policy |
| P06-A06 | Người dùng login lần đầu vào account dành riêng; mở lại app | Chứng minh flow login thật, không thu credential; expiry được hiển thị rõ |

**Gate:** native flow pass; login live cần người dùng tham gia nếu dịch vụ yêu cầu. Thiếu bước login không được thay bằng cookie fixture để đóng A06.

## 11. P07 — WGC video thật và recorder process độc lập

**Mục tiêu:** quay đúng màn hình/window thật 1080p60 bằng pipeline production.

### Công việc theo thứ tự

1. Implement WGC target discovery/selection; bind identity, dimensions, pixel format, permission và resize/minimize/closed policy.
2. Frame source monotonic timestamps, bounded queue, drop/duplicate/freeze counters. Không `testsrc2` trong production capture.
3. Nối WGC frames vào encoder/muxer có sẵn; probe hardware encoder thực, fallback có status. Chốt scaling/letterbox/crop, không stretch 16:10 thành 16:9.
4. Recorder chạy process riêng; start/status/pause/stop/marker IPC typed, idempotency và generation.
5. Supervisor có đường stop recorder độc lập host; UI preview nhẹ không sở hữu lifetime recording.
6. Finalize segment, artifact registration, ffprobe/decode, export/remux; malformed tail không verified.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P07-A01 | Từ app chọn monitor/window có frame counter chuyển động, quay 60 giây | Video decoded chứa đúng nguồn/counter; 1920×1080, target 60 FPS; không chỉ kiểm metadata |
| P07-A02 | Quay VS Code thật khi cuộn và chạy terminal | Nội dung đọc được, đúng target, không nguồn tổng hợp |
| P07-A03 | Resize/minimize/close target giữa recording | Hành vi đúng policy, có status; không âm thầm quay cửa sổ khác |
| P07-A04 | Kill GUI rồi kill host trong khi recorder chạy | Recorder theo policy tiếp tục; supervisor status/stop vẫn hoạt động |
| P07-A05 | Gửi start/stop trùng request và restart controller | Không double recorder; output/receipt nhất quán |
| P07-A06 | Encoder unavailable hoặc process encoder lỗi | Error/fallback rõ, không báo NVENC nếu thực tế software encoder |

**Gate:** output thật được mở xem và decode độc lập; evidence ghi WGC source và encoder sử dụng. P07 chỉ chứng minh video ngắn; chưa công bố audio hoặc quay dài.

## 12. P08 — WASAPI, segment recovery và soak

**Mục tiêu:** recording dài ổn định, hai audio track thật, crash không phá các đoạn đã finalize.

### Công việc theo thứ tự

1. WASAPI mic + system loopback có device identity/grant, track riêng; không dùng sine source thay microphone.
2. Timestamp/clock alignment, resampling nếu cần, pause/resume policy thống nhất A/V.
3. Device loss surfaced; không tự chuyển sang microphone khác khi chưa có policy rõ.
4. Segment khoảng 5 giây với keyframe boundary; manifest/file/DB reconcile và atomic publish. Tail partial giữ unverified.
5. Disk reserve theo profile/bitrate và thời lượng; runtime enforce, không chỉ helper test.
6. Recorder watchdog/direct stop/generation; tách host loss, recorder crash, forced kill và power-loss risk.
7. Chạy soak tăng dần 5 → 30 → 120 phút trên máy Khoa; build code nhẹ cùng recording theo workload đã ghi.
8. Profile 2560×1600/60 có soak riêng nếu muốn công bố hỗ trợ; giữ aspect ratio.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P08-A01 | Nói vào mic và phát system audio trong recording | Hai track nghe riêng được, đúng thiết bị, không silent giả |
| P08-A02 | Flash/click đồng bộ đầu/giữa/cuối, pause/resume nhiều lần | Đo A/V drift tối đa ≤80 ms theo oracle độc lập |
| P08-A03 | Rút/mất device mic trên thiết bị test hoặc vô hiệu hóa endpoint | Status đúng, system track theo policy; không tự dùng mic khác |
| P08-A04 | Kill recorder thật khi segment đang ghi; khởi động lại | Segment finalized decode được; tail không false verified; mất media ≤5 giây theo phép đo |
| P08-A05 | Hết dung lượng trên volume test có giới hạn hoặc fault ở file I/O production | Dừng/park đúng, không hỏng file đã verified; không làm đầy ổ hệ thống |
| P08-A06 | Soak 1080p60 5, 30, 120 phút | Drop ≤0,5%, freeze ≤250 ms trên nguồn chuyển động, drift ≤80 ms; memory bounded |
| P08-A07 | Soak 1600p60 riêng với nguồn 16:10 | Cùng bảng metric, đúng aspect; không suy PASS từ profile khác |
| P08-A08 | Cancel automation trong khi recording; sau đó Stop recorder | Hai control khác nhau, hành vi đúng UI/contract |

**Ngưỡng:** drop/freeze/drift/crash loss lấy từ báo cáo kế hoạch trước và dùng làm acceptance mục tiêu. Counter phải có định nghĩa: frames nhận/mã hóa/drop, gaps timestamps, duplicate/freeze trên nguồn có chuyển động. Metadata 60 FPS không đủ chứng minh frame delivery. RAM limit phải chốt trước soak theo budget và resolution, không chỉnh sau khi xem kết quả.

**Gate:** A01–A06 và A08 bắt buộc cho 1080p60 dài; A07 bắt buộc để đóng profile 1600p60. Power-loss không đồng nghĩa kill process: chưa có test power interruption an toàn thì ghi NOT_TESTED và không quảng cáo bảo đảm power-loss.

## 13. P09 — COURSE-01: bài giảng thật 10–15 phút

**Mục tiêu:** từ episode trong app tới bài giảng có video, code, script và evidence.

### Công việc theo thứ tự

1. Nối course module vào host/control/UI; version Episode/Chapter/Step/Take, script và code checkpoint.
2. Prepare trên worktree cô lập, chạy acceptance code; người dùng duyệt outline trước recording.
3. Rehearse qua VS Code extension thật; readability/dwell/terminal output; thể hiện rõ prepared code.
4. Record chapter qua recorder production; markers và take IDs; chờ model có indicator, không gửi toàn bộ 60 FPS lên vision.
5. Khi cần vision, dùng ảnh theo sự kiện với image budget, structured state trước; thiếu vision capability phải xử lý rõ.
6. Rewrite chỉ phần chưa quay hoặc tạo revision mới; retake không overwrite take cũ.
7. Assemble selected takes; export MP4 + chapters + script + code bundle + verification report.

### Nghiệm thu thật

| ID | Kịch bản | Kết quả/oracle |
|---|---|---|
| P09-A01 | Tạo bài “xây agent loop tối giản” hoặc chủ đề Khoa chọn; prepare/rehearse | Code checkpoint chạy tests; VS Code trình diễn đúng script |
| P09-A02 | Quay 10–15 phút với code/terminal thật và mic/system audio | Video đúng nội dung, đọc được, metrics recording đạt |
| P09-A03 | Một lỗi demo có chủ đích → test fail → sửa → test pass | Expected failure được ghi riêng; không coi mọi nonzero là lỗi sản phẩm |
| P09-A04 | Pause automation, sửa phần chưa quay, retake một chapter | Take cũ giữ nguyên hash; revision/take mới và timeline đúng |
| P09-A05 | Restart app/host giữa các chapter rồi tiếp tục | Checkpoint còn, không quay lại chapter đã chọn ngoài ý muốn |
| P09-A06 | Xóa/di chuyển một take trên bản copy project test rồi export | Báo missing artifact, không xuất master thiếu nội dung mà vẫn success |
| P09-A07 | Export và mở trên player/process độc lập | MP4 decode toàn bộ, audio/chapter đúng; code bundle tái chạy tests |

**Gate:** Khoa xem bài hoàn chỉnh và duyệt tính dùng được; báo cáo tách technical PASS và human approval. Full regression, cost kể cả retry/failure; UNKNOWN nếu provider thiếu usage. Nhãn: `COURSE_PERSONAL_BETA` sau khi các phần bắt buộc pass.

## 14. P10 — Asset, Blender và Unreal native production

**Mục tiêu:** chứng minh đường asset → chỉnh scene → pixel render thật trước khi ghép FILM.

### Công việc theo thứ tự

1. Chuẩn bị asset local chuẩn để tách lỗi importer/render khỏi lỗi Meshy; pin asset hash và expected scene properties.
2. Nối Blender operations hiện có vào app/host: import, normalize, material/light/animation theo supported operations, save, reopen và export.
3. Interchange matrix xác định static/skeletal/material/animation/simulation nào portable, cần bake hay unsupported. Không chỉ kiểm magic bytes của file export.
4. Unreal bridge thật: project/template/plugins/RHI/version pin, launch/attach, editor-thread execution, save/reopen và identity/generation.
5. Tạo sequence/camera/cuts/frame range/preset; gọi native render theo cấu hình thực sự tạo pixel. Không coi command string hoặc discovery version là render success; xác minh lại `-nullrhi` trong báo cáo trước khi dùng.
6. Smoke 10 frame thật rồi shot 10 giây; independent checks + visual inspection, camera/material/texture đúng.
7. GPU-heavy admission một slot ban đầu; không mặc định render và recording đồng thời đạt trên GPU 8 GB. Chỉ bật cùng lúc sau phép đo riêng.
8. Nối Meshy credential/budget/create/poll/download/manifest production. Persist intent/external ID; submit mất response → reconcile/NEEDS_ATTENTION, không blind duplicate paid job.
9. Chạy một asset Meshy live qua cùng Blender→Unreal path; cache reuse và revision rõ.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P10-A01 | App gọi host để import/chỉnh/save Blender rồi reopen process mới | Scene fingerprint/texture/transform đúng, original bất biến |
| P10-A02 | Export asset local, import Unreal, save/reopen project thật | Scene không mất material/camera/asset refs, importer được chứng minh |
| P10-A03 | Render 10 frame rồi shot 10 giây bằng Unreal thật | Frames đúng count/order/dimensions; thấy nội dung scene/camera đúng; không fixture PNG |
| P10-A04 | Kill editor/render giữa job, restart/resume | Không import lại asset đã commit; frames/checkpoint reconcile, warm-up theo scene |
| P10-A05 | Hai jobs ghi project/render cạnh tranh | Project writer và GPU admission đúng, không corrupt project |
| P10-A06 | Tạo một asset Meshy live trong credit cap, download và đi hết pipeline | External ID/credit evidence/asset provenance, Blender/Unreal output thật |
| P10-A07 | Timeout submit qua proxy fault, restart; reuse task/asset đã có | Không tạo paid task trùng; reconcile hoặc cần người xử lý rõ |
| P10-A08 | Texture thiếu/effect unsupported trên project test | Validation fail/block, không render thành công giả |

**Gate:** A01–A08 pass cho supported scope. Thiếu Meshy key/credit thì phần local/native có thể PASS nhưng P10 end-to-end vẫn BLOCKED_EXTERNAL. Không đổi mục tiêu “asset live” thành fixture để đóng phase.

## 15. P11 — FILM-01: phim 30–60 giây có project chỉnh sửa được

**Mục tiêu:** brief → shots → assets → Blender → Unreal → master và source project.

### Công việc theo thứ tự

1. Tạo film module nhỏ dùng executor/checkpoint hiện có; không xây workflow framework thứ hai.
2. Version brief/storyboard/shot list/style/asset IDs; người dùng duyệt brief và shot list.
3. Workflow dependencies và resource locks; asset jobs độc lập có thể chạy khi budget cho phép, cùng project writer phải serialize.
4. Persist checkpoint/provenance mỗi bước; dirty propagation tính affected shots từ asset/shot revisions.
5. Verify kỹ thuật từ scene metadata + output frames; vision chỉ bổ trợ, không là oracle duy nhất.
6. Export frame sequences/master/preview + .blend + Unreal project + assets/presets/manifests + reproduction instructions.
7. Creative rubric: đúng brief, continuity, framing, lighting, motion; lưu nhận xét Khoa và revision cần sửa.

### Nghiệm thu thật

| ID | Kịch bản | Kết quả/oracle |
|---|---|---|
| P11-A01 | Từ app tạo phim 30–60 giây, tối thiểu 3 shots, một asset Meshy live | Native render toàn bộ; asset dùng thật trong scene, không chỉ kèm file |
| P11-A02 | Restart host giữa workflow | Tiếp tục đúng checkpoint, không duplicate paid asset hoặc dựng lại bước sạch |
| P11-A03 | Sửa camera/lighting ở một shot | Chỉ shot bị ảnh hưởng render lại; hash/mtime clip sạch và execution log chứng minh |
| P11-A04 | Thay asset dùng chung hai shots | Hai shots liên quan invalidated; shot không liên quan được giữ |
| P11-A05 | Open exported .blend/.uproject và render lại đoạn đại diện | Project mở được, refs đầy đủ, không phụ thuộc path tạm không bàn giao |
| P11-A06 | Decode master và review đại diện từng shot | Technical checks pass; Khoa duyệt creative rubric riêng |

**Gate:** full regression và A01–A06. Nhãn: `FILM_PERSONAL_BETA`; chưa có creative approval thì technical pass không tự biến thành phim hoàn tất.

## 16. P12 — Scheduler, resource admission và resume dài

**Mục tiêu:** lịch thật từ app, chạy đúng occurrence qua restart/sleep; không tranh desktop/project/GPU.

### Công việc theo thứ tự

1. Nối schedule module vào production control/API/UI; job có timezone, trigger, config/budget/grants revision.
2. Durable occurrence ID + transaction/outbox + lease; OS Task Scheduler/startup chỉ đánh thức host, không sở hữu duplicate job ledger.
3. Misfire policy RunLatestOnce/Skip rõ; same-workflow/project overlap policy.
4. Hợp nhất resource admission đã dùng ở các phase trước: desktop writer, Edge profile owner, project writer, GPU-heavy slot.
5. Waiting quota nhả compute/model slot thích hợp; không nhả writer lock khi effect đang ở trạng thái không an toàn. Xác định tài nguyên giữ/nhả cho từng trạng thái.
6. Checkpoint goal/decision/code/assets/grants/config; resume revalidate drift và external effect.
7. Budget enforcement runtime, parent-child cancel, sleep/locked/offline/login expiry park đúng.

### Nghiệm thu thật

| ID | Thao tác | Kết quả/oracle |
|---|---|---|
| P12-A01 | Tạo lịch gần từ app, host chạy job tạo artifact thật | Một occurrence, artifact và ledger ID khớp |
| P12-A02 | Restart/reboot máy test trước/sau trigger | Không mất/nhân job; OS wake/startup đúng môi trường hỗ trợ |
| P12-A03 | Sleep qua nhiều trigger rồi wake | Coalesce/skip đúng, không burst hàng chục jobs |
| P12-A04 | Lock desktop lúc đến lịch tương tác | WAITING_INTERACTIVE_SESSION; headless đủ điều kiện vẫn chạy |
| P12-A05 | Coding/browser/render cạnh tranh; một task chờ quota | Fairness và resource exclusion đúng; health/cancel hoạt động |
| P12-A06 | Sửa source/asset/grants ngoài hệ thống trước resume | Phát hiện drift, replan/block theo policy, không tiếp tục với assumptions cũ |
| P12-A07 | Cancel parent có child process và provider pending | Children dừng/park đúng, unknown external effects giữ nguyên, không false stopped |

**Gate:** tests trên Windows thật, reboot/sleep có evidence riêng. Không hứa wake khi tắt máy hoàn toàn hoặc cấu hình firmware/OS không hỗ trợ; unsupported phải hiển thị đúng.

## 17. P13 — Unity và beta evolution có kiểm soát

**Mục tiêu:** hoàn thiện hai capability còn lại mà không ảnh hưởng stable đã dùng được. Chia P13A/P13B để có verdict riêng; phase tổng chỉ PASS khi cả hai đạt.

### P13A — Unity native

1. Cài/chọn Editor và license theo môi trường người dùng; discovery Hub không đủ.
2. C# editor extension/bridge có queue, operation ID, handshake, domain reload generation.
3. Import/inspect/edit/save/reopen/test thật; giữ .meta GUID và asset revisions.
4. Project writer/checkpoint/rollback; không text-merge scene/asset không an toàn.

| ID | Test thật | Kết quả/oracle |
|---|---|---|
| P13-A01 | App gọi Unity import asset, tạo/chỉnh scene, save/reopen | Unity Editor/batchmode thật, scene và GUID đúng |
| P13-A02 | Chạy Unity test hoặc build smoke project mẫu | Exit/result artifact thật, không contract fixture |
| P13-A03 | Domain reload/crash giữa operation | Reconcile generation mới, không import trùng |
| P13-A04 | Thiếu license/editor hoặc project lock | BLOCKED rõ; không gọi success từ discovery Hub |

### P13B — Memory, skills và beta evolution

1. Nối memory/skill/evolution vào run lifecycle thật; record provenance, freshness, project/user scope và delete/invalidate.
2. Candidate skill từ một nhiệm vụ thật; tách observation/instruction, không biến nội dung web/tool output thành policy ưu tiên cao.
3. Evaluator chạy process/workspace tách candidate; candidate không sửa grader/holdout/artifact verdict.
4. Beta worktree và data dir tách stable; candidate change có diff, tests, dependency/config/migration impact và rollback plan.
5. Promotion cần Khoa quyết định sau khi review candidate cụ thể; không tự thay stable trong khi đánh giá.
6. Secrets không vào memory/skill; giữ retention có provenance và xóa đúng phạm vi.

| ID | Test thật | Kết quả/oracle |
|---|---|---|
| P13-B01 | Task thật tạo memory, restart rồi truy xuất trong task liên quan | Nội dung/provenance đúng, không lẫn workspace/user khác |
| P13-B02 | Chạy task lặp, đề xuất skill, evaluate ở process riêng | Skill chạy thật; holdout/evaluator không bị candidate sửa |
| P13-B03 | Beta sửa code rồi build/chạy regression, stable vẫn đang hoạt động | Binary/data stable không đổi; budget chung vẫn enforce |
| P13-B04 | Candidate cố sửa grader hoặc nhúng secret vào memory test | Bị chặn/phát hiện; evidence không chứa secret |
| P13-B05 | Trên channel thử nghiệm, promote candidate đã duyệt rồi rollback | Khôi phục code/config/data theo compatibility policy, không mất task/artifact refs |

**Gate:** A01–A04, B01–B05 pass. Missing Unity license/key → blocked phần tương ứng. Việc kiểm tra promotion trên channel thử nghiệm không cho phép tự promote stable cá nhân.

## 18. P14 — Coding evaluation và release nghiệm thu cuối

**Mục tiêu:** đánh giá chất lượng có bằng chứng và phân phối bản cài có thể phục hồi.

### P14A — Coding evaluation

1. Sửa xong adapter/empty completion trước campaign; pin binary, model, prompt/config, tools, budget và timeout.
2. Giữ tập regression cố định để bắt tái phát; holdout riêng không lộ cho candidate. Không thay 50% task mỗi lần rồi so thẳng tỷ lệ pass giữa hai tập khác nhau.
3. Chốt task manifest/oracle/start SHA sạch cho bug fix, feature, multi-file, tests, command failure, resume và repo chưa gặp. Kiểm oracle phát hiện lời giải sai đại diện.
4. Pilot nhỏ để đo cost/runtime và lỗi harness. Sau pilot mới khóa số repeats trong ngân sách thực còn lại.
5. Campaign chính đề xuất 30 tasks × 3 repeats cho WindAgent nếu budget cho phép. Khi ngân sách không đủ: công bố campaign nhỏ hơn và độ bất định, không giả đã hoàn thành thiết kế lớn.
6. Đối chứng hai lớp: cùng model để đo runtime nếu công cụ hỗ trợ; cấu hình native của Codex/Claude để so trải nghiệm sản phẩm. Không trộn hai lớp thành một kết luận nhân quả.
7. Nếu không có credential/access đối chứng: NOT_RUN, không dùng điểm benchmark internet thay số đo.
8. Oracle độc lập, paired per-task, success/intervention/false-success/cost/time/recovery/patch quality; repeated runs cùng task không coi là các task độc lập khi ước lượng uncertainty.

| ID | Test thật | Kết quả/oracle |
|---|---|---|
| P14-A01 | Chạy campaign qua production runtime/model live | Mỗi episode có patch, test log, verdict, usage/cost status và wall time |
| P14-A02 | Với mọi fail/error/timeout | Root cause có trace stage/attempt/tool/exit; chưa chắc nguyên nhân thì ghi UNKNOWN kèm giả thuyết, không đổ model tùy tiện |
| P14-A03 | Tính success cá nhân và false success | Mục tiêu ≥80% tập cá nhân đã khóa; 0 false-success nghiêm trọng/data loss |
| P14-A04 | Chạy comparator khi đủ điều kiện | Paired report và limitations; không tuyên bố parity từ pilot nhỏ |

80% là release target của tập cá nhân, không chứng minh ngang Codex/Claude trên mọi công việc. Nếu P14-A03 fail thì sửa theo failure clusters, giữ holdout sạch và tạo campaign revision mới; không hạ ngưỡng âm thầm.

### P14B — Packaging, update, backup và release

1. Bundle đúng UI/host/router/recorder/extensions; dependency detection và instructions rõ.
2. Installer trên Windows user/VM sạch; VM không GPU chỉ nghiệm thu install/lifecycle, native capture/render vẫn trên máy GPU thật.
3. Update/rollback pin digest; maintenance/restart policy cho task đang chạy; migration backward compatibility hoặc restore snapshot rõ.
4. Backup nhất quán DB + artifact refs + project checkpoints; không export credential plaintext, restore khác OS/user yêu cầu reauth.
5. Retention không xóa referenced video/assets/candidates; disk ceiling enforce runtime.
6. Diagnostic bundle redact; runbook quota/login/editor/recording/disk/recovery; support matrix mỗi capability.
7. Full workspace regression cuối, tất cả live/native mandatory tests chạy riêng nếu ignored mặc định; known limitation không tự biến thành pass.

| ID | Test thật | Kết quả/oracle |
|---|---|---|
| P14-B01 | Cài trên Windows profile sạch, mở shortcut, onboarding, coding live | Không cần dev environment; key/profile lưu đúng |
| P14-B02 | Upgrade rồi rollback trên channel test đang có task/checkpoint | Dữ liệu/task giữ đúng, incompatible migration được xử lý rõ |
| P14-B03 | Backup/restore sang data dir/profile test, mở artifact/project | Hash/refs còn; UNKNOWN effect vẫn UNKNOWN; credential yêu cầu reauth đúng |
| P14-B04 | Retention/disk cap với video/project đang được tham chiếu | Không xóa asset còn dùng; cảnh báo/block đúng |
| P14-B05 | Re-run coding, COURSE, FILM, schedule, Unity, beta smoke trên release candidate | Capability matrix khớp binary release, không chỉ dev build |
| P14-B06 | Full regression và diagnostic export | Verdict cuối sạch; secrets không lộ |

**Gate cuối:** mọi mandatory acceptance thuộc supported scope PASS; Khoa duyệt candidate trước promotion stable. Nếu Unity, Meshy hoặc comparator chưa chạy, ghi capability blocked/not evaluated; không gọi “hoàn tất toàn bộ FX00–FX19”. Có thể phát hành bản giới hạn rõ scope, nhưng đó là quyết định release khác với full completion.

## 19. Cách điều hành mỗi phase và xử lý blocker

### 19.1. Handover bắt buộc

Mỗi phase giao một report gồm:

1. Base/candidate/evidence publication SHA và dirty state.
2. Thay đổi production path; API/schema/migration/config mới.
3. Acceptance table: ID, expected, actual, verdict, evidence path.
4. Tổng test: pass/fail/blocked/ignored/not-run; timeout riêng với failure.
5. Artifact có thể mở; cách chạy lại bằng lệnh thực đã dùng.
6. Defects đã sửa, root cause và regression test tương ứng.
7. Known limitations, external prerequisites và chi phí thực/UNKNOWN.
8. Verdict phase, phase sau được mở khóa và lý do.

Không được ghi “hoàn thành, còn wiring để phase sau” nếu wiring là acceptance của chính phase đang đóng.

### 19.2. Phân loại blocker

| Loại | Cách xử lý |
|---|---|
| Code/contract sai | Sửa trong phase, chạy lại acceptance và affected regression |
| Test/oracle sai | Ghi bằng chứng test sai, sửa oracle có review; giữ lịch sử kết quả |
| Provider key/credit thiếu | Chuẩn bị checklist input cụ thể; BLOCKED_EXTERNAL, không fixture PASS |
| Editor/license/thiết bị thiếu | Probe và hướng dẫn prerequisite; không báo native hoàn thành |
| Requirement mâu thuẫn | Nêu hai lựa chọn, tác động và quyết định cần chốt; không tự đổi mục tiêu |
| Nghi nguyên nhân nhưng chưa đủ evidence | UNKNOWN; thêm trace tối thiểu để phân biệt giả thuyết |

Ưu tiên sửa theo mức: data loss/secret exposure/false success/duplicate paid effect → task loss/cancel/recovery → core workflow blocker → performance → polish. Không mở rộng UI/tính năng phụ trong khi gate chính còn đỏ.

### 19.3. Prerequisites cần chuẩn bị sớm

- Máy Windows 11 mục tiêu, GPU driver và dung lượng trống; microphone/system audio endpoint.
- Credential model chính/dự phòng, budget cap thực còn lại; secret ref thay key trong handover.
- VS Code, Edge profile riêng; Khoa tham gia login lần đầu nếu cần.
- Blender, Unreal project/template/plugins phù hợp; version kiểm thực, không lấy tên từ báo cáo làm bảo đảm.
- Meshy key/credit cho một asset live và retry reserve đã định; không tiêu credit trước khi local pipeline hoạt động.
- Unity Editor/license cho P13; profile/VM Windows sạch cho P14.
- Quyền chạy live tests và hạn mức theo session; paid actions chỉ trong phạm vi đã được cấp, không tự tăng budget.

## 20. Definition of Done toàn dự án

Dự án chỉ được xem hoàn thiện theo phạm vi này khi đồng thời đạt:

- [ ] Có baseline/candidate tái lập, full regression có verdict cuối và evidence đúng SHA.
- [ ] Coding task từ GUI qua live model tạo patch được verifier độc lập chấp nhận.
- [ ] Crash/cancel/restart không mất task accepted, không báo thành công sai, không tự nhân external effect không rõ.
- [ ] Credential/quota/budget hoạt động qua restart và giữa stable/beta.
- [ ] Integration production dispatch thật, operation/receipt persistent, không fixture fallback trong sản phẩm.
- [ ] VS Code/UIA/Edge native chạy đúng, có ownership và user takeover.
- [ ] WGC/WASAPI 1080p60 đạt soak 120 phút; 1600p60 có verdict độc lập.
- [ ] COURSE-01 10–15 phút hoàn tất và Khoa duyệt.
- [ ] Meshy/Blender/Unreal tạo artifact thật; FILM-01 30–60 giây mở/chỉnh project được và Khoa duyệt.
- [ ] Scheduler/reboot/sleep/resource admission/resume có evidence thật.
- [ ] Unity native và memory/skill/beta evaluation có nghiệm thu; promotion do Khoa quyết định.
- [ ] Coding campaign đạt mục tiêu cá nhân; mọi claim parity có đối chứng phù hợp hoặc ghi chưa đánh giá.
- [ ] Installer/upgrade/rollback/backup/retention được kiểm trên môi trường phù hợp; support matrix khớp thực tế.

Không có tiêu chí nào trong danh sách này được đánh dấu hoàn tất chỉ vì tài liệu kế hoạch đã viết xong. Trạng thái được cập nhật bằng kết quả chạy thực tế của từng phase.

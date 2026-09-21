# WindAgent — Kế hoạch sửa và triển khai từng tính năng v2

Ngày: 20/09/2026. Baseline: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`.

Mục tiêu: ứng dụng Windows 11 Khoa dùng được cho COURSE và FILM. Tài liệu này chuyển roadmap sản phẩm v1 thành các gói công việc triển khai tuần tự, có đầu ra, kiểm thử và tiêu chí đóng cụ thể. Đây là kế hoạch, không phải báo cáo đã sửa xong.

## 1. Căn cứ và giới hạn xác minh

### 1.1. Đã biết từ audit người dùng cung cấp

- Audit thực hiện trên detached worktree đúng eea879a, tách khỏi working tree có thay đổi chưa commit.
- `cargo check --workspace --locked`: PASS theo bản tóm tắt.
- Bảy target trọng yếu: 59/59 PASS theo bản tóm tắt.
- Full workspace test chưa có kết quả cuối vì timeout 64 giây. Trạng thái đúng là INCOMPLETE/TIMEOUT, không phải PASS; cũng chưa đủ kết luận source có test fail.
- Browser/desktop, capture, engine còn fixture; chưa có Meshy/Blender/VS Code integration trong baseline theo audit.
- Control TaskStart mới đổi session state; chưa chứng minh goal đi vào CodingLoop.
- Provider/quota/budget live chưa xác minh.

Tôi đã đọc phần audit dán trong hội thoại và đã đọc một phần source GitHub trong các lượt trước. Tôi **chưa đọc** bốn file `SUMMARY_FOR_CHATGPT.md`, `CAPABILITY_MATRIX.csv`, `FINDINGS.md`, `TEST_EVIDENCE.jsonl` trên ổ D của Khoa, chưa chạy lại 59 test hoặc Windows native trong phiên này. Không tự gán severity, line number hoặc nội dung chưa có cho các file đó.

Implementation agent ở máy Khoa cần đọc các file audit sẵn có trước task đầu, bổ sung traceability. Không yêu cầu chạy lại toàn bộ chiến dịch khảo sát chỉ vì tác giả kế hoạch chưa có file. Nếu phát hiện audit chi tiết khác bản tóm tắt, ghi delta rồi sửa task liên quan.

### 1.2. Điều chỉnh cách hiểu công việc

Nhiều mục không phải lỗi nhỏ mà là **implementation còn thiếu**. Thêm unit test hoặc đổi trạng thái fixture không tạo ra backend thật. Kế hoạch phải tạo đường chạy hoàn chỉnh từ app/host đến OS/editor/provider và kiểm tra đầu ra bên ngoài WindAgent.

Chưa cần viết lại Rust core. Giữ CodingLoop, session, ledger, router, integration contracts và capture state machine có ích; bổ sung wiring/native adapters/persistence thiếu. Các kết luận về symbol/source đã đọc trước chỉ là điểm bắt đầu để tìm lại trong checkout, không thay thế đọc source trước sửa.

## 2. Quy tắc triển khai chung

1. Tạo nhánh integration từ eea879a, ví dụ `product/course-film-v1`, trong worktree mới. Các gói sau lấy candidate đã nghiệm thu trước đó làm base; không tạo mỗi gói từ eea879a rồi quên thay đổi trước.
2. Giữ nguyên working tree của Khoa; không reset/clean/stash hoặc ghi đè file ngoài scope. Commit trong nhánh phát triển riêng; push/publish/promotion theo quyền người dùng thực sự cấp.
3. Mỗi gói có một owner chính và một đường production. Không tạo orchestrator, retry engine hoặc policy ledger thứ hai để né sửa integration.
4. Mọi path mới, DTO và command mới trong tài liệu là **đề xuất**, không tuyên bố có sẵn. Đọc AGENTS/owner docs rồi chọn vị trí phù hợp catalog hiện tại.
5. Feature flag chỉ để rollout thật. Production không được fallback sang fixture để nhìn như thành công; thiếu backend trả capability unavailable.
6. Exit 0 chưa đủ: phải có số test chạy và oracle đúng requirement. Unit/contract PASS không đóng native acceptance.
7. Kiểm thử lũy tiến: focused tests mỗi task; boundary/regression khi đổi contract; full suite tại mốc lớn. Không chạy full suite lặp sau mỗi thay đổi nhỏ, không bỏ full-suite gate khi phát hành.
8. Chỉ hỏi Khoa khi cần quyết định sản phẩm, credential/credit bên ngoài hoặc hành động vượt quyền. Các lựa chọn routine trong phạm vi giao việc agent tự làm và ghi ADR ngắn.
9. Budget/quota được áp dụng cho cả master, worker, reviewer, vision, retry và learner; 3–5 worker là pool toàn máy khởi đầu, không phải 5 worker mỗi task.
10. Stable/beta phải có data/config/IPC/artifact/profile roots riêng ngay trước lần chạy candidate. Trước arbitrary beta execution, cần kiểm chứng OS boundary; Git/worktree không phải sandbox.

### Mẫu evidence cho mỗi gói

```text
fix_id, source_base_sha, candidate_sha, dirty_state
implementation: absent | contract | wired | native
tests: [{command, cwd, started_at, duration, exit_code, tests_run, log_ref}]
native_environment: OS, GPU/driver, app versions, profile
model_profile: provider/model/protocol/config revision, no secrets
artifacts: path, hash, size, independent verification result
known_gaps, blockers, cost_delta, budget_remaining_quality
rollback_plan, next_dependency
```

Các file evidence mới đặt dưới `artifacts/product-remediation/<FX-ID>/<run-id>/` hoặc thư mục evidence ngoài source theo quy ước repo. Không sửa báo cáo cũ để làm baseline đẹp hơn. Không commit video lớn/raw capture vào Git thường.

## 3. Danh sách gói và thứ tự thực hiện

Mã FX không thay thế ID test F01–F26 hoặc roadmap WP cũ.

| Gói | Tính năng | Phụ thuộc chính | Kết quả phải nhìn thấy |
|---|---|---|---|
| FX00 | Nhận audit, khóa baseline và test runner | Không | Biết base, test status và candidate path |
| FX01 | Goal → CodingLoop; control lifecycle/recovery | FX00 | Giao goal qua control tạo patch thật với provider test có kiểm soát |
| FX02 | Provider, credential, model capability, quota/cost | FX00–01 | Coding goal chạy live trong budget |
| FX03 | Integration production dispatch/process/receipt | FX01–02 | Tool ngoài process thực chạy, verify và reconcile được |
| FX04 | Desktop app thật | FX01–03 | Nhập goal, xem kết quả, cancel/reconnect từ app |
| FX05 | Windows UI Automation và input ownership | FX03–04 | Điều khiển window thật đúng target |
| FX06 | VS Code extension và presentation actions | FX03–05 | Mở/sửa/trình diễn/chạy code thật |
| FX07 | Edge persistent profile và browser backend | FX03–05 | Login lần đầu, duyệt/nhập/tải file thật |
| FX08 | WGC → hardware encoder → media chuẩn | FX03–04 | Video 1080p60 thật |
| FX09 | Audio, durable segments, crash recovery, 1600p60 | FX08 | Quay dài/phục hồi được; native profile được đo |
| FX10 | COURSE pipeline | FX06–09 | Bài giảng hoàn chỉnh, retake/export được |
| FX11 | Scheduler, resources, long-running resume | FX01–03; nghiệm thu cùng FX10 | 2–3 task chạy có điều tiết và lịch durable |
| FX12 | Meshy API và asset provenance | FX02–03 | Asset live hoặc BLOCKED_EXTERNAL trung thực |
| FX13 | Blender native | FX03–05, asset local hoặc FX12 | .blend được sửa/reopen/export đúng |
| FX14 | Unreal native/Sequencer/MRQ | FX13 | Scene và shot render thật |
| FX15 | FILM pipeline | FX11–14 | Phim có project/assets/timeline tái tạo được |
| FX16 | Unity native | FX03–05; ưu tiên sau FX15 | Scene/test/reload thực hoạt động |
| FX17 | Memory, skills, beta evolution và promotion | FX10–11; FX15 mở thêm workflow | Candidate được chấm độc lập; chỉ Khoa promote |
| FX18 | Installer, update/rollback/backup, runbook | Các capability định phát hành | App cài và nâng cấp được |
| FX19 | Coding parity evaluation và final acceptance | Đo sớm từ FX02; gate cuối sau FX18 | Kết quả đối chứng có giới hạn rõ |

Thứ tự mặc định là FX00 → FX01 → … → FX19. FX19 không chờ cuối mới thu số liệu: tạo coding task set từ FX00, chạy pilot ngay FX02, mở rộng theo budget. FX16 có thể để experimental nếu chưa dùng Unity trong hai workflow; không làm Unity chặn bộ phim Unreal đầu tiên.

## 4. FX00 — Nhận audit và sửa cách chạy verification

**Loại:** chuẩn bị triển khai; không phải vòng audit toàn diện mới.

**Thực hiện theo thứ tự:**

1. Đọc bốn file audit tại máy Khoa; kiểm SHA, command/exit/test counts, evidence paths. Ghi source audit vào ledger công việc.
2. Tạo worktree/nhánh phát triển; lưu trạng thái working tree gốc. Không gọi baseline kỹ thuật là app stable dùng được nếu chưa có GUI/native.
3. Lưu 59 test đã PASS thành regression seed từ tên target thật trong evidence, không đoán tên bảy target.
4. Tách build/download/test runtime trong log. Full workspace test cần runner có polling và timeout phù hợp từng target; 64 giây không được dùng làm thước đo PASS/FAIL cả workspace.
5. Chạy full suite trong phiên nền có log. Nếu chậm, tìm target đang chạy, phân biệt compile, lock, download, deadlock, test treo. Đặt deadline theo target và thu diagnostic khi hết hạn, không chỉ tăng timeout vô hạn.
6. Tạo coding sample repo và acceptance tests độc lập; tập đầu có bug fix, feature nhỏ, multi-file change, tool failure và resume. Tạo project/sample folder cho UI/media/engine tách dữ liệu thật.
7. Tạo release/data roots tách stable/beta ở mức vận hành. Ghi rõ chưa có security isolation nếu chỉ cùng user khác folder.

**Owner:** scripts/test runner, evidence tools và workspace setup; chưa sửa business logic.

**Kiểm thử:** original tree không đổi; audit log đúng SHA; test runner lưu exit/test_count/timeout; full suite ra kết quả thật hoặc blocker cụ thể. Nếu suite còn vấn đề không liên quan, có thể phát triển gói độc lập nhưng không promote release khi chưa xử lý gate yêu cầu.

**Đóng gói:** `BASELINE_ACCEPTED_FOR_REMEDIATION`; không `PRODUCT_READY`.

## 5. FX01 — Task goal thực sự chạy qua CodingLoop

**Vấn đề:** theo audit, TaskStart đổi session state nhưng chưa nối goal vào execution. Đây là đường cần sửa trước khi làm thêm màn hình.

**Source bắt đầu:** `runtime/wind-runtime/src/control/handler.rs`, `composition/chat_commands.rs`, `composition/tooling.rs`, `apps/host/src/lib.rs`, protocol control, agent/session repositories. Các file ngoài phần đã đọc phải xác minh trong checkout.

### Task triển khai

- **FX01-T1 — Trace và khóa contract.** Xác định đường CLI đang thực thi coding, reuse facade phù hợp. Đề xuất typed submit payload gồm workspace, goal, attachment refs, execution profile, budget reference và idempotency key. Phân biệt task/workflow/session/turn bằng ID và mapping; không sửa nghĩa TaskStart âm thầm khiến client cũ hỏng.
- **FX01-T2 — Durable enqueue.** Validate → persist goal/config pins/task record → enqueue/outbox atomic → trả task ID. Response nhanh là đã nhận, không phải hoàn thành. Process background chịu trách nhiệm gọi CodingLoop; không chạy model dài trong IPC handler.
- **FX01-T3 — Worker execution.** Claim lease/generation → load goal/context → execute tools → verifier → persist outcome/artifact. Dùng scheduler/repository hiện có, chỉ thêm schema khi thiếu. Parent chỉ complete khi required child và verification đủ.
- **FX01-T4 — Control concurrency.** Serve nhiều client trong bounded pool/event loop; model call không giữ DB lock/control mutex. Health/cancel vẫn đáp ứng khi client khác giữ pipe. Có backpressure/malformed frame limits.
- **FX01-T5 — Lifecycle đúng.** Pause dừng tại checkpoint an toàn; cancel ngừng công việc mới và phát tín hiệu tool; terminate xử lý process khi được phép. Không báo rollback side effects chỉ vì task canceled. Tách requested/acknowledged/effect_stopped khi cần.
- **FX01-T6 — Idempotency durable.** Lưu method + key + canonical payload digest + result/task ID theo principal/channel. Cùng key cùng payload trả cùng logical task; khác payload Conflict. Kiểm concurrent submissions, restart và emergency-stop ordering.
- **FX01-T7 — Restart/reconnect.** Reconcile lease, in-flight model/tool operations, snapshot/cursor; terminal CAS một lần. UNKNOWN effect không blind rerun.

### Acceptance

| Case | Kết quả bắt buộc |
|---|---|
| Goal qua control dùng scripted model trả tool call hợp lệ | File trong repo sample thay đổi qua production tool executor; test độc lập xác nhận |
| Model/tool/verification lỗi | Task Failed/Blocked đúng nguyên nhân; không Completed vì session đã start |
| 2 client, một request dài | Health/cancel client còn lại không bị khóa suốt task |
| Cùng key khác payload; 2 submit đồng thời | Conflict hoặc cùng task theo contract, không hai executions |
| Kill host trước/sau enqueue và sau tool effect | Task khôi phục; không mất goal, không duplicate effect đã xác minh |
| UI/CLI reconnect | Snapshot + tail nhất quán, không dựng lại task từ memory riêng UI |

**Giới hạn gate:** scripted model ở FX01 chỉ chứng minh execution plumbing thật. Phải ghi `EXECUTION_WIRED_OFFLINE`; chưa `LIVE_CODING_READY`. Model live là FX02.

**Rollback:** disable protocol mới hoặc revert candidate tương thích; migrations theo expand-only khi có thể; giữ task ledger để reconcile, không xóa DB để rollback code.

## 6. FX02 — Provider, lưu API key, quota và budget live

**Source:** router production/catalog/domain/dispatch/pool, provider adapters, configuration, OS secret store. Chưa kết luận protocol mới phải nằm ở file nào trước khi đọc owner docs.

### Task triển khai

- **T1 — Capability registry.** Tách provider identity/endpoint/protocol/model/credential/quota group. Khai báo nhiều model xKiro không bị ép tạo quota group giả. Catalog gồm modalities, tool support, limits, pricing source/time; unknown không thành zero/free.
- **T2 — Credential persistence.** Nhập key qua UI/native setup → OS store; config chỉ có secret ref. CRUD/test connection rõ. Mask logs/trace/error/observation; startup lại vẫn resolve được. Không đưa key vào shell args.
- **T3 — Protocol correctness.** Chọn adapter compatible/native theo probe. Test text, streaming, single/multiple tool calls, fragmented arguments, tool result replay, canceled stream và usage. Multimodal schema phải kiểm ảnh thực; model tên omni/max chưa đủ bằng chứng vision.
- **T4 — Model smoke.** Probe các ID Khoa yêu cầu trên đúng xKiro endpoint; Google model chọn theo tài khoản. Nhận 404/unsupported thì show capability gap, không đổi model ngầm. Profile production thiếu config fail rõ, không chạy ScriptedAdapter.
- **T5 — Rate admission.** RPM/TPM/RPD/concurrency theo scope có evidence; master/reviewer/vision chung limiter. Thêm queue capacity, fairness, retry-after/jitter, bounded attempts và park dài; các key cùng Google project không nhân quota.
- **T6 — Budget ledger.** Reserve trước physical dispatch, settle theo usage, giữ upper bound cho unknown in-flight, tally idempotent qua crash. Tổng stable/beta chia sẻ $20 qua trusted budget owner. Không cộng cùng usage hai lần từ stream và final response.
- **T7 — Live errors/reload.** Phân loại auth, quota ngày/phút, invalid request, provider 5xx, timeout-before/after-accept. Request đang chạy ghim policy revision; request sau reload dùng revision mới. Router là retry owner duy nhất.

### Live gates và ngân sách

Danh sách model yêu cầu: `deepseek/deepseek-v4.1-flash`, `z-ai/glm-5.3-flash`, `qwen/qwen3.8-omni-flash:free`, `qwen/qwen3.8-max:free`. Chưa xác nhận availability/giá/capability qua xKiro. Quota Google chưa có số chính xác; cần dashboard/project/model evidence, không suy từ key count. Không tự bật billing.

Phân bổ trần $20 đề xuất: provider $1; coding $4; desktop/vision $2; COURSE $3; FILM orchestration $3; regression/đối chứng WindAgent $3; recovery/schedule $1; reserve $3. Meshy/API đối chứng ngoài WindAgent không nằm trong $20 này. Số chi là ceiling, không bảo đảm đủ cho mọi acceptance.

Gate: một coding task qua FX01 dùng model live tạo patch/test thật; restart vẫn có credential; lỗi xác thực không spam retry; model không hỗ trợ ảnh không được gọi vision; 429/cancel/restart giữ task; 2 calls đồng thời và retry không vượt reservations. Nếu provider không có giá/usage đủ tin cậy, paid dispatch bị chặn hoặc dùng upper bound được xác minh; không hứa cap billing tuyệt đối với tài khoản bị app khác dùng cùng lúc.

**Rollback:** pin model/config revision cũ, drain logical requests trước switch. Không xóa usage/credential refs để che lỗi.

## 7. FX03 — Nối integration vào production và process thật

**Vấn đề:** integration hợp đồng chưa đủ; chuyển dev-dependency sang dependency một mình cũng chưa đủ.

**Owner:** runtime composition + integration host/SDK; platform process/framing là mechanics. ToolPipeline hiện có và ExecutionGate phải có một authority quyết định quyền/effect/ledger.

### Task triển khai

1. Tìm tất cả production call sites; bổ sung registration được chọn theo installed capability, registry trả tool schemas thật cho agent. Integration chưa cài không được quảng cáo available.
2. Dùng fixture test adapter với nhãn test; xây một executable test plugin thật để thử protocol/process, không dùng nó làm native app acceptance.
3. Launcher resolve executable, verify manifest/digest/immutable revision, spawn process có identity/resources/environment được cấp. Handshake timeout/version/capability checks rồi mới Ready.
4. Bounded framed RPC, correlation/operation IDs, schema validation, output cap, stderr/log redaction; unknown response không crash host.
5. Persist intent trước effect, record receipt sau effect, recovery reconcile theo adapter. Không hứa exactly-once với external app không có oracle/idempotency.
6. OS process exit/watchdog/cancel/process-tree cleanup; crashed plugin khác với enum state. Stale generation replies bị fenced.
7. Resource leases cho desktop/project/profile/GPU; một thứ tự acquire/release, tránh giữ GUI lock trong lúc chờ quota model khi không cần.
8. Persistent store binding cho GateStore/operation records theo owner; không để InMemory store trong production path.

**Acceptance:** production agent tool call chạy child process thật, tạo artifact và verify bằng process/file độc lập; wrong hash/protocol bị chặn trước effect; crash/timeout/oversize không chết host; mất response sau effect không chạy lại mù; concurrent write bị serialize/conflict. Test plugin PASS chỉ đóng SDK/process path, không đóng Edge/Unreal.

**Rollback:** disable integration version, giữ ledger/checkpoint, kill/drain đúng PID/generation; không delete output chưa phân loại.

## 8. FX04 — Desktop app thật và daily coding

**Owner:** apps/desktop + runtime client/control + supervisor. Đề xuất Tauri/TypeScript UI, reuse view model; version stack khóa qua spike build Windows.

### Task triển khai

1. Tạo desktop executable/bundle, host/router lifecycle và thin IPC client. Không đặt scheduler, SQL hoặc provider key trong renderer.
2. Onboarding: workspace, provider credential reference, model profile, budget, app dependency detection. Empty/error/offline khác Ready.
3. Mission input gửi typed goal từ FX01. Runs hiển thị task tree, real events, waiting reason, verification/artifact; không “progress giả” bằng timer.
4. Controls pause/resume/cancel/emergency stop có semantics đúng. Nút Stop recorder khác Cancel automation.
5. Snapshot + cursor reconnect, renderer crash/reopen; server generation đổi buộc resnapshot. UI không sở hữu task lifetime.
6. Settings từ effective config có version; diagnosis export có redact; stable/beta badge và release digest.
7. UI state Loading/Empty/Ready/WaitingQuota/NeedsLogin/NeedsAttention/Error cho các flow đang hỗ trợ; không dựng 9 màn hình rỗng chỉ để đủ checklist.

**Gate:** mở app từ executable/shortcut, nhập key lần đầu, restart, giao coding goal live và nhận patch verified; đóng UI host vẫn chạy; reopen đúng task; cancel có phản hồi. Không cần terminal cargo cho người dùng cuối.

**Rollback:** dùng release trước, không đổi data root bất ngờ; incompatible protocol hiển thị lỗi nâng cấp chứ không thử gọi ngẫu nhiên.

## 9. FX05 — Windows UI Automation và kiểm soát input

**Owner:** `integrations/wind-integration-desktop` với backend Windows concrete mới; app identities và resource leases do owner chung giữ.

### Task triển khai

1. Implement DesktopBridge native: enumerate/attach window, observe accessibility tree, invoke/value/focus/keyboard actions được hỗ trợ.
2. Identity gồm window handle + PID + process start/generation + workspace/app target; không chỉ title. Observation version + DPI/bounds trước action.
3. UIA-first, visual coordinate fallback chỉ khi observation mới và target/focus khớp. Không fallback im lặng vào tọa độ cũ sau resize.
4. Một interactive desktop writer; master/worker chỉ đề xuất action, executor cấp lượt. User takeover và hotkey emergency pause cắt input mới ngay.
5. Locked session/UAC secure desktop/elevated target/hung window có trạng thái rõ; không bypass bằng tự nâng quyền.
6. Postcondition: đọc lại control/state/artifact; click sent không đồng nghĩa click thành công. Capture trước/sau được scope để tránh lộ key.

**Tests:** app fixture thật với text/button/save dialog; nhập Unicode; DPI 100% và mức Khoa dùng; move/resize/focus-steal/process-restart; locked desktop; hai workers đòi input. Không click sai app và không kết luận success nếu postcondition thiếu.

**Gate:** native actions có observable effect và stale-target denial trên Windows; chỉ đóng action matrix đã test, không tuyên bố điều khiển mọi app.

## 10. FX06 — VS Code integration và trình diễn code

**Loại:** integration mới theo audit. Đề xuất owner `integrations/wind-integration-vscode` và extension package cạnh bridge; xác minh layout trước tạo.

### Task triển khai

1. Extension handshake có token/identity local, workspace root và version; allowlist commands, không expose generic eval/shell từ renderer.
2. Commands typed: open document, reveal range, select/highlight, apply edit, save, get diagnostics, run approved task/terminal command, collect exit/output.
3. Apply edit dùng document version/base digest; unsaved buffer do Khoa sửa phải revalidate, không disk-write đè buffer.
4. Tách coding worktree và presentation worktree. Prepare tạo code chuẩn/test, rehearsal tái hiện từng step trong VS Code thật; không gọi “live coding tự phát” nếu là kịch bản đã chuẩn bị.
5. Presentation actions: reveal/scroll, gradual edits theo đoạn, highlight, terminal run/pacing. Kết thúc step có file hash và expected output, không chỉ screenshot.
6. Reconnect extension/window reload: đọc lại state và operation receipts, không nhập lại nguyên đoạn đã có. Agent sửa lỗi trong rehearsal trước buổi quay.

**Gate:** tạo project từ blank → sửa nhiều file → chạy test → hiện lỗi có chủ đích → sửa → test pass; file, buffer và code trên màn hình cùng revision; user edit/reload không mất dữ liệu. Chứng minh integration qua app WindAgent, không chỉ chạy extension demo riêng.

**Rollback:** disable extension/bridge version; presentation workspace có checkpoint; không reset repo user.

## 11. FX07 — Edge/CDP hoặc Playwright và persistent profile

**Owner:** browser integration hiện có; chọn một backend thực qua spike, không triển khai cả CDP trực tiếp và Playwright cùng lúc nếu không cần.

### Task triển khai

1. Launch/attach Edge bản cài với user-data directory dành riêng WindAgent. Không lấy default personal profile hoặc mở cùng directory bằng hai process.
2. Khoa đăng nhập Google lần đầu bằng giao diện; profile được giữ qua restart. Beta có profile riêng, không copy cookie mặc định.
3. Implement navigate/observe/interact/type/download/submit; bổ sung nội dung text vào schema/port, frame/navigation revision và selector context.
4. Chính sách effect đúng: download ghi file; click/type có thể tạo side effect; không đánh dấu idempotent theo tên thao tác. Path output scope và overwrite policy.
5. Submit receipt/postcondition theo website có thật; nếu mất response và không có oracle thì UNKNOWN/needs_attention. Không giả external operation ID tự tạo có tác dụng dedupe trên website.
6. Session expired/captcha/SSO refusal trả NeedsLogin; agent không tự vượt các ranh giới này. Account/profile cùng user chia sẻ chỉ khi policy rõ.
7. Resource lock theo profile/page + permission domain, prompt injection từ page không đổi grant/provider config. Observation không đưa auth tokens vào model.

**Gate:** Edge mở từ WindAgent, đăng nhập giữ khi restart, nhập/tải file thật trên local test server, lost-response test không submit đôi, hai tasks không giành profile; thêm smoke website Khoa thực sự dùng sau khi login.

**Rollback:** đóng backend có kiểm soát, giữ profile; không xóa cookie để “sửa lỗi” mà chưa có lựa chọn người dùng.

## 12. FX08 — Video capture native 1080p60

**Vấn đề:** capture hiện fixture/in-memory, WSEG không phải bằng chứng MP4/MKV có video decode được.

**Owner:** integrations/capture cho domain và media adapters, platform Windows/process cho mechanics, recorder executable mới nếu chưa có. Reuse state machine nhưng không giữ fixture muxer ở production.

### Task triển khai

- **T1 — Probe/target.** Phát hiện WGC/capture permission, target window/monitor, active resolution và format. Ghim target identity; close/minimize/resize/display change có policy rõ, không tự quay cửa sổ khác.
- **T2 — Frame acquisition.** Implement native frame source với timestamps monotonic, buffer bounds, capture/processed/dropped counters. Test moving frame counter để không coi ảnh tĩnh lặp là 60 FPS thật.
- **T3 — Encoder.** Probe encoder hardware/codec/profile theo GPU driver cài thật; chọn H.264 làm profile đầu nếu hỗ trợ và chất lượng đạt. RGB/NV12/color range/conversion đúng; đo copy/queue latency trước tối ưu.
- **T4 — Muxer chuẩn.** Đóng file MKV segmented qua FFmpeg/libav được pin version/build. Nếu chọn fMP4 phải chứng minh init/fragment/recovery; không đổi extension WSEG. WSEG chỉ còn fixture-specific và không advertised là video native.
- **T5 — Process boundary.** Recorder process độc lập UI/model; control IPC typed start/status/pause/stop/marker, idempotent receipts. UI preview nhẹ; raw media không đi vào event DB.
- **T6 — Export.** Finalize, metadata/artifact registration, ffprobe/decode verification, remux/export MP4. Không concat bytes bừa bãi; đồng bộ codec/timebase/keyframe giữa segment.
- **T7 — Vertical slice.** App WindAgent chọn VS Code/capture region → record 60 giây → stop → mở video. Diagnostic báo engine/profile thực tế, không chỉ cấu hình yêu cầu.

### Gate

1. Video thật 1920×1080, 60 FPS target, timestamps hợp lệ, decoded output đúng nguồn chuyển động.
2. ffprobe đọc streams/duration/frame metadata; FFmpeg hoặc decoder độc lập giải mã **toàn bộ** file không lỗi.
3. Capture window và monitor ít nhất một target type cần dùng phải native PASS; loại chưa test ghi chưa hỗ trợ.
4. Đóng renderer hoặc model chờ quota không làm recorder ngừng nhận frame.
5. Encoder unavailable/file-write failure trả lỗi rõ, không sinh file rỗng rồi success.

Đây là smoke media 60 giây; chưa đủ công bố quay dài bền vững. FX09 đóng durability/audio/soak.

**Rollback:** giữ file gốc và manifest; native backend off trả unavailable, không fallback fixture. Không công bố 1080p60 khi degrade xuống 30 FPS.

## 13. FX09 — Audio, segments bền vững, phục hồi và 1600p60

### Task triển khai

1. Persistent SegmentStore: staging → writing → finalized → verified; manifest/DB giữ refs và hashes. Publish atomic, flush/durability policy rõ. Reconcile file/DB sau crash và cleanup orphan có retention, không xóa take chưa chọn.
2. Segment mặc định đề xuất 5 giây với keyframe boundary; tail chưa finalize không được ghi VERIFIED. Host loss, recorder loss, process kill và power loss là những tình huống khác nhau.
3. Recorder watchdog/direct stop từ supervisor độc lập host, generation fencing để restart không start hai recorder cùng target.
4. WASAPI mic/system loopback tùy grant, track riêng, timestamp/clock alignment; route bị mất không tự chuyển thiết bị. Silent profile không được giả audio PASS.
5. Pause/resume/marker/take semantics: chọn timeline behavior và test duration; audio/video pause cùng policy, không drift sau resume.
6. Disk reserve theo bitrate/remaining duration và export overhead; bounded memory/backpressure; CPU/GPU pressure policy. Test disk full bằng test volume/quota/fault injection, không làm đầy ổ thật.
7. Thêm profile 2560×1600/60 với probe và soak độc lập. Source 16:10 giữ nguyên; output 16:9 dùng crop có chủ đích hoặc pillarbox, không stretch.
8. Soak tăng 5 → 30 → 120 phút trên máy Khoa; test VS Code/build nhẹ cùng record, rồi engine load nếu cần. Không suy hardware support từ tên GPU.

### Ngưỡng nghiệm thu đề xuất, chưa phải kết quả đo

| Metric | Target | Oracle |
|---|---|---|
| Decode finalized segments/master | 0 lỗi | Decoder ngoài WindAgent |
| Profile | 1080p60 bắt buộc; 1600p60 gate riêng | ffprobe + timestamps + moving frame marker |
| Drop ratio | ≤0,5% ở soak 30 phút | Capture/encode counters + marker, phân biệt static duplicate |
| Freeze ngoài ý muốn | Không đoạn >250 ms trong motion sample | Frame marker/timecode |
| A/V drift nếu audio bật | ≤80 ms tuyệt đối đầu/giữa/cuối | Flash/tone marker thật |
| Crash loss | Finalized cũ nguyên vẹn; tail mất được đo, mục tiêu ≤5 giây + flush đã đo | Kill recorder test + recovery + full decode |
| Memory | Queue bounded, không tăng tuyến tính theo thời lượng | Peak/steady-state sampling |

Nếu profile native không đạt, ghi UNSUPPORTED/DEGRADED và giữ sàn 1080p60 cho COURSE. Không hạ SLO sau khi đo chỉ để gọi PASS. Không coi full-file decode của WSEG parser là decoder video độc lập.

**Aspect ratio:** 2560×1600 = 16:10; 1920×1080 = 16:9. Có thể quay vùng 2560×1440 để downscale, hoặc fit toàn display thành 1728×1080 với viền ngang 96 pixel mỗi bên. Cần bố trí code không bị crop.

**Gate:** 30 phút 1080p60 với media đúng, recovery/audio test PASS theo profile; 2 giờ trước khi cam kết dùng dài; 1600p60 có verdict riêng. Khoa chọn audio thực dùng, TTS chưa bắt buộc.

## 14. FX10 — COURSE: chuẩn bị, trình diễn, quay lại và xuất bài

**Owner:** workflow/skills dựa trên agent/workspace hiện có, desktop timeline và capture/VS Code adapters; không xây engine orchestration song song.

### Task triển khai

1. Episode/Chapter/Step/Take schema có version: goal bài, script/lời dẫn, code snapshot, expected output, target app, capture profile, duration dự kiến.
2. Prepare trong worktree: viết code, chạy acceptance tests, tạo checkpoint từng chapter. Nội dung dạy sai phải bị review dù code chạy được; Khoa duyệt outline, agent tự thực thi trong scope đã giao.
3. Rehearse qua VS Code thật: open/reveal/edit/run, kiểm UI readability và step postconditions. Quá trình diễn từ prepared code phải được mô tả đúng, không giả là code chưa từng chạy.
4. Record theo chapter: markers, pause automation vs pause recorder tách biệt, chờ model có indicator; không gửi 60 frame/giây lên vision model.
5. Vision theo sự kiện trước/sau hành động không rõ và checkpoint quan trọng, có image budget riêng trong tổng budget; UIA/bridge cung cấp structured state trước.
6. Sửa script phần chưa quay tạo revision mới; retake tạo take mới, không overwrite original. Take gắn code/script/release digest để trace video với source.
7. Assemble selected takes → master/MP4 + chapter metadata + script + code bundle + verification report. Chỗ lỗi/mất video phải hiển thị, không che bằng Completed.

### Kịch bản nghiệm thu COURSE-01

- Từ project trống, dạy agent loop tối thiểu có model port, tool dispatch, state và kiểm thử; nội dung chi tiết tùy curriculum Khoa chọn.
- Video 10–15 phút, VS Code/terminal thực, chữ rõ, 1080p60; âm thanh theo profile đã chọn.
- Có một lỗi demo có chủ đích và bước sửa đã kiểm chứng; code cuối chạy lại trên checkout sạch bằng hướng dẫn đi kèm.
- Pause ở giữa, sửa một chapter chưa quay, retake một chapter đã quay, export đúng take.
- Đóng/mở UI, task và recording tiếp tục hoặc pause đúng semantics; đoạn đã ghi còn nguyên.
- Không gọi model để điều khiển từng frame; số request/cost/vision observations được ghi.

**Gate:** một bài hoàn chỉnh có file xem được, code bundle và evidence; không chỉ demo 10 giây. Thẩm mỹ/nội dung lời giảng Khoa duyệt, tính đúng code/media có verifier riêng.

**Rollback:** chọn episode/take revision trước; không xóa clip để revert script.

## 15. FX11 — Scheduler, concurrency và task dài

**Owner:** durable task scheduler/host, platform scheduling mechanics, UI schedules. Đây là tính năng WindAgent, không phải lịch ChatGPT cần tạo ở phiên này.

### Task triển khai

1. ScheduledJob lưu timezone, trigger, workflow/config pins, budget và grants. Occurrence ID duy nhất `(schedule_id, scheduled_time)`; transaction/outbox enqueue và lease một executor.
2. Windows startup/Task Scheduler nếu dùng chỉ wake host. Host ledger là owner phát task; không hai nơi tự tạo duplicate occurrence.
3. Mặc định task limit 2, trần 3; worker pool 3, trần 5 toàn máy. Model request concurrency bắt đầu 2 rồi tune theo quota đã biết; số worker khác số request đồng thời.
4. Resource classes: one desktop input writer, one persistent Edge owner, one project writer với binary, một GPU-heavy job ban đầu. Build/encode/render có headroom policy; task waiting quota nhả slot không cần giữ.
5. Checkpoint goal/decisions/grants/config/code/asset refs sau step/chapter/shot; resume revalidate source drift và external effects trước chạy.
6. Locked/sleep/offline/expired-login state: headless làm phần đủ điều kiện, GUI park `WAITING_INTERACTIVE_SESSION`. Không tự bật autologin/disable lock.
7. Misfire policy default coalesce latest hoặc skip theo cấu hình; không chạy lại hàng chục occurrence quá hạn. Same-workflow/project không overlap mặc định.
8. Cancellation/emergency stop xuyên parent-child và external process; stop ack khác effect stopped. Budget exhaustion pause/finish có lý do, không giữ spinning workers.

**Gate:** tạo lịch qua app → chạy đúng một occurrence; host restart giữa enqueue không duplicate; sleep/reboot/missed trigger có verdict; 3 task/5 workers không giành input/project/quota; task dài qua compaction giữ goal/grants; crash-resume không tạo lại Meshy job sau này.

**Rollback:** disable schedule mới, giữ occurrence history và task đã tạo để đối soát; không xóa ledger để làm lịch trông chưa chạy.

## 16. FX12 — Meshy API và asset store

**Loại:** integration mới theo audit. Exact API options/version/credits phải xác minh khi triển khai; không hardcode từ trí nhớ.

### Task triển khai

1. Meshy credential reference và credit budget riêng; configured=false thì UI nói thiếu credential, không mock success.
2. Typed create/status/download operations, external task ID, progress/status/error mapping. Preview/refine nếu API/version dùng yêu cầu được biểu diễn thành task dependency.
3. Persist request intent/digest trước submit; lưu external ID ngay khi nhận. Mất response create không bảo đảm request chưa được nhận: reconcile bằng API thực có, nếu không đủ evidence thì UNKNOWN/needs_attention, không blind create lại.
4. Poll bounded/backoff, cancel semantics theo provider thực hỗ trợ. Host restart tiếp tục query ID cũ; cancel local không tự tuyên bố provider đã hủy/hoàn credit.
5. Download bản local, hash/size/format/texture dependencies, path-safe extraction nếu có archive; URL hết hạn ưu tiên refresh từ task, không tạo model mới.
6. Asset manifest: task ID, request revision, model/API version, source/provenance, original files, credit usage evidence, derived revisions.
7. Asset reuse explicit theo ID/revision; variation là request mới được budget cho phép, không cache prompt làm mất yêu cầu biến thể.

**Gate:** một Meshy job live trong credit Khoa cấp, tải asset dùng được; restart giữa poll không sinh job trả phí mới; 401/credit exhausted/429/create timeout/download retry xử lý đúng. Chưa có credit thì `OFFLINE_CONTRACT_PASS / LIVE_BLOCKED`, không chặn Blender pipeline với asset local.

**Rollback:** giữ asset gốc/task refs, ngừng tạo jobs mới; không xóa remote task hay charge history để revert code.

## 17. FX13 — Blender native và interchange

**Owner:** integration Blender mới, script/add-on package có version, resource/artifact owners hiện có.

### Task triển khai

1. Detect/pin Blender version, bridge protocol, supported operations. Probe API trong bản cài; script examples là evidence API chứ không đoán theo tên hàm.
2. Headless path cho import/inspect/normalize/export; GUI path cho preview/visual operations. Một writer mỗi .blend/project.
3. Import asset → inspect dimensions/topology/material/texture → normalize units/axis/origin và naming. Giữ original immutable, tạo derived revision.
4. Thực hiện effect theo brief trong scope hỗ trợ: material/lighting/keyframes/geometry hoặc bake. Có before/after structured scene report và preview frames.
5. Save revision mới, reopen bằng process/app thật, verify scene/refs/texture tồn tại; save() trả về chưa đủ chứng minh file sửa đúng.
6. Export format theo Unreal importer đã probe. Bảng interchange phải phân biệt static mesh, skeletal animation, materials, geometry cache, simulation và compositor; hiệu ứng không portable cần bake hoặc tái tạo trong Unreal.
7. Timeout/crash/partial save/cancel: dùng temp save/checkpoint hợp lý, không overwrite original rồi mất cả hai bản; receipts gắn artifact digests.

**Gate:** asset local rồi asset Meshy → .blend đã chỉnh → reopen/verify → export/importer sample đúng scale/material và animation nếu có. Chưa hỗ trợ effect phải báo trước khi chạy shot dài.

**Rollback:** chọn asset/.blend revision trước; không text-merge binary scene. Lưu Git LFS hoặc snapshot artifact tùy quy mô.

## 18. FX14 — Unreal editor, Sequencer và render thật

**Owner:** integration Unreal hiện có; thêm backend/plugin/script native phía editor theo API version được probe.

### Task triển khai

1. Detect Unreal version/project plugins/RHI; pin project template, renderer và supported operations. Không dùng version fixture làm version support thật.
2. Attach editor/launch project, handshake, query world/assets, import asset revision, modify scene và save/reopen; stable operation IDs.
3. Bridge gọi editor APIs trên thread/context hợp lệ; bounded command queue/timeouts. Domain/editor restart stale generation được reconcile bằng project state.
4. Shot contract gồm level, asset revision, camera, cuts, frame range, FPS, resolution, render preset. Tạo Level Sequence/camera tracks và validate references.
5. Movie Render Queue/native render path: enqueue, progress, completed/failed/canceled, output sequence naming theo shot/revision; renderer quality/preset có version.
6. Independent verify: frame count/order/dimensions, camera correctness từ metadata/preview, missing/corrupt/black frames với oracle phù hợp. Black frame có chủ đích phải được đánh dấu, không máy móc reject.
7. Render restart theo supported behavior: partial frames/checkpoints và simulation warm-up; nếu không bảo đảm continuity thì render lại shot, không nối frame khiến giật scene.
8. GPU/VRAM admission: heavy render một slot ban đầu; recorder making-of riêng và chỉ chạy chung sau soak. Render offline 60 FPS output không đòi tốc độ 60 frame/giây thực.

**Gate:** import asset, scene+sequence save/reopen, render 10 frame smoke rồi một shot 10 giây đủ frame; force controlled failure/restart cho test project; engine crash không thành success; output không có UI editor. Re-render cùng shot không tạo actor/asset duplicate ngoài dự kiến.

**Rollback:** project snapshot/asset revisions + render outputs theo revision; không đổi engine version của project thật để thử rollback tùy tiện.

## 19. FX15 — FILM: từ brief đến phim có thể chỉnh sửa

### Task triển khai

1. Film brief/storyboard/shot list schema; global style/asset IDs/version để giữ continuity. Khoa cung cấp reference hoặc chọn template; không cần hỏi từng transform trong scope đã giao.
2. Workflow DAG: asset jobs → Blender modifications → import/scene → shot renders → encode/assemble. Các task cùng mutate project phải serialize; task independent như script/planning có thể song song.
3. Checkpoint/provenance qua mỗi bước; thay asset tạo affected-shot set, không rebuild toàn phim nếu không cần.
4. Visual verifier dùng representative frames + structured scene checks; model vision hỗ trợ review, không là oracle duy nhất. Thiếu textures/rig/camera/shot phải surfaced.
5. Export frame sequence/master + MP4 preview + `.blend`/Unreal project + asset manifests + render presets + reproduction instructions.
6. Human review theo rubric: đúng brief, continuity, framing, lighting, chuyển động, lỗi kỹ thuật. Tách technical pass và creative approval.

### FILM-01 gate

- Clip 30–60 giây, 1 scene, 1–2 asset chủ đạo, 2–3 shot; có ít nhất một asset live Meshy cho end-to-end claim.
- Sàn 1920×1080/60 theo yêu cầu hiện tại; có thể chọn 24/30 cho phong cách phim bằng quyết định profile riêng, không tự hạ recorder 60 FPS.
- Một asset được chỉnh thực trong Blender; scene/sequence Unreal thật, render đủ frame và MP4 giải mã được.
- Sửa một shot rồi chỉ render/assemble phần liên quan; resume sau app crash không regenerate paid asset.
- Khoa mở được project/source assets để sửa tiếp. Nếu chỉ có MP4 mà không có source hợp lệ thì deliverable chưa đầy đủ.

**Giới hạn:** pilot không bao hàm feature film, facial animation, lip-sync/cloth/hair/simulation phức tạp. Các yêu cầu đó thành task capability riêng sau pilot.

## 20. FX16 — Unity native

**Ưu tiên:** sau FILM Unreal trừ khi Khoa đổi ưu tiên.

1. Detect editor/license/version, tạo hoặc nối C# editor extension native.
2. Implement inspect/import/scene edit/save/reopen/test operations có command queue và ID.
3. Asset/project lease, checkpoint và semantic diff; không text-merge .asset/.scene không được hỗ trợ.
4. Domain reload mất connection: nhận generation mới, reconcile operation; không replay import đã commit.
5. Thêm negative compile/test/build fixtures và native failures trong project test; unsupported API báo capability gap.

**Gate:** WindAgent app gửi task sửa scene thật, test runner thực trả kết quả, reopen đúng; reload/crash không duplicate asset; compiler/test fail được nhận đúng. Không yêu cầu cinematic pipeline Unity ngang Unreal ở v1.

## 21. FX17 — Skills, memory và beta tự cải tiến

**Owner:** memory/skills/evolution/evaluation + supervisor/isolation; reuse contracts, phải có persistence/wiring production.

### Task triển khai

1. Nối collector/retrieval/resolver vào run lifecycle thật, lưu evidence links/cost/outcomes đã redact; không thu private chain-of-thought.
2. Memory scope project/channel, revision/expiry/contradiction; source/app version thay thì revalidate. Một run thành công chỉ là evidence ban đầu.
3. Skills versioned cho COURSE steps, Blender normalization, Unreal rendering; required tools, input/output, permissions, tests, failure/recovery semantics. Skill không tự cấp quyền.
4. Candidate task tạo source worktree, tự sửa/build/test/commit trong beta scope; tự chạy beta chỉ trong boundary đã xác minh. OS identity/ACL/VM hoặc broker cần thử với GUI/GPU; same-user folders không gọi là isolation mạnh.
5. Trusted budget/credential broker giới hạn request của beta; candidate không sửa limit chung, stable data, grader hoặc promotion records. Native GUI boundary yếu thì ghi giới hạn và giữ thử nghiệm có giám sát cho phần đó.
6. Build manifest ghim source SHA, binary/integration/skill/config hashes, dependency locks, schema plan và test evidence. Khoa test đúng artifact sẽ promote.
7. Evaluator baseline/regression/holdout cùng conditions; candidate không sửa oracle đang chấm. Auto beta activation được, stable promotion chỉ authenticated user action.
8. Promote drain/checkpoint tasks, atomic pointer/health check, rollback last-good; pin running work/recorder, không hot patch. Schema rollback nói rõ data loss nếu có.
9. Learning/evolution budget trong total cap, bounded retries/no-progress, không tự sinh vòng học vô hạn.

**Gate:** một bug tái lập từ COURSE/FILM được beta sửa, evidence độc lập xác nhận; candidate sai bị reject; protected-write test chứng minh boundary; Khoa promote đúng digest; activation failure rollback được. Không giả security PASS chỉ bằng policy enum test.

## 22. FX18 — Cài đặt, nâng cấp, backup và runbook

1. Bundle desktop/host/router/recorder/bridges và runtime dependencies thực; phát hiện app ngoại vi thiếu, không bắt user cài Rust để chạy WindAgent.
2. Installer user-scope, paths Unicode/spaces, first-run, update và uninstall lựa chọn giữ dữ liệu. Packaging manifest ghi hashes/build/dependencies; chưa có Authenticode thì ghi unsigned private build, không chặn prototype cá nhân vì thiếu chứng thư thương mại.
3. Release verification trusted manifest/root-of-trust phù hợp phát hành cá nhân; checksum không xác minh publisher nếu manifest cũng bị attacker đổi.
4. Upgrade thử từ một release thật sang candidate thật; kill ở các checkpoint activation trong test environment; schema health check và rollback tương thích.
5. Backup/restore DB/artifact refs/project snapshots đang có task; unknown external effect vẫn unknown sau restore; credential reauth theo OS scope, không export key plaintext.
6. Retention giữ referenced video/assets/candidates, disk ceiling, diagnostic bundle redact, runbook quota/login/engine version/recording/disk/recovery.
7. Clean Windows user/VM install tests; VM không hỗ trợ GPU không thay native capture/render tests trên máy Khoa.

**Gate:** cài app, nhập key, chạy goal, COURSE/FILM artifacts; upgrade/rollback/restore thật; uninstall không xóa project ngoài scope. Full regression có kết quả cuối, không timeout rồi coi pass.

## 23. FX19 — Coding benchmark và nghiệm thu sản phẩm

Đây là quá trình đo từ FX02, không phải sửa cuối cùng “thêm benchmark là ngang Codex”.

### Hai lớp đối chứng

- Product comparison: WindAgent/model Khoa chọn vs các bản Codex/Claude CLI đang dùng, cùng task/repo/environment/budget/time rules; kết quả gồm cả model và harness.
- Harness comparison: cùng model/provider/settings nếu các công cụ hỗ trợ; thiếu điều kiện thì ghi không đối chứng trực tiếp, không suy nguyên nhân từ score đơn lẻ.

### Cách làm

1. Tạo 12 pilot tasks từ FX00; nhóm bug fix, feature, multi-file refactor, tests, command failure, resume, repo mới. Mỗi task có oracle độc lập và starting SHA sạch.
2. Chạy baseline hiện có trên số task đủ trong budget; lỗi wiring/provider được tách khỏi model/task failure. Không dùng fixture model để đo coding quality.
3. Mỗi cải tiến chạy affected regression trước, giữ regression cũ cố định; tập mở rộng có holdout không lộ cho candidate. Không thay hết task cũ sau mỗi lần vì mất khả năng đo regression.
4. Báo success, manual interventions, false-success, token/total cost kể cả failed attempts, wall time, recovery, patch quality. So sánh paired per-task; report sample size/variance.
5. Tối thiểu đề xuất cho v1 cá nhân: ≥80% trên task set cá nhân đã chốt, không data-loss/false-success nghiêm trọng; đây không chứng minh ngang toàn diện.
6. Chưa có budget/credential đối chứng Codex/Claude thì ghi NOT_RUN, không dùng kết quả model benchmark trên mạng thay agent benchmark của mình.

### Final gate

- Coding live thực từ desktop, correctness/recovery/resource gates đạt.
- COURSE-01 và FILM-01 có artifact/source project hoàn chỉnh, user review đúng phần cần duyệt.
- 1080p60 native đạt; 1600p60 có support verdict riêng theo bằng chứng.
- Scheduler/credential/budget/update/backup đạt trong scope công bố.
- Unity/evolution hoặc capability chưa xong được đánh dấu experimental/disabled, không nhận nhãn production toàn hệ thống.
- Full workspace regression có verdict cuối và các native gates cần thiết không BLOCKED; exceptions nếu có phải nêu capability nào không phát hành.

## 24. Schema, migration và compatibility cần lập trước khi code

Các record sau là vocabulary đề xuất. Ưu tiên mở rộng table/owner hiện có; không tạo table trùng chỉ vì tên khác.

| Nhóm | Record tối thiểu | Trường và invariant cần có |
|---|---|---|
| Task execution | Goal submission/task attempt | goal, workspace, session/turn mapping, config pins, state revision, lease generation, outcome refs |
| Control idempotency | Command receipt | principal/channel + method/key + payload digest, task ID/response; same key different payload conflict |
| External effect | Operation/receipt | intent digest, external ID, effect state, artifacts, reconcile strategy; UNKNOWN không biến thành retryable Failed |
| Recording | Recording/segment/take | target, media profile, binary pin, durable paths/digests, timeline, finalized/verified flags |
| Course | Episode/chapter revision | script/code/checkpoint/take references, selected take; sửa script không đổi take cũ |
| Film | Asset/shot revision | asset source/API ID, .blend/export/project refs, camera/frame range/FPS/preset pins |
| Schedule | Schedule/occurrence | timezone/trigger/lease/unique occurrence/budget/grants/misfire policy |
| Budget | Reservation/settlement | request/attempt/channel scope, pricing revision, upper bound/actual/unknown; settle once |
| Evolution | Candidate/promotion | source SHA/artifact digest/evidence/schema compatibility/user acceptance identity |

Mỗi migration phải có tests mở DB cũ → migrate → đọc/chạy tiếp dữ liệu; backup/restore trên copy; rollback binary chỉ dùng nếu schema backward compatible. Không gọi xóa database là migration thành công. Schema mới cùng request protocol version cần compatibility tests giữa app và host cũ/mới trong phạm vi upgrade hỗ trợ.

## 25. Chiến lược kiểm thử và điều kiện dừng

### 25.1. Các tầng evidence

| Tầng | Chứng minh được | Không chứng minh được |
|---|---|---|
| Unit/contract | Logic/state/schema với inputs kiểm soát | Có OS/app/provider thực |
| Production wiring offline | Entry point/executor/persistence thật, model có thể scripted | Model live làm tốt nhiệm vụ |
| Native integration | OS/app/media backend thật và output đúng | Toàn workflow hoàn thành |
| Live provider | Model/protocol/quota/cost trên tài khoản thật | Mọi task hoặc mọi ngày provider ổn |
| Workflow acceptance | COURSE/FILM cụ thể từ đầu đến cuối | Mọi nội dung video/scene hoặc parity toàn diện |

Report giữ từng cột. Gate cần native thì native NOT_RUN/BLOCKED không được tính Completed. Đóng một phần phải nói rõ phần đã xong.

### 25.2. Test commands

Không viết danh sách target đoán rồi yêu cầu Codex chạy. FX00 lấy tên bảy target/59 tests từ `TEST_EVIDENCE.jsonl`. Với test mới, đăng ký đúng crate/integration test path, chạy `--list` để kiểm filter thực trước dùng lệnh nghiệm thu. Chọn focused tests theo diff; reuse existing gate khi oracle thực sự khớp requirement.

Build/test dài chạy background có log/timestamp và polling; timeout tổng phải đủ compile và target runtime dự kiến. Timeout là trạng thái riêng, cần log last activity/process để phân biệt chậm với deadlock. Không tắt timeout toàn cục hay bỏ test treo chỉ để hoàn thành báo cáo.

### 25.3. Gói phải dừng khi nào?

- Sửa owner/contract ngoài scope cần thiết kế lại: ghi delta và task phụ thuộc, không âm thầm rewrite kiến trúc.
- Thiếu API credit/credential/native app: kết thúc phần offline có evidence, phần live ghi blocked; tiếp tục task độc lập nếu còn.
- Budget cap/unknown price không đủ bound: không mở paid request mới; giữ run/reservation để reconcile.
- Có nguy cơ đè user changes: dừng đúng resource, giữ patch/worktree, không reset để né conflict.
- Một action ngoại vi không rõ effect: reconcile hoặc needs_attention; không chạy lại vì muốn làm report xanh.
- Engine/driver không đáp ứng profile: ghi capability gap và mức đã đo; không hứa 1600p60 dựa trên 1080p60.

### 25.4. Mốc nghiệm thu

| Mốc | Gói cần đạt | Artifact đánh giá |
|---|---|---|
| A — Coding qua control | FX00–02 | Repo sample + patch/tests + live request evidence |
| B — Coding qua app | FX03–04 | Desktop build + task video ngắn + artifacts |
| C — COURSE dùng được | FX05–10 | Bài 10–15 phút, code/script/takes, native media report |
| D — Tự chạy dài | FX11 | Schedule/recovery/resource evidence |
| E — FILM dùng được | FX12–15 | Meshy asset/.blend/Unreal project/frame sequence/phim |
| F — Mở rộng và release | FX16–19 theo scope | Native Unity nếu dùng, beta/promotion, installer và scorecard |

Không cần chờ Unity hoặc chứng thư phát hành thương mại mới dùng COURSE/FILM cá nhân. Ngược lại, không được bỏ provider/media/native gates chỉ vì unit tests xanh.

## 26. Batch triển khai đầu tiên: FX01 chi tiết theo PR

Batch này làm ngay sau FX00, không chờ Meshy/Blender/Unreal.

| PR đề xuất | Thay đổi | Test kết thúc |
|---|---|---|
| FX01-A | Typed goal submission, mapping session/turn/task, protocol compatibility | Payload invalid/replay/conflict; goal persisted |
| FX01-B | Durable enqueue/outbox + background dispatcher gọi facade coding có sẵn | Sau ack goal không mất; restart trước worker claim vẫn chạy đúng |
| FX01-C | Execution attempt/lease/outcome + production tool executor/verification | Goal scripted tạo file thật, command thật; verifier fail không Completed |
| FX01-D | Multi-client IPC + fast control ack | Client giữ pipe không chặn health/cancel; queue bound |
| FX01-E | Pause/cancel/terminate semantics + durable idempotency/race fixes | Cancel-vs-complete, same key concurrent, stale worker result |
| FX01-F | Restart/reconnect/end-to-end evidence | Kill test host tại checkpoints, no duplicate verified effect |

Thứ tự này có thể gộp PR khi thay đổi nhỏ và dễ review, nhưng không gộp cả GUI/provider/media vào một PR khổng lồ. FX01-A phải phát hiện phần model/task hiện có để reuse; không thiết kế task store mới trước khi biết owner.

## 27. Prompt giao Codex triển khai từng gói

Copy prompt dưới, thay `CURRENT_FIX` mỗi lần. Lần đầu dùng `FX00 + FX01`. Giao tài liệu này cho Codex trong repo Windows. Prompt cho phép sửa source trong worktree phát triển riêng, khác prompt audit trước vốn read-only.

```text
Bạn triển khai WindAgent theo WindAgent_Feature_Remediation_Plan_eea879a_v2.md.

CURRENT_FIX = FX00 + FX01
ORIGINAL_BASELINE = eea879a907ae3d9da6d950d2861a6762ac7fcb32
MỤC TIÊU = goal qua control thực sự chạy CodingLoop, tool executor và verifier,
không chỉ đổi trạng thái session. Chưa triển khai tất cả gói trong lượt này.

NGUỒN AUDIT LOCAL
D:\code_ca_nhan\WindAgent\product-audit-eea879a-independent-20260920\
  SUMMARY_FOR_CHATGPT.md
  CAPABILITY_MATRIX.csv
  FINDINGS.md
  TEST_EVIDENCE.jsonl

1. Đọc audit và AGENTS/owner docs ở repo thực tế. Xác nhận SHA/dirty state.
   Nếu path audit không tồn tại thì báo rõ, dùng phần tóm tắt được cung cấp và
   source inspection có mục tiêu; không bịa evidence hoặc yêu cầu audit lại toàn bộ mặc định.

2. Không thay đổi/reset/clean/stash working tree của Khoa.
   Tạo hoặc tiếp tục integration worktree/branch bắt nguồn đúng eea879a.
   Gói sau lấy candidate đã nghiệm thu của gói trước làm base.
   Không cherry-pick thay đổi uncommitted hoặc chuyển sang HEAD mới một cách ngầm định.

3. Ghi file đã đọc full/partial và trace đường CLI coding/control/session/turn.
   Tìm facade/repository/scheduler thật để reuse. Paths/symbols trong kế hoạch là
   điểm bắt đầu; xác minh trước sửa. Path/DTO mới ghi rõ PROPOSED rồi cập nhật docs.

4. Triển khai CURRENT_FIX tuần tự theo task/gate trong tài liệu.
   Cho phép sửa source, thêm migration/protocol compatibility và tests có ý nghĩa
   trong scope trên worktree riêng. Không refactor toàn repo, không làm GUI/native
   integrations khác nếu không là dependency cần thiết của gói hiện tại.

5. Với FX01: dựng typed goal submit -> durable enqueue -> background CodingLoop
   -> real filesystem/process tool execution -> independent verifier -> durable outcome.
   Scripted model được dùng để test plumbing nhưng không gọi đó là live coding PASS.
   TaskStart đổi enum/session state không đủ. Không bypass execution policy để tạo file.

6. Chứng minh: same key same payload replay; same key different payload conflict;
   concurrent submit không tạo hai task; client A giữ pipe vẫn có client B health/cancel;
   cancel/completion race; host crash-resume; UI client reconnect; verifier fail không Completed.
   Test external UNKNOWN không blind replay. Không đòi exactly-once với upstream không hỗ trợ.

7. FX00 lấy tên 7 targets/59 tests từ audit log; giữ regression seed.
   Full workspace timeout 64s trước đây là INCOMPLETE. Chạy bằng runner background có log,
   polling và timeout theo stage/target; phân biệt compile/lock/deadlock.
   Không đặt timeout vô hạn, không xóa test/hạ assertion để PASS.
   Exit 0 phải kèm tests_run; filter 0 tests không phải verification.

8. Không đọc/in secrets, không gọi paid API trong FX00/FX01.
   Provider live thuộc FX02 và chỉ chạy theo budget đã xác minh.
   Test trên repo/process của test run, không kill app hoặc sửa project user đang dùng.

9. Cập nhật owner docs, schema/catalog cần thiết và ledger dưới
   artifacts/product-remediation/<fix-id>/<run-id>/.
   Không sửa report audit cũ. Giữ fixture/native/live/workflow status riêng.

10. Tự chạy focused tests và regression cần thiết, sửa các lỗi do thay đổi gây ra.
    Nếu blocked thật, nêu nguyên nhân, evidence, phần đã làm và next action cụ thể;
    tiếp tục phần độc lập trong CURRENT_FIX nếu có. Không hỏi lại routine choices đã có scope.

11. Kết thúc với:
    - Base/candidate SHA hoặc uncommitted status đúng thực tế.
    - Files read/changed; behavior trước/sau; schema/protocol impact.
    - Commands thực chạy, exit/test_count, log paths, test/native/live status.
    - Artifact/hash/independent oracle; known gaps; rollback.
    - Verdict CURRENT_FIX, không production-ready toàn hệ thống.
    - Task tiếp theo có dependency đã đạt.
    Không push/publish/promote stable trong nhiệm vụ này.
```

### Khi chuyển gói

Thay CURRENT_FIX và mục tiêu/acceptance theo gói trong tài liệu; giữ các quy tắc về worktree/evidence/budget. Với FX02 trở đi, cấp ngân sách live theo ledger và capability cần test; không giữ câu cấm paid FX00/FX01 cho mọi gói, cũng không hiểu $20 là quyền chi vô hạn cho các provider khác. Khoa duyệt stable artifact theo FX17, không phải mỗi thay đổi code routine.

## 28. Kết luận phạm vi

Ưu tiên sửa **đường chạy thật** trước, rồi mỗi backend native, cuối cùng ghép workflow và release. Sau mỗi gói phải có hành vi mới người dùng/kiểm thử độc lập quan sát được. 59 test PASS là regression baseline có ích; nó không làm giảm khối lượng triển khai browser, desktop, media và engine còn thiếu.

Không cần chờ thêm thông tin để bắt đầu FX00/FX01. Dữ liệu Google/xKiro/Meshy, audio/style phim và app versions sẽ được lấy khi đến gate phụ thuộc. Nếu Khoa đính kèm bốn file audit, có thể siết task và test mapping chính xác hơn mà không phải thay lại toàn bộ hướng triển khai.

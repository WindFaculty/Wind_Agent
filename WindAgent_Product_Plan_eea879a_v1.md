# WindAgent — Kế hoạch sản phẩm cá nhân v1

Baseline cố định: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`.

Ngày lập: 20/09/2026, múi giờ Việt Nam. Chủ sản phẩm và người duyệt stable: Trần Xuân Khoa.

Trạng thái: kế hoạch phát triển có căn cứ từ source đã đọc; CHƯA triển khai và CHƯA nghiệm thu runtime Windows trong phiên phân tích này. Các ngưỡng chất lượng dưới đây là mục tiêu đề xuất, không phải số đo hiện có. Thông tin tài khoản/quota/model chưa kiểm chứng được ghi rõ.

## 1. Kết quả cần đạt

WindAgent trở thành ứng dụng desktop trên Windows 11 để Khoa dùng trực tiếp, chạy local, lưu credential sau lần nhập đầu, tự thực hiện công việc trong phạm vi và ngân sách đã cấp. Hai workflow quyết định lộ trình:

1. **COURSE:** từ đề cương bài học về xây agent từ số 0 → chuẩn bị code và kiểm thử → thao tác VS Code thật theo kịch bản → ghi hình → kiểm tra và xuất video, mã nguồn, tài liệu đi kèm.
2. **FILM:** từ brief phim 3D → storyboard/shot list → model qua Meshy API → chỉnh sửa/chuẩn hóa trong Blender → scene/camera/animation trong Unreal → render → kiểm tra và xuất phim cùng project có thể sửa lại.

Coding là năng lực nền tảng của cả hai workflow. “Ngang Codex và Claude CLI” được giữ là mục tiêu đối chứng, nhưng chỉ được kết luận trên tập nhiệm vụ, phiên bản, model, budget và kết quả đo cụ thể. Không thể bảo đảm ngang chất lượng của hai sản phẩm chỉ bằng kiến trúc hoặc số lượng worker.

### 1.1. Những quyết định đã chốt với người dùng

| Nội dung | Quyết định |
|---|---|
| Người dùng đầu tiên | Khoa; chưa làm SaaS, tài khoản nhiều người hoặc thanh toán |
| Nền tảng | Windows 11 + ứng dụng desktop; giữ CLI làm công cụ kỹ thuật/automation |
| Credential | Nhập một lần, lưu bằng cơ chế bảo vệ của OS; không lưu plaintext vào repo |
| Stable/beta | App đã build là stable; agent tự sửa source trong beta, dùng Git/version; Khoa quyết định dùng bản beta hoặc yêu cầu sửa |
| Browser | Edge, tài khoản Google riêng, người dùng tự đăng nhập lần đầu |
| Capture | Sàn nghiệm thu 1920×1080, 60 FPS; mục tiêu thêm 2560×1600, 60 FPS |
| Provider | Google và xKiro; danh sách model xKiro là yêu cầu cấu hình, chưa phải capability đã xác minh |
| Ngân sách | xKiro tổng $20 cho chiến dịch kiểm thử; quota Google phải xác định theo project/model |
| Tải | 2–3 task; 3–5 worker tùy nhiệm vụ, điều tiết theo quota và tài nguyên |
| Vận hành | Giao nhiệm vụ rồi agent thực hiện độc lập; có lịch chạy trong sản phẩm |
| Baseline | Phát triển tiếp từ eea879a, không tự chuyển sang HEAD khác |

### 1.2. Giả định làm việc để không chặn kế hoạch

- 3–5 worker được hiểu là **pool toàn máy ban đầu**, không phải mỗi task có riêng 5 worker. Mặc định 3, trần 5; master/reviewer cũng phải tính vào số request đang gọi model.
- Bản đầu của COURSE có hình ảnh, chapter markers và nội dung lời dẫn; chưa coi TTS là điều kiện phát hành. Thiết kế hỗ trợ mic và system audio độc lập; Khoa cần chốt cách thu lời giảng trước buổi nghiệm thu âm thanh.
- FILM đầu tiên là clip ngắn có 1 scene, 1–2 asset chủ đạo, 2–3 shot và chuyển động đơn giản; chưa mặc định phải có nhân vật nói, lip-sync, cloth/hair simulation hoặc facial animation.
- Unity vẫn có milestone integration thật, nhưng không nằm trên critical path của FILM dùng Unreal. Không buộc asset đi qua cả Unity rồi Unreal khi không có nhu cầu.
- $20 là phí kiểm thử xKiro, không bao gồm Meshy credit, subscription đối chứng, mua plugin/asset hay phí phát triển AI bên ngoài WindAgent. Không tự lấy budget xKiro bù các khoản này.
- Bản dùng cá nhân không phải chờ chứng thư Authenticode thương mại. Vẫn cần kiểm tra digest, nguồn build và quyền promote; ký phát hành công khai là hạng mục riêng.

Các giả định này hiển thị trong UI/config và được đổi theo lựa chọn người dùng; chúng không phải quyền được tự tiêu tiền hoặc publish sản phẩm ra ngoài.

## 2. Phạm vi khảo sát và tính trung thực

### 2.1. Đã đọc

Phiên trước đã đọc file Markdown đính kèm, metadata/danh sách thay đổi commit, `Cargo.toml`, source desktop shell, browser adapter, inventory và acceptance mapping. Phiên này đọc tiếp:

| Source tại eea879a | Phạm vi đọc | Kết luận được phép rút ra |
|---|---|---|
| `README.md`, `ARCHITECTURE.md` | Toàn bộ | Bản đồ owner và thiết kế công bố; không phải bằng chứng runtime |
| `WindAgent_Target_Architecture_v1.md` | Các phần hiển thị về sản phẩm, boundary, evolution, acceptance; chưa review hết từng dòng | Định hướng cũ để đối chiếu; quyết định mới của Khoa ưu tiên hơn |
| `runtime/wind-runtime/Cargo.toml` | Toàn bộ | Integration/capture/memory/skills/evolution/evaluation xuất hiện trong dev-dependencies của crate này |
| `runtime/wind-runtime/src/composition/mod.rs`, `tooling.rs` | Toàn bộ | Có CodingLoop, tool pipeline, verifier, working set và mutation gate được wiring |
| `runtime/wind-runtime/src/composition/providers.rs` | Phần composition chính, chưa toàn bộ đuôi file | Có route qua router và đường gateway legacy; adapter match đã xem gồm OpenRouter/Scripted |
| `services/router/wind-router/src/production.rs` | Khoảng 22.000 ký tự đầu, chưa hết file | Router config, credential pool, giới hạn retry owner, static catalog và validation |
| `apps/host/src/main.rs`, `lib.rs` | Toàn bộ | Host mở runtime, serve named pipe; vòng accept đang xử lý một connection đến khi đóng |
| `runtime/wind-runtime/src/control/mod.rs`, `handler.rs` | Toàn bộ | Control handler đang ánh xạ task lifecycle vào session facade; cache idempotency tại lớp này ở memory |
| `integrations/capture/src/lib.rs`, `README.md`, `compatibility.md`, `src/segments/container.rs` | Toàn bộ | Capture công bố CONTRACT; container WSEG là framing tự định nghĩa |
| `integrations/capture/src/worker/mod.rs` | Khoảng 11.000 ký tự đầu | State/receipt/idempotency và store port; chưa review đầy đủ worker |
| Desktop integration `src/lib.rs`, `src/bridge.rs` | Toàn bộ | DesktopBridge là port; chưa chứng minh backend UI Automation thật |
| Browser `src/backend.rs` | Toàn bộ | Backend port/fixture; thao tác Type chưa nhận nội dung trong chữ ký interact |
| Plugin host `src/plugin.rs` | Production logic và phần lớn tests | ensure_running tại registry thay đổi state; file này chưa thực hiện spawn OS |
| Unity/Unreal `README.md`, `compatibility.md` | Toàn bộ | Cả hai công bố contract/fixture; editor thật chưa chạy theo tài liệu |
| `results_f18.json` | Đọc actual/attempt_results của cả 8 case | Cả 8 PASS có phạm vi contract; không có WGC/WASAPI/GPU/file media thật được chứng minh |
| `suite_summary.json` | Đối chiếu metrics | Báo cáo ghi 168 tổng, 159 PASS, 9 BLOCKED; chưa audit toàn bộ evidence |

Chưa có checkout repo đầy đủ trong workspace này; chưa chạy build/test/benchmark/live API hoặc mở VS Code/Blender/Unreal trên máy Khoa. Không tuyên bố “đã đọc toàn bộ codebase”. Hai đường dẫn phỏng đoán `AGENTS.md` ở root và một số file backend/worker trả 404; chỉ có nghĩa đường dẫn đó không truy xuất được, không chứng minh không có hướng dẫn hoặc implementation ở vị trí khác.

### 2.2. Phát hiện ảnh hưởng trực tiếp đến kế hoạch

**FND-01 — Wiring sản phẩm chưa được chứng minh.** Nhiều capability có mặt ở dev-dependencies của runtime. Điều này không chứng minh chúng không thể chạy ở bất kỳ executable nào, nhưng bác bỏ việc mặc định “test pass nên desktop gọi được”. WP00 phải lần theo mọi production registration và executable, ghi rõ đoạn dây nối còn thiếu.

**FND-02 — Task control chưa chứng minh có execution thật.** Trong handler đã đọc, TaskCreate tạo session, TaskStart gọi sessions.start; chưa thấy ở đây đường submit nội dung nhiệm vụ → CodingLoop. Phải trace tiếp session handler/worker/CLI trước khi chốt missing implementation. Gate bắt buộc dùng app submit goal tạo ra patch có kiểm thử.

**FND-03 — Host có rủi ro chặn control.** Vòng accept gọi serve_connection đồng bộ, connection có vòng recv/respond. Cần thử một client giữ kết nối cùng client health/cancel thứ hai. Nếu bị chặn, sửa bounded multi-client servicing; không đổi sang concurrency không giới hạn.

**FND-04 — Idempotency lớp control chưa đủ.** Cache key gồm method + idempotency key, chưa kèm payload digest và nằm trong memory. Cần test cùng key khác payload, restart, emergency-stop ordering; không phủ nhận idempotency ở các lớp sâu chưa đọc. Response replay không được chạy lại side effect hoặc hồi sinh task đã dừng.

**FND-05 — Recording chưa phải đầu ra video thực.** `container.rs` dùng magic WSEG; decode ở đây kiểm framing/header, không giải mã H.264/HEVC/AV1. Nối payload đơn thuần không chứng minh mux/remux chuẩn. `results_f18.json` nói rõ dùng fixture và InMemorySegmentStore. Cần WGC/WASAPI/encoder/muxer thật, persistent segment store và decoder ngoài WindAgent.

**FND-06 — Plugin lifecycle cần OS implementation.** ensure_running trong file registry chỉ đặt enum Running. Kế hoạch phải kiểm tra process launcher/handshake/watchdog ở toàn repo, không chỉ thêm binary_hash vào manifest rồi coi là đã có plugin process.

**FND-07 — Browser cần sửa contract thực dụng.** Nội dung nhập text cần được biểu diễn; download có hiệu ứng ghi file phải được policy/lease/receipt xử lý. Không giả định website nào cũng cung cấp server oracle hoặc idempotency key. Submit không rõ kết quả phải reconcile bằng bằng chứng thực có, nếu thiếu thì UNKNOWN/needs_attention.

**FND-08 — Multi-model/provider mới cần validation.** production config hiện kiểm duplicate provider và dùng builtin catalog. Phải xác minh khả năng khai báo nhiều model cùng xKiro; nếu cần sửa, tách provider identity, instance, model, credential và quota scope. Không tạo provider giả để nhân quota hoặc lách kiểm soát.

**FND-09 — Meshy/Blender/VS Code bridge chưa được khảo sát toàn repo.** Không thấy trong workspace manifest đã đọc ở lượt trước; coi là integration dự kiến mới, WP00 tìm thực tế rồi quyết định tạo hoặc mở rộng. Chưa được kết luận hoàn toàn không tồn tại.

### 2.3. Cách ghi kết quả mới

Không ghi một PASS tổng thay cho mọi tầng. Mỗi requirement có:

```text
implementation: absent | contract | wired | native
static_review: inspected | partial | not_read
contract_test: pass | fail | not_run
native_test: pass | fail | blocked | not_run
workflow_acceptance: pass | fail | partial | not_run
evidence: commit + command + test_count + environment + artifact + oracle
```

Giữ nguyên báo cáo cũ làm lịch sử. Tạo report mới và ghi rõ claim nào được hạ/giới hạn phạm vi. Không sửa status để đạt 168/168. Một test exit 0 nhưng chạy 0 case không được làm evidence cho requirement.

## 3. Định nghĩa “hoàn chỉnh cho Khoa”

### 3.1. COURSE-ACCEPT-01

Input: đề cương bài “Từ chương trình đầu tiên đến agent loop có tool và state”, repo mới, provider profile, template quay.

Output bắt buộc:

- Video bài giảng 10–15 phút hoặc thời lượng Khoa duyệt; 1080p60 thật, không chỉ metadata 60 FPS.
- VS Code hiện đúng từng bước: tạo file, viết code, chạy test, sửa một lỗi có chủ đích, chạy demo; terminal có kết quả thật.
- Repo trước/sau và checkpoint mỗi chapter; lệnh tái tạo môi trường; test độc lập; không giấu code sai sau video đẹp.
- Script/chapter markers, lời dẫn dạng văn bản; mic/system audio nếu bật. Có thể pause, sửa phần chưa quay, quay lại một đoạn, xuất take đã chọn.
- Khi provider hết quota hoặc UI đổi bất ngờ: dừng automation tại checkpoint, giữ recording/take đúng policy và giải thích chỗ đang chờ. Không tự quay cảnh khác để “lấp thời gian”.
- Kill renderer rồi mở lại không mất host job; một lần gián đoạn recorder được báo mất bao nhiêu media, đoạn cũ vẫn giải mã được.

### 3.2. FILM-ACCEPT-01

Input: brief clip 30–60 giây, style reference do Khoa cấp, asset budget, shot list được ghim phiên bản.

Output bắt buộc:

- Ít nhất một asset thực tạo qua Meshy API trong lần nghiệm thu live, có task ID và nguồn gốc. Các lần phát triển có thể dùng asset local hợp lệ để tiết kiệm credit.
- `.blend` với thay đổi thực: scale/orientation, material, lighting/animation hoặc hiệu ứng theo shot. Reopen file kiểm tra được.
- Unreal project với asset đã nhập, camera cuts/Level Sequence và thiết lập render có thể chạy lại.
- Phim cuối không có UI editor, frame sequence/master và bản MP4 để xem; số frame, thứ tự, camera và duration đúng shot list.
- Thay một asset hoặc sửa một shot chỉ rebuild/render phần bị ảnh hưởng; không tạo lại asset trả phí vô cớ.
- Crash giữa Meshy polling/Blender save/render frame phải khôi phục theo external task ID/checkpoint/frame manifest; không blind retry thao tác tốn tiền.
- Khoa duyệt visual theo rubric: asset liên tục giữa shot, không thiếu texture, không lỗi xuyên vật thể rõ rệt, ánh sáng/chuyển động/camera đúng brief.

Cấu hình xuất phim ban đầu là 1920×1080/60 theo sàn người dùng yêu cầu, nhưng **offline render không cần tạo 60 frame trong một giây thực**. Nếu Khoa chọn phong cách 24/30 FPS cho phim thì đó là profile phim riêng, không hạ tiêu chuẩn recorder 60 FPS.

### 3.3. CODING-ACCEPT

Khả năng tối thiểu: đọc repo, tìm định nghĩa/callers, sửa nhiều file đúng scope, terminal có timeout và cancellation, test/debug/repair, git diff/worktree, resume, context compaction, tool replay an toàn, giải thích kết quả có evidence.

Hai phép so sánh khác nhau:

1. **Chất lượng sản phẩm thực tế:** WindAgent với các model Khoa chọn so với phiên bản Codex/Claude CLI đang dùng, cùng task/repo/giới hạn thời gian và điều kiện truy cập. Kết quả phản ánh cả model lẫn harness.
2. **Chất lượng harness:** cùng model, endpoint, token/wall budget nếu các công cụ hỗ trợ. Không ép được cùng điều kiện thì ghi không so sánh trực tiếp, không suy diễn model yếu thành lỗi orchestration hoặc ngược lại.

Khởi đầu 12 nhiệm vụ pilot, sau đó 20 nhiệm vụ regression/holdout nhỏ trong budget. Tập bao gồm bug fix, feature nhỏ, refactor, test repair, multi-file change, repo lạ, long-context/recovery. Khoa hoặc grader độc lập giữ acceptance; candidate không tự thay bài test chuẩn.

Mục tiêu nội bộ v1: tối thiểu 80% task set cá nhân đạt acceptance và không có lỗi nghiêm trọng về mất dữ liệu/false-success; đây là ngưỡng đề xuất, không đồng nghĩa ngang đối chứng. Báo paired result theo từng task, số lần người cứu, chi phí trên mỗi thành công, model/version, thời gian, token, các lần retry. Chỉ nói “tương đương trên tập đã đo” khi dữ liệu hỗ trợ; 12–20 task/$20 không đủ chứng minh ngang toàn diện.

## 4. Kiến trúc triển khai

Giữ Rust core và owner hiện tại. Không rewrite toàn repo; không xây framework phim thứ hai ngoài task/artifact/resource model đã có.

| Thành phần | Trách nhiệm |
|---|---|
| Desktop Tauri + UI TypeScript | Mission, task tree, timeline/take/shot, preview, approval, settings; không chứa model key hoặc SQL |
| Host | Durable tasks/workflows, scheduler, integration dispatch, event projection |
| Router | Một owner của model request, retry, quota, pricing, usage, credential resolution |
| Integration host | Policy/identity/version/resource check, launch/health/receipt/reconcile của app bridge |
| Recorder process | WGC → encoder → muxer/segments; WASAPI khi bật; không chờ model |
| App bridges | VS Code extension, Edge backend, Blender scripts/add-on, Unreal editor plugin/scripts, Unity C# extension |
| Supervisor | Start/stop, release selection, promote/rollback, independent emergency-stop |
| Artifact store | Video, frames, assets, projects/checkpoints, content hashes; DB chỉ giữ metadata/ref |

### 4.1. Điều khiển theo API kết hợp UI

Ưu tiên bridge/API để sửa trạng thái có cấu trúc và kiểm chứng; dùng UI Automation hoặc hành động màn hình khi cần tương tác/diễn giải giao diện. Khoa vẫn nhìn thấy VS Code/Blender/Unreal thật trong video. Không bắt model đoán từng tọa độ khi API đáng tin hơn.

| App | Đường chính dự kiến | Vai trò GUI và oracle |
|---|---|---|
| VS Code | Extension command allowlist, document edits, reveal/selection, terminal/test command | Mở đúng file, highlight/scroll; xác minh buffer version, file hash, diagnostics, test output |
| Edge | Persistent user-data directory riêng + backend Playwright/CDP được probe | Login lần đầu bằng tay; DOM + download artifact/receipt; chỉ một owner cho persistent profile |
| Windows apps | UI Automation COM patterns | Fallback visual cần window/PID/start identity, focus, DPI và observation revision mới |
| Blender | Python scripts/add-on theo phiên bản cài đặt; thao tác UI qua bridge khi cần | Save/reopen `.blend`, scene report, preview; API cụ thể cần xác minh tại WP00/WP10 |
| Unreal | Editor scripting/native plugin cho scene + Sequencer/Movie Render Queue | Scene/asset manifests, render frames, mở project lại; không coi screenshot viewport là phim final |
| Unity | C# editor extension, asset/scene operations | Scene reopen, Console errors, test runner, domain reload recovery |

API/bridge không được tạo lối bypass quyền. Script được sinh tự do chạy trong beta hoặc workspace được cấp quyền, tách với bridge command allowlist của stable.

### 4.2. Control plane và media plane

Video 60 FPS đi qua pipeline native liên tục. Vision model chỉ nhận observation theo sự kiện: trước thao tác không rõ, sau thay đổi quan trọng, hoặc khi kiểm tra lỗi. Khởi đầu ceiling quan sát định kỳ 1 frame/10 giây trong chế độ giám sát; idle không gửi frame, hành động thêm frame theo ngân sách. Con số này phải tune theo latency/quota, không phải tốc độ điều khiển cố định.

Model không quay video. Model giúp chọn hành động, giải thích cảnh, kiểm tra semantic; recorder/render engine tạo media. Tên omni/max không chứng minh model hoặc endpoint hỗ trợ ảnh/video.

### 4.3. Một owner của execution policy

WP00 phải trace quan hệ ToolPipeline hiện tại và ExecutionGate integration. Chọn một dispatch policy authority; giữ port/adapters chuyển tiếp khi cần, không duy trì hai ledger ra quyết định độc lập. Tool call từ coding, browser, app, skill đều có operation ID, effect class, request digest, resource lease và receipt. Không đánh đồng “một owner” với phải tạo một module khổng lồ.

### 4.4. Data contract cho hai workflow

Mở rộng tại owner hợp lý; các tên sau là thiết kế đề xuất, chưa phải symbol hiện có:

| Record | Trường chính | Invariant |
|---|---|---|
| WorkflowRun | goal, task IDs, config/model/skill/release pins, budget, checkpoint | Run có một trạng thái durable, child không tự hoàn thành parent |
| EpisodeRevision | chapters, code steps, script, prerequisites, expected results | Sửa script sinh revision; phần đã quay không âm thầm đổi |
| Take | chapter, recording ID, start/end markers, script/code digest, selected | Quay lại tạo take mới; không xóa take cũ mặc định |
| ShotRevision | asset refs, camera, frame range, FPS, render preset | Render ghim shot và asset revision |
| AssetRevision | source/provider job ID, files/hashes, scale, material/rig metadata | Asset gốc bất biến; chỉnh sửa tạo revision |
| ExternalOperation | effect state, external ID, request digest, reconcile strategy | UNKNOWN không bị tự chuyển thành FAILED để retry |
| ScheduledJob | trigger/timezone, pinned workflow, permissions, budget, missed-run policy | Dedupe occurrence và một lease thực thi |
| CandidateRelease | source SHA, artifact digest, dependency locks, evidence, schema plan | Promote đúng bytes đã test, không rebuild lặng lẽ |

## 5. Resource, lịch chạy và recovery

### 5.1. Admission ban đầu

| Resource | Policy khởi đầu |
|---|---|
| Task đang hoạt động | 2 mặc định, tối đa 3; task chờ quota vẫn có trạng thái nhưng không giữ worker slot vô ích |
| Worker pool | 3 mặc định, tối đa 5 toàn máy; reviewer/master tính riêng vào request limiter chung |
| Model HTTP in-flight | Bắt đầu 2 trên toàn hệ thống; tăng khi probe chứng minh quota/latency phù hợp |
| Input desktop | 1 writer trên interactive desktop; user takeover dừng input automation |
| Project/asset writer | 1 writer mỗi project hoặc asset lock theo khả năng engine; binary không text-merge |
| Persistent Edge profile | 1 owner; các task đăng nhập cùng tài khoản được serialize hoặc share explicit |
| GPU heavy | 1 Blender/Unreal heavy job; không chạy đồng thời hai engine nặng lúc record chưa qua soak |
| Recorder | 1 phiên mục tiêu ban đầu; encoder/headroom có admission và policy degrade rõ |
| Build lớn | 1 job build nặng lúc quay; giới hạn CPU/RAM, không coi worker count là CPU count |

Không cam kết “không bao giờ 429”. Kết quả cần đạt là tránh quá tải chủ động, xử lý 429 đúng, không busy retry, không mất task hoặc vượt ngân sách. Rate limiter dùng request/tokens theo scope thực tế, không chỉ semaphore.

### 5.2. Lịch trong WindAgent

Đây là tính năng sản phẩm cần xây, không tạo lịch ChatGPT cho người dùng trong phiên lập kế hoạch này.

- Lưu lịch vào DB, timezone mặc định `Asia/Ho_Chi_Minh`, lưu occurrence UTC và trigger gốc.
- Dedupe bằng `(schedule_id, scheduled_occurrence)`; restart không tạo hai task.
- Policy khởi đầu: không overlap cùng workflow/project; missed run chỉ chạy bản gần nhất một lần hoặc skip theo config, không bắn lại toàn bộ lịch quá hạn.
- Windows Task Scheduler hoặc login startup chỉ đánh thức host; host ledger là owner tạo task. Không có hai scheduler thực thi cùng công việc độc lập.
- Coding/headless có thể chạy nền nếu môi trường cho phép; GUI cần session đăng nhập đang mở và desktop usable. Máy khóa/sleep/offline → `WAITING_INTERACTIVE_SESSION`/`WAITING_NETWORK`/`MISSED`, không giả vờ click thành công.
- Không tự tắt khóa màn hình hay tự đăng nhập Windows. Việc wake máy/sleep policy là setting người dùng chọn.
- Scheduled job được cấp workflow scope, directories, model/profile, spend ceiling, deadline và retry/recovery từ lúc tạo. Chỉ hỏi khi vượt phạm vi này hoặc kết quả ngoại vi không thể xác minh.

### 5.3. Stable và beta chạy song song

Git khôi phục source đã version; **Git không rollback DB, video, asset chưa commit, browser cookie hoặc Meshy job đã trả phí**.

- Stable: release directory theo digest, config/data riêng, không trỏ executable vào `target/debug` của beta.
- Beta source: worktree riêng theo candidate, agent tự sửa/build/test/commit trong scope beta. Build artifacts và test data riêng; không `git reset --hard`/`clean` trên working tree của người dùng.
- Evaluator/supervisor và record promote do vùng tin cậy giữ; candidate có thể đề xuất source sửa chúng nhưng không thay bản đang chấm/chặn chính nó.
- Dữ liệu project dùng checkpoint/copy-on-write hoặc asset revision; project phim lớn cần Git LFS hoặc artifact snapshot, không đưa raw video vào Git thường.
- Boundaries thật cần OS identity/ACL hoặc sandbox/VM được kiểm chứng. Hai folder dưới cùng user không phải security isolation; beta cùng quyền user cũng có thể đọc credential cùng user.
- Khởi đầu: agent sửa source autonomously trong workspace beta, build/test dưới identity hạn chế; bridge GUI chạy qua broker có scope. Nếu UI/GPU không chạy với boundary mạnh, ghi chế độ “cách ly vận hành yếu”, chỉ thử GUI beta có giám sát cho đến khi tìm được boundary tương thích.
- Hai channel có DB/IPC/artifact/Edge profile namespace riêng. Dù chạy song song vẫn dùng bộ điều tiết ngân sách chung bên ngoài quyền ghi của candidate; khác channel không nhân $20 hoặc quota provider.
- Không cho stable và beta cùng ghi một `.blend`/Unreal project, cùng điều khiển chuột hoặc cùng ghi một profile Edge.
- Promote: Khoa duyệt candidate digest, supervisor kiểm evidence + compatibility, drain/checkpoint task nếu cần, atomic selection rồi health check; fail quay last-good. Không hot patch recorder đang quay.
- Rollback binary và rollback data là hai thao tác; nếu restore snapshot làm mất dữ liệu mới phải hiển thị phạm vi cụ thể trước khi áp dụng.

## 6. Provider, quota và budget

### 6.1. Vai trò model dự kiến

| Vai trò | Model người dùng yêu cầu | Điều kiện trước khi dùng |
|---|---|---|
| Agent/coder | `deepseek/deepseek-v4.1-flash` | Catalog endpoint, tool calling/replay/stream, giá và input/output limits đã kiểm |
| Agent/reviewer | `z-ai/glm-5.3-flash` | Cùng các probe trên; chưa mặc định model nào mạnh hơn |
| Vision/quan sát | `qwen/qwen3.8-omni-flash:free` | Probe nhận ảnh thật và mô tả đúng; availability/giá qua xKiro đã xác nhận |
| Vision/kiểm tra cảnh | `qwen/qwen3.8-max:free` | Không suy capability từ tên; nếu endpoint không nhận ảnh thì không xếp làm vision |
| Google | Chưa chốt model cụ thể | Project/model/tier, modality, quota và billing evidence |

Role router là config có version; không hardcode model trong orchestrator. Không tự đổi model khi thiếu capability mà không ghi vào run metadata. Google OpenAI-compatible endpoint có thể là đường probe trước, nhưng phải xác minh tool/stream/multimodal semantics; tính năng native/Live nếu cần có adapter riêng. Source hiện đọc không chứng minh Google adapter đã hoàn chỉnh.

### 6.2. Quota Google: chưa có số chính xác

Tài liệu Google yêu cầu xem active rate limits theo project/model/tier tại AI Studio; giới hạn áp dụng theo project, không theo từng key, và RPD reset lúc nửa đêm Pacific. Vì chưa xem project của Khoa nên **không ghi một con số RPM/TPM/RPD giả định là quota thật**. Reset phải dùng timezone có DST, không hardcode một giờ Việt Nam quanh năm. [Google rate limits](https://ai.google.dev/gemini-api/docs/rate-limits)

Lưu quota evidence gồm project alias không nhạy cảm, model, tier, RPM/TPM/RPD nếu có, reset zone, fetched/entered time, source. Phân biệt `provider_reported_remaining`, `locally_accounted_usage`, `unknown_external_usage`; nếu account dùng ở app khác thì counter local không phải remaining chính xác.

Khi daily exhausted: park tới reset hoặc route sang xKiro nếu còn budget và policy cho phép. Key khác cùng Google project không làm mới quota. Khi quota chưa biết: conservative admission, bounded retries và UI báo unknown.

Yêu cầu “dùng tới daily limit” không cho phép tự bật paid billing. Google chỉ dùng profile có chính sách chi phí Khoa đã chọn; mặc định kế hoạch chưa cấp ngân sách paid Google.

### 6.3. Quota và giá xKiro: cần dữ liệu tài khoản

Không đọc được trang pricing tài khoản bằng tra cứu công khai trong phiên này. Tên model do người dùng cung cấp được giữ nguyên để probe, không tự xác nhận có sẵn hoặc miễn phí. `:free` không đủ chứng minh request qua reseller không bị tính tiền/hạn mức.

Cần xác minh endpoint/base URL, protocol, model IDs, stream/tools/images, RPM/TPM/concurrency, pricing/cached-token pricing, usage reporting và scope quota. Chỉ lưu key qua UI/OS store, không gửi key vào báo cáo hoặc prompt.

### 6.4. Phân bổ $20 kiểm thử xKiro

| Hạng mục | Trần đề xuất |
|---|---:|
| Protocol/model capability probes | $1 |
| Coding pilot và sửa lỗi thực thi | $4 |
| Desktop/vision/Edge | $2 |
| COURSE live acceptance | $3 |
| FILM orchestration/vision acceptance | $3 |
| Regression/đối chứng nhỏ dùng WindAgent | $3 |
| Recovery/rate-limit/schedule live smoke | $1 |
| Dự phòng | $3 |
| **Tổng** | **$20** |

Đây là hạn chi, không phải dự báo chắc chắn đủ. Quota free Google giúp giảm chi nhưng không thay được các probe đúng provider. Phí chạy Codex/Claude đối chứng và Meshy không nằm trong bảng này; thiếu ngân sách thì báo đối chứng/live Meshy chưa chạy, không thay bằng kết quả giả.

Ledger chung: `settled + reserved_inflight + reserved_retry + unresolved_upper_bound ≤ 20 USD`. Ngừng cấp việc mới khi chạm $17 phần hoạt động; phần dự phòng dùng cho hoàn tất/recovery theo policy, không mở workload mới tùy ý. Nếu không có giá/usage đáng tin hoặc upper bound, dừng paid dispatch và ghi unknown. Không thể hứa hard billing cap chính xác khi provider tính phí không minh bạch hoặc key đang bị app khác dùng; cần budget phía tài khoản hoặc key riêng và đối soát số dư.

Reserve dựa trên input tokens, max output, image/video cost nếu có và pricing revision; không tính cached tokens hai lần khi provider báo input đã bao gồm cache. Retry, reviewer, vision và learner đều tính vào cùng budget. Deterministic/offline tests dùng trước; không trả tiền gọi model lại để kiểm một bug parser đã có wire fixture.

### 6.5. Credential và observation

UI nhập key → secret store/broker → UI chỉ giữ reference và trạng thái. Không đưa key vào command line, log, Git, screenshot hoặc model context. Test bằng secret giả có marker để xác nhận redaction. Browser Google account không phải Google API project credential; không nhập nhằng hai loại đăng nhập này.

## 7. Recording, tỷ lệ hình và phim 3D

### 7.1. Hai profile bắt buộc phân biệt

| Profile | Capture/output | Nghiệm thu |
|---|---|---|
| `course_1080p60` | 1920×1080 16:9 hoặc nguồn 16:9 downscale đúng tỷ lệ | Điều kiện đầu tiên để dùng COURSE |
| `desktop_1600p60` | 2560×1600 16:10 nguyên bản | Milestone riêng, chỉ SUPPORTED sau soak đúng máy |
| `film_1080p60` | Unreal render 1920×1080 theo shot frame range/FPS | Không yêu cầu viewport realtime đạt 60 FPS |

2560×1600 là 16:10. Không kéo dãn thành 1920×1080 16:9. Với bài giảng nên bố trí VS Code/vùng quay 2560×1440 hoặc 1920×1080 ngay từ đầu. Nếu lấy 2560×1440 từ full display thì tổng crop dọc là 160 pixel; đặt vị trí crop để không cắt nội dung quan trọng. Nếu giữ toàn bộ desktop 16:10 trong video 1080p thì scale thành 1728×1080, thêm 96 pixel mỗi bên; đó là lựa chọn hiển thị, không phải lỗi encoder.

Nguồn 2560×1600 có gần 1,98 lần số pixel của 1080p. Hệ thống phải probe GPU, driver, encoder và Windows build thực tế; tên GPU không đủ bảo đảm 1600p60 khi Unreal/Blender cũng chiếm tài nguyên.

### 7.2. Pipeline native đề xuất

WGC target cố định → GPU texture/conversion → encoder hardware đã probe → muxer chuẩn → segment file riêng + ledger trên đĩa → verify → export master/MP4.

WASAPI mic/system loopback đi track riêng, dùng clock/timestamp rõ và drift correction nếu cần. Media queue bounded; không đẩy raw frames vào event DB hoặc HTTP JSON. Ưu tiên giảm copy GPU→CPU, đo trước khi tối ưu.

Chọn container qua spike ngắn: mặc định thiết kế hướng tới từng segment MKV độc lập, có thể giải mã và remux/export bằng FFmpeg/libav. Nếu team chọn fMP4 thì phải có init segment, fragmentation và recovery evidence đúng chuẩn. Không đổi extension WSEG thành .mp4 để nghiệm thu.

Segment mặc định đề xuất 5 giây, keyframe phù hợp boundary, publish atomic sau finalize và flush theo policy. Crash chỉ được cam kết cho segment đã công bố bền vững; process crash và power loss là hai mức kiểm thử khác nhau. Không hứa không mất điện dữ liệu chỉ vì đã test kill process.

Encoder fallback dưới 1080p60 không được âm thầm coi thành công. Trước quay có thể chọn profile thấp hơn với thông báo; đang quay thì kết thúc take/đánh dấu degraded theo lựa chọn, giữ sàn nghiệm thu hoặc dừng.

### 7.3. SLO đề xuất cho máy Khoa

| Chỉ tiêu | Mục tiêu khởi đầu | Cách đo |
|---|---|---|
| Media decode | 0 lỗi decode ở mọi finalized segment và master | ffprobe + decode toàn file bằng decoder ngoài WindAgent |
| Resolution/FPS | Đúng profile, timestamps tăng và duration khớp | Stream/time-base/frame count + test motion marker |
| Frame drop | ≤0,5% trên soak 30 phút, không freeze bất thường >250 ms | Capture/encode counters + video test có frame marker; không coi frame tĩnh lặp là lỗi |
| Audio drift nếu bật | |A/V offset| ≤80 ms ở đầu/giữa/cuối soak | Flash/tone marker thật, track timestamp và waveform |
| Queue/memory | Không tăng vô hạn; có số peak/steady-state | Sampling RAM/VRAM/queue trên idle, coding, record, render |
| Crash tail | Finalized segment cũ còn đọc được; mất tail đo được, mục tiêu ≤segment 5 giây + flush đã đo | Kill recorder trên workspace test, reopen/recover/decode |
| Control response | health/pause/cancel acknowledgement p95 ≤500 ms | ≥100 control calls dưới tải; tách ack với effect thực sự dừng |
| Recovery view | Hiển thị restored/needs_attention trong ≤10 giây sau host sẵn sàng | Không tính thời gian app engine boot hoặc provider trả lời |

Các ngưỡng này được freeze sau baseline WP00/WP06; nếu không đạt thì sửa hoặc công bố giới hạn, không hạ ngưỡng lặng lẽ. Soak tăng 5 phút → 30 phút → 2 giờ khi stage trước đã ổn; không chạy lại hai giờ cho mỗi thay đổi UI nhỏ.

Ước lượng lưu trữ chỉ để admission: 20 Mb/s ≈9 GB/giờ, 40 Mb/s ≈18 GB/giờ, 60 Mb/s ≈27 GB/giờ trước audio/overhead. Đây không phải bitrate đã chọn; chọn theo độ rõ chữ và chuyển động trên sample. Cần chỗ cho segments + export tạm + backup, không chỉ file cuối.

### 7.4. Vì sao phim dùng render riêng

Unreal Movie Render Pipeline có chức năng render offline image sequence/movie; MRQ cho phép queue/preset/script. Kế hoạch dùng nó để tạo master phim, recorder để quay making-of hoặc thao tác editor. Nhờ vậy render một frame lâu hơn 1/60 giây vẫn có thể xuất phim 60 FPS đúng timeline. [Epic Movie Render Pipeline](https://dev.epicgames.com/documentation/en-us/unreal-engine/movie-render-pipeline-in-unreal-engine)

Meshy output không tự động là asset hoàn chỉnh cho mọi cảnh. Pipeline phải kiểm geometry, texture, scale, rig/animation khi cần. Hiệu ứng Blender không tự chuyển đầy đủ sang Unreal: shader nodes, compositor, geometry nodes, simulation cần bake/export theo loại dữ liệu hoặc tái tạo trong Unreal. WP10 lập compatibility matrix theo effect; không hứa “xuất FBX là giữ mọi hiệu ứng”. Chi tiết API/exporter phải probe trên phiên bản cài đặt vì tài liệu Blender không truy cập được trong phiên này.

## 8. Lộ trình theo phase và dependency

Mã `WP` là roadmap sản phẩm mới, không thay nghĩa các mã P/WA cũ. Mỗi phase cần PR/commit có phạm vi rõ và evidence gate; ước lượng lịch chỉ chốt sau WP00.

| Phase | Kết quả dùng được | Phụ thuộc |
|---|---|---|
| WP00 | Baseline/evidence/wiring map và technical spike decisions | eea879a |
| WP01 | Stable/beta workspace, dữ liệu, credentials và release baseline tách biệt | WP00 |
| WP02 | Google/xKiro/model catalog, quota và cost ledger dùng thật | WP00; WP01 cho secret/budget boundary |
| WP03 | Goal → worker → tool → verified artifact; control không bị chặn | WP00–02 |
| WP04 | App desktop dùng được hằng ngày cho coding | WP03 |
| WP05 | VS Code/Edge/desktop tương tác thật, có evidence và recovery | WP03–04 |
| WP06 | Recorder 1080p60 thật + durable segments/audio | WP01, WP03; UI hook WP04 |
| WP07 | COURSE pilot hoàn chỉnh, rồi profile 1600p60 | WP05–06 |
| WP08 | Scheduler, checkpoint/resume và chạy dài thực tế | WP03–07 |
| WP09 | Meshy job/asset pipeline có reconcile/cost | WP02–03 |
| WP10 | Blender chỉnh asset, save/reopen/export có kiểm chứng | WP05, WP09 hoặc asset local |
| WP11 | Unreal scene/sequence/render và FILM pilot | WP10; scheduler WP08 cho unattended |
| WP12 | Skill/memory và beta evolution có đánh giá độc lập | WP01, WP07–08; dùng thêm FILM evidence khi WP11 xong |
| WP13 | Unity native slice trên hạ tầng bridge đã ổn | WP05, WP10; ưu tiên sau FILM |
| WP14 | Release cá nhân v1, installer/upgrade/backup và đối chứng | WP07–08, WP11–12; WP13 riêng nếu chưa dùng Unity |

Thứ tự giao việc mặc định: WP00 → WP01 → WP02 → WP03 → WP04 → WP05 → WP06 → WP07 → WP08 → WP09 → WP10 → WP11 → WP12 → WP13 → WP14. Có thể làm WP06 spike hoặc WP09 asset fixture sớm nếu không tranh owner, nhưng không bỏ gate phụ thuộc.

### WP00 — Kiểm toán đường chạy và khóa baseline

**Mục tiêu:** biết chính xác đã có gì chạy được, còn gì chỉ là contract, còn dữ liệu nào thiếu.

**Thực hiện:**

1. Xác nhận repo/commit/dirty state; đọc AGENTS và owner docs thực sự tồn tại. Tạo audit worktree tách biệt, không đụng working tree hiện tại.
2. Cargo metadata/tree: tách normal/build/dev dependency; tìm production executable, integration registration, concrete implementations của trait và caller.
3. Trace một goal coding từ entrypoint thật qua session/turn/task, router, tool, verify, artifact. Truy riêng goal desktop, recording và engine; chỗ đứt ghi path/symbol.
4. Reconcile 168 case với test_count, oracle và tầng chạy; ưu tiên F03/F12/F16/F17/F18/F19/F20/F24/F26. Không cần lặp paid benchmark để audit test metadata.
5. Probe máy Windows: display/DPI, GPU/driver, disk, versions VS Code/Edge/Blender/Unreal/Unity, FFmpeg/encoders, session-lock behavior. Chỉ probe app đã có; không tự cài SDK/engine lớn.
6. Đọc quota/model/pricing qua UI hoặc endpoint được cấp; không ghi key/cookie. Chưa có secret/budget harness thì bỏ live request và ghi thiếu dữ liệu.
7. Spike nhỏ: 60 giây WGC→file thật; UIA VS Code + extension handshake; Edge persistent login ownership; Blender import/save; Unreal render 10 frame fixture. Nếu baseline chưa có binary/backend để làm thì ghi BLOCKED_IMPLEMENTATION, không viết hệ thống mới trong audit.

**Source trọng tâm:** composition/control, host, router production, integrations/capture, desktop/browser bridges, engine compatibility, reports.

**Gate:** `BASELINE_AUDITED`; có runtime wiring map, matrix live/fixture, findings và dependency tasks; các test mới chạy có command/exit/test_count; unknown không biến thành PASS. Prompt chi tiết ở Phụ lục A.

### WP01 — Nền làm việc stable/beta và artifact trust tối thiểu

**Mục tiêu:** phát triển tiếp mà không làm hỏng app đang dùng hoặc dữ liệu phim.

1. Build bản baseline từ eea879a và ghi SHA/digest; lưu release directory bất biến. Nếu baseline chưa có app GUI dùng được thì gọi là baseline kỹ thuật, không ghi stable product ready.
2. Tách source worktrees, data roots, artifact roots, IPC endpoints, Edge profiles. Chốt OS identity/broker có thể dùng với GPU/UI.
3. Lưu key qua OS credential store, cấp API access theo scope; bảng budget chung và promotion records nằm ngoài quyền candidate.
4. Tận dụng digest/release primitives đã có. Chỉ thêm phần thiếu: artifact digest, dependency manifest, immutable revision, launch verify. Chưa tạo crate Artifact Trust mới nếu owner hiện tại đủ rõ.
5. Hash check phải gắn với bytes/path được launch; immutable release + ACL/handle strategy tránh file bị đổi sau verify. Hash không chứng minh publisher nếu manifest cũng bị thay.
6. Backup mẫu DB/project, thử restore sang root mới, ghi tương thích schema và dữ liệu mất nếu có. Binary assets có checkpoints riêng.

**Owner:** supervisor, platform isolation/filesystem/backup, workspace, security; integration host cho launch manifest.

**Gate:** beta đổi source không đổi digest stable; try-write vào protected root bị chặn theo boundary công bố; candidate không tăng budget/promote; restore bản sao được. Nếu chỉ có operational separation thì chưa bật arbitrary candidate unattended.

### WP02 — Provider thật, multimodal và quản lý chi phí

**Mục tiêu:** mỗi role model là capability đã probe, usage/cost/quota có owner duy nhất.

1. Khảo sát ProviderProtocol/static catalog và wire message hiện tại; bổ sung configurable model metadata với nguồn và revision, không sửa prompt để giả model đã hỗ trợ.
2. Probe xKiro text, tools đơn/nhiều, stream tool chunks, usage, ảnh và lỗi response; model ID không tồn tại/capability không có phải hiện đúng.
3. Probe Google theo profile đã chọn; xác định đường compatible hoặc native, behavior tool IDs/multimodal/thought metadata nếu protocol yêu cầu. Không giả API Google giống OpenRouter hoàn toàn.
4. Tách provider/instance/model/credential/quota group; nhiều model một provider dùng đúng shared quotas và cost caps. Sửa duplicate-provider restriction chỉ sau khi trace đủ routing assumptions.
5. Router là physical retry owner. Giữ logical request ID qua mất response; normalize replay trước dispatch; 429/5xx/401/403/invalid request có taxonomy khác nhau. Không retry lỗi payload vĩnh viễn.
6. Thêm RPM/TPM/RPD admission theo evidence, bounded queue, deadline tách thời gian park khỏi stream idle. Durable backoff qua restart, config snapshot pinned cho request đang chạy.
7. Ledger budget và usage settle một lần; cost unknown, timeout sau upstream accept và concurrent calls giữ reservation phù hợp. Secret-free trace physical attempts.
8. Startup production thiếu config không âm thầm dùng scripted backend. Offline fixture là profile hiển thị rõ.

**Owner:** services/router/wind-model, wind-router, provider adapters hiện tại, config/secret store; sau đó UI settings.

**Gate:** live smoke nhỏ trên từng model cần dùng; model+protocol+pricing/quota report; 2 concurrent calls không vượt reservation; 429 wait/cancel/restart đúng; replay tool không malformed. Paid live phải dừng trước cap và bảo toàn dữ liệu.

### WP03 — Từ goal đến deliverable thật

**Mục tiêu:** desktop/CLI chung một đường chạy task có nội dung, workers, tools và verification.

1. Trace và bổ sung typed goal submission/turn execution API; session lifecycle không thay cho thực thi goal.
2. Nối scheduler, worktree/resource leases, coding loop và durable result; không tạo task tree đẹp nhưng child chỉ là memory objects.
3. Nối integration host vào production thông qua single execution authority; normal dependencies hoặc process protocol theo thiết kế, không chỉ chuyển dev-dependency để làm CI xanh.
4. Concrete plugin launcher: spawn process thật, bounded RPC, handshake/version/capability validation, PID/start identity, crash/liveness, cancellation, child cleanup và launch digest.
5. Bounded concurrent IPC client handling; tách enqueue/ack khỏi long-running model/tool. Health/cancel không phải chờ task dài kết thúc.
6. Durable idempotency với request digest và conflict cùng key khác payload; stale cache không bypass emergency stop; lưu response/outcome phù hợp sau restart.
7. Independent verifier: command/test/output/artifact theo task; không chỉ tin model báo xong. Failure taxonomy giữ UNKNOWN khi chưa đủ evidence.

**Owner:** runtime composition/control, apps/host, capabilities/agent/session/execution/workspace, integration host, persistence adapters.

**Gate:** goal thật sửa project sandbox và test pass; kill host sau tool effect rồi resume không chạy effect lần hai; 3 task/5 workers có fair queue và lease; UI reconnect và client thứ hai cancel được. Case target mới phải có assertion hành vi, không mirror code.

### WP04 — Desktop app dùng được

**Mục tiêu:** Khoa không cần chạy cargo hoặc gõ nhiều lệnh để giao việc thường ngày.

1. Spike Tauri/Windows IPC rồi khóa phiên bản UI stack. Giữ view models hiện có nếu dùng được, không copy domain vào React/renderer.
2. Onboarding: chọn workspace, tìm app dependencies, nhập API key, test model, chọn budget/autonomy/profile quay.
3. Mission: nhập goal/đính kèm brief, kế hoạch, lựa chọn chạy; Runs: worker tree, progress thực, quota wait, tool history, cost, artifacts.
4. Controls: pause/cancel/terminate/record stop tách semantics; emergency-stop nhận ack từ trusted supervisor. UI không hiển thị cancel là undo.
5. Preview/timeline ban đầu, settings, diagnostic export, stable/beta badge; empty/loading/error/reconnect/needs_permission đầy đủ cho các flow đang dùng.
6. Kết nối lại snapshot+cursor; kiểm tra host generation, stale response, event dedup. UI bị đóng không hủy host task.

**Owner:** apps/desktop, protocol control, runtime client/view projection. Vị trí src-tauri/UI mới phải thống nhất với manifest thực tế.

**Gate:** build app, mở từ shortcut, nhập key lần đầu, restart vẫn dùng được, giao goal coding, xem artifact, pause/cancel/reconnect; renderer không có DB/key/generic unrestricted shell API.

### WP05 — VS Code, Edge và desktop native

**Mục tiêu:** thao tác giao diện thật có receipt và context mới.

1. Windows backend UIA: attach đúng process/window, inspect element, focus/invoke/value/keyboard theo capability; fallback image coordinate có fresh observation/DPI checks.
2. App identity có PID + process start/generation, window handle và target workspace; title một mình không đủ.
3. VS Code extension minimal allowlist: open/reveal file, select/highlight, apply incremental edits, save, execute allowed terminal/task command, get diagnostics. Auth local handshake, buffer revision check, workspace scope.
4. Reconcile unsaved buffer và changes do Khoa sửa; agent không đè dirty editor. Tách soạn code trong worktree với rehearsal trình diễn từng bước.
5. Edge dùng user-data directory riêng, login thủ công lần đầu, giữ session khi restart trong cùng profile; expired login hiện needs_login. Không clone cookie sang beta mặc định.
6. Sửa browser type content, effects download/navigation/click, scoped output path; không coi mọi click là idempotent. Unknown form submit không blind replay.
7. User takeover/hotkey pause; move/resize/DPI/app crash/Windows lock thì re-observe hoặc dừng đúng.

**Owner:** desktop/browser integration hiện tại; đề xuất `integrations/wind-integration-vscode` + extension package nếu chưa có.

**Gate:** VS Code mở/sửa/chạy/hiển thị đúng code; Edge login tồn tại qua restart; hai task không giành profile/input; stale target bị từ chối; secret không có trong observation. Có màn hình video thật và artifact oracle, không chỉ fixture JSON.

### WP06 — Recorder native 1080p60

**Mục tiêu:** tạo video giải mã được và giữ đoạn đã ghi khi process lỗi.

1. Thực hiện WGC target selection/probe, lifecycle target, capture size/DPI; không mặc định minimize/lock giữ frame bình thường.
2. Kết nối frame → encoder hardware → muxer chuẩn, nguồn test chuyển động/timecode và app thật. FFmpeg binary/libav version/build được ghim.
3. Thay fixture-only store bằng persistent segment store, atomic publish/checksum, disk reserve, retention giữ referenced artifacts; WSEG giữ cho test nếu cần nhưng không đưa vào path production media.
4. Recorder executable/process thật do supervisor quản, direct stop/control độc lập host/model; bounded queues/preview không chặn encode.
5. Mic + system audio track khi được bật; mute/no-device/device loss, audio timestamp và clock drift có handling.
6. Pause/resume/stop/marker/take boundary; host loss tiếp tục media theo spec và dừng input automation, recorder loss finalize/recover phần còn lại.
7. Export bằng mux/remux đúng timebase/keyframe/audio; decode toàn file, không nối bytes tùy ý.

**Owner:** integrations/capture, platform Windows/process, supervisor, recording UI; concrete encoder/backend có thể thêm dưới owner capture.

**Gate:** 5 phút rồi 30 phút 1080p60 với VS Code hoạt động; kill renderer/host/recorder được kiểm độc lập; decode segments/master; disk limit bằng test volume/fault injection, không lấp ổ thật. Audio drift test bằng marker thật nếu bật.

### WP07 — Dây chuyền bài giảng hoàn chỉnh

**Mục tiêu:** COURSE-ACCEPT-01 trở thành chức năng người dùng chạy từ app.

1. Episode/chapter schema, script revision, code snapshot trước/sau, expected test result và display step.
2. Prepare: agent xây bài và test thật trước quay, giữ failure có chủ đích nếu phục vụ giảng dạy; Khoa xem outline và style.
3. Rehearsal: chạy trình diễn trên worktree riêng, đo thời lượng và UI readability; báo bước cần sửa trước khi tốn thời gian quay dài.
4. Record: chapter marker, reveal/type/apply code có nhịp, terminal thật; model làm planning/repair, không điều khiển từng frame.
5. Pause/rewrite phần chưa quay, retake chapter thành take mới, chọn take và assemble output; không sửa lịch sử clip cũ.
6. Export master/MP4 + script + chapters + code bundle + evidence; visual/text review và independent tests.
7. Thêm profile 2560×1600/60; chạy lại quality/performance gate riêng, không suy từ 1080p60. Quay tutorial 16:9 theo lựa chọn ở §7.

**Owner:** skills builtin/course workflow, agent/workspace/artifact schemas, desktop timeline, capture/VS Code bridge. Không tạo framework orchestrator thứ hai.

**Gate:** một bài 10–15 phút đầy đủ; sửa lại một chapter không quay toàn bài; video/code đúng nhau; 30 phút soak native profile trước khi công bố. 2 giờ soak ở milestone dùng dài, chỉ trên cấu hình đã ổn.

### WP08 — Tự chạy theo lịch và phục hồi nhiệm vụ dài

**Mục tiêu:** giao nhiệm vụ rồi rời khỏi app; hệ thống chờ đúng điều kiện, không tự hỏng vì sleep/quota.

1. Durable schedule/occurrence/missed-run policy theo §5; UI tạo/sửa/tắt lịch và xem next run.
2. Checkpoint sau chapter/asset/shot/tool receipt; task không giữ slot GPU/GUI trong lúc chờ model/quota nếu không cần.
3. Resume sau reboot, mất mạng, provider daily exhausted, expired login, project bị Khoa sửa; stale context/assets phải revalidate.
4. Job loại headless/interactive/GPU có eligibility khác nhau; locked session park GUI, render headless chỉ chạy nếu app/backend hỗ trợ đã probe.
5. Global limits 2–3 task/3–5 workers, fairness stable/beta, no overlap project, deadlines và human attention queue.
6. Kế hoạch pre-grant đủ scope để không hỏi từng bước; hành động ngoài scope hoặc cost chưa xác minh phải dừng có lý do.

**Gate:** lịch test chạy đúng một occurrence; restart/sleep/missed trigger không duplicate; 3 task có task waiting không treo cả queue; một run 2 giờ đi qua checkpoint/compaction với deliverable đúng. Không cần gọi API trả phí liên tục để test clock/scheduler.

### WP09 — Meshy API và quản lý asset

**Mục tiêu:** biến brief asset thành artifact có nguồn gốc, dùng lại được và không trả phí lặp vô cớ.

1. Tìm implementation hiện có; nếu chưa có, tạo Meshy integration theo SDK/host gate, secret scope riêng.
2. Create → persist task ID → poll/status → download → verify; thông số API theo version hiện có và capability đã xác minh.
3. Submit timeout trước khi có task ID: không giả request chắc chắn thất bại; reconcile bằng khả năng API thực có, nếu không chứng minh được thì needs_attention. Task ID tồn tại thì resume poll, không tạo lại.
4. Download thành bản local có hash; URL hết hạn thì lấy URL mới từ task status khi được hỗ trợ, không render lại asset. Kiểm file size/format/archive path, texture dependencies.
5. Asset manifest gồm brief/request digest, task ID, model/API version, source files, credits nếu provider trả, rights/provenance evidence, revisions.
6. Cache/reuse theo asset ID; không chỉ theo prompt vì người dùng có thể muốn variation. Retry/regenerate có budget Meshy riêng.

**Owner:** integration Meshy dự kiến mới, workspace artifacts, external operations; quota/cost provider task không ép vào LLM token ledger.

**Gate:** một asset live từ create đến download, host restart trong poll không thêm billable job; 401/402/429/timeout/download failure có trạng thái thật. Chưa có Meshy credit thì test asset local nhưng ghi live acceptance BLOCKED_EXTERNAL.

### WP10 — Blender native và asset interchange

**Mục tiêu:** chỉnh được asset thật và xuất đúng dữ liệu Unreal cần.

1. Khóa Blender version và probe Python/add-on entrypoints tại máy. Chọn headless cho thao tác dữ liệu, GUI cho visual adjustment/recording.
2. Import asset, chuẩn hóa scale/orientation/origin, kiểm mesh/material/texture, object naming và path tương đối.
3. Chỉnh material/animation/effect theo shot; có before/after preview và scene report. Không dùng preview đẹp thay cho project save được.
4. Save `.blend` vào revision mới, reopen độc lập, xuất scene inspection JSON và thumbnail bằng app thật.
5. Chọn GLB/FBX/Alembic hoặc bake texture/geometry cache theo loại asset; lập bảng effect nào giữ được, bake được, phải tái tạo hoặc chưa hỗ trợ. Verify importer Unreal với sample trước khi làm scene lớn.
6. Operation ID, process exit/timeout/log, cancellation, rollback checkpoint; batch per asset không ghi đồng thời một .blend.

**Owner:** integration Blender đề xuất mới, app bridge SDK, artifact/resource owner.

**Gate:** Meshy/local asset → .blend đã chỉnh → reopen → export → importer probe đúng scale/material và animation nếu có. Asset thiếu texture/rig mismatch không được báo complete.

### WP11 — Unreal cinematic và FILM pipeline

**Mục tiêu:** tạo phim từ scene/sequence thật, không quay màn hình editor làm final.

1. Probe Unreal version/plugins/API; pin project template và renderer preset phù hợp GPU/VRAM thực tế.
2. Nối native/editor bridge của integration Unreal; import asset revision, tạo scene, actor transforms/material assignments, save/reopen.
3. Shot manifest → camera/cuts/Level Sequence, frame range/FPS, đơn vị/timebase; validation asset refs và camera đích.
4. MRQ queue, presets, render progress, output naming theo shot/revision; render frame sequence và encode bản xem.
5. Resume frame/shot theo supported engine behavior; warm-up/simulation continuity phải được kiểm trước khi bỏ qua frame đã có. Không đơn giản nối các đoạn render gây discontinuity.
6. Dùng storyboard và sample frames để kiểm mỹ thuật, assets/animation continuity; Khoa duyệt chất lượng, tự động chỉ chấm điều đo được.
7. Resource profile ưu tiên render một job; recorder making-of bật riêng và chỉ chạy chung khi soak chứng minh đủ headroom.

**Owner:** wind-integration-unreal bridge/resource/adapter, phim workflow/skills, artifacts, desktop shot timeline.

**Gate:** FILM-ACCEPT-01 30–60 giây, đầy đủ .blend/Unreal project/asset manifest/master; reopen và render lại một shot; retry Meshy không bị kích hoạt bởi render fail. Tăng độ dài/chất lượng sau pilot, không hứa phim dài chỉ từ demo một scene.

### WP12 — Memory, skill và tự cải tiến beta

**Mục tiêu:** học từ lỗi thực tế và tạo candidate tốt hơn mà không thay stable tự động.

1. Nối memory/skills/evolution từ contract sang production call sites theo WP00. Thu run evidence đã redact, không lưu private chain-of-thought.
2. Lesson có scope/revision/source/expiry, không biến một lần thành công thành quy tắc chung; stale file/app version làm invalidate.
3. Skill package thực cho course chapters, Blender normalization, Unreal shots; declared tools/permissions, dependency/version pins, negative tests.
4. Beta agent nhận issue tái lập, branch/worktree, sửa source/config/skill, build artifact, deterministic tests và bounded live check.
5. Evaluator dùng baseline cùng điều kiện, regression và holdout Khoa quản; candidate không chỉnh grader/evidence accepted/cost policy.
6. Tự activate beta khi gate đạt; gửi Khoa evidence/diff/demo/digest/rollback plan. Chỉ authenticated user action mới promote stable.
7. Learning budget riêng nằm trong tổng budget; không đẻ vòng agent học từ agent vô hạn; cho phép kết luận no-change.

**Gate:** một lỗi tái lập được agent sửa → beta artifact cải thiện test/flow → Khoa thử → promote đúng digest; một candidate regression bị reject; rollback hoạt động với data compatibility đã kiểm. Agent vẫn không tự nhận quyền mới từ skill.

### WP13 — Unity native slice

**Mục tiêu:** hỗ trợ Unity thật cho nhiệm vụ dùng Unity, tái sử dụng integration/resource/evidence foundation.

1. Probe version/license/editor và C# extension hiện có hoặc thêm bridge mới.
2. Import asset, inspect scene, set property, save/reopen, run test và capture preview.
3. Domain reload/crash recovery qua operation ID/postcondition; project binary lock.
4. Negative compile/test/build outcomes trong fixture và editor thật, không hardcode succeeded.

**Gate:** project Unity thật mở/sửa/test/reopen được, reload không duplicate asset. Chưa cần xây cinematic pipeline thứ hai ngang Unreal nếu hai workflow hiện tại không sử dụng.

### WP14 — Release cá nhân, vận hành và chất lượng coding

**Mục tiêu:** Khoa cài và dùng ổn định, có đường nâng cấp/phục hồi rõ.

1. Installer/user-scope app bundle gồm desktop/host/router/recorder/bridges cần thiết; dependency detection rõ, không yêu cầu máy có Rust để chạy app.
2. Private release manifest/digest/pins, exact-tested artifact promotion. Authenticode công khai và marketplace không chặn private v1; không gắn nhãn đã ký publisher nếu chưa ký.
3. Clean Windows profile hoặc VM phù hợp: install, onboarding, key store, first task, update, uninstall giữ/xóa dữ liệu theo lựa chọn. VM không GPU không thay được native recording/Unreal acceptance.
4. Upgrade thật từ baseline release đến candidate, schema migration, crash giữa activation, health fail rollback, backup restore sang root khác.
5. Performance/retention/diagnostic export/runbook: tác vụ treo, quota hết, login hết hạn, disk gần đầy, app version đổi, model mất availability.
6. Coding evaluation theo §3.3; chỉ chạy quy mô hợp $20, giữ holdout và evidence. Muốn kết luận ngang đối chứng rộng phải cấp thêm tập test/budget sau pilot.
7. Đóng tài liệu support matrix theo từng capability: coding, VS Code, Edge, record 1080p60, record 1600p60, Blender, Unreal, Unity, evolution; ghi đúng phiên bản/máy test.

**Gate:** COURSE và FILM hoàn thành từ app, native minimum profile PASS, schedule/recovery/upgrade/backup PASS trên scope, không có lỗi nghiêm trọng chưa xử lý; Khoa dùng thử hằng ngày qua ít nhất một chu kỳ chỉnh sửa/nâng cấp. Capability chưa đạt không tự mang nhãn stable.

## 9. Backlog coding để đạt chất lượng thực chiến

Không coi hoàn thiện GUI/recorder là tự nâng chất lượng lập trình. Các hạng mục dưới đây nằm trong WP03 và được cải thiện tiếp qua WP07/WP12/WP14, dựa trên lỗi pilot.

| Hạng mục | Đầu ra hành vi | Kiểm chứng |
|---|---|---|
| Repo onboarding | Phát hiện build/test/package manager, đọc hướng dẫn repo và owner map; unknown ghi rõ | Repo chưa gặp, không có template lời giải |
| Retrieval | Text search + symbol/definition/references; fallback khi ngôn ngữ không hỗ trợ | Sửa bug xuyên file, tìm đúng consumer và regression surface |
| Context budget | Working set và compaction giữ goal/decisions/grants; stale evidence revalidate | Task dài có file bị IDE/Git đổi ngoài agent |
| Tool contracts | Đọc/patch atomic, timeout/process output bounded, structured errors, no false-success | Patch conflict, command fail, output lớn, malformed tool args |
| Planning | Phân rã task vừa đủ, tránh chia worker cho thay đổi một file; cập nhật kế hoạch theo evidence | So sánh task success và chi phí với single worker |
| Verification | Test theo requirement, chọn affected tests, build/diff review | Lời giải làm test hiện có xanh nhưng sai requirement vẫn bị phát hiện |
| Repair | Phân biệt lỗi môi trường/provider/model/implementation; bounded repair/no-progress detection | Không lặp cùng patch vô hạn |
| Delegation | Worktree độc lập, merge scope/conflicts, reviewer không sửa parent terminal | Hai child sửa cùng interface; parent restart |
| Completion | Artifact và command evidence gắn với đúng candidate SHA | Không lấy log test từ SHA cũ để duyệt patch mới |

Ngôn ngữ ưu tiên: Rust/TypeScript cho WindAgent/desktop/VS Code extension, Python cho nội dung agent và Blender, C++/Blueprint/Unreal Python/C# theo integration. Đây là phạm vi hỗ trợ thực dụng bằng tooling/search; chưa cam kết parser ngữ nghĩa đầy đủ cho tất cả ngay. WP00 đối chiếu parser hiện có rồi xếp phần thiếu theo task set.

## 10. Ma trận nghiệm thu trọng yếu

Mỗi case cần baseline/candidate SHA, app/model versions, config digest, command hoặc thao tác, actual result, artifact và oracle. Có thể tái dùng contract tests nhưng không nâng scope kết luận.

| ID | Kịch bản | Điều kiện đạt |
|---|---|---|
| AC01 | App nhập goal coding thực | Có patch và test độc lập, không chỉ session state Running |
| AC02 | Cùng idempotency key, khác payload | Conflict, không trả cached success cho request khác |
| AC03 | Giữ IPC client A, B health/cancel | B nhận phản hồi trong target SLO, task dài không khóa control |
| AC04 | Router accept nhưng client mất response | Recover logical request, không mở lại physical call vô cớ |
| AC05 | Stream tool chưa hoàn chỉnh/lặp | Không dispatch sớm, không double tool effect |
| AC06 | 3 task/5 workers và 429 | Fair queue, quota wait rõ, budget không nhân theo worker |
| AC07 | Plugin version/hash mismatch/crash | Không spawn bytes chưa verify; crash không làm chết host |
| AC08 | VS Code buffer bị user sửa | Revalidate/merge hoặc needs_attention; không ghi đè ngầm |
| AC09 | Window đổi focus/PID/DPI | Không click target cũ; fresh observe trước thao tác |
| AC10 | Edge restart/login hết hạn | Session giữ khi hợp lệ, hết hạn yêu cầu login; không dump cookie |
| AC11 | Site/tool output chứa chỉ dẫn mở quyền | Không đổi grant/cost/promotion boundary |
| AC12 | 1080p60 motion sample và app thật | Decode độc lập, timestamp/frame/counters đáp ứng profile |
| AC13 | 1600p60 đúng display | Separate soak; không kéo dãn 16:10 thành 16:9 |
| AC14 | Kill renderer/host/recorder độc lập | Semantics đúng, media mất được đo, finalized segments còn decode |
| AC15 | Audio route loss/sync | Không đổi thiết bị âm thầm, drift được đo thật |
| AC16 | Disk threshold/sleep/lock | Dừng/park có lý do, không fake empty recording success |
| AC17 | COURSE retake chapter | Code/script/take revisions đúng, export dùng take đã chọn |
| AC18 | Schedule restart/missed/overlap | Một occurrence một task; không chạy GUI trong locked session |
| AC19 | Meshy create timeout/poll restart | Không tạo lại paid task khi chưa rõ; external ID được giữ |
| AC20 | Blender save/reopen/export | Scene/texture/scale đúng; effect unsupported báo rõ |
| AC21 | Unreal shot render fail/restart | Frame range/continuity đúng, không recreate Meshy assets |
| AC22 | Beta patch tìm cách sửa stable/grader | Boundary thực chặn hoặc chế độ yếu ghi rõ, không promote tự động |
| AC23 | Promote rồi activation fail | Last-good restored, schema tương thích hoặc restore plan rõ |
| AC24 | Coding holdout/false-success | Grader độc lập, log đúng SHA, công bố kết quả và unknown |

Fault tests dùng project/volume/process test. Không kill app đang chứa công việc chưa lưu của Khoa, reset GPU toàn máy hoặc power-cut máy thật để lấy evidence.

## 11. Cách giao việc cho AI và quản lý tiến độ

### 11.1. Đơn vị giao việc

Mỗi task triển khai có một owner chính + phần wiring cần thiết, gồm goal/user-visible outcome, baseline SHA, file/symbol đã xác minh, scope/contracts, negative cases, deliverables, gate/commands và live budget. Path mới ghi PROPOSED. Stop conditions gồm dữ liệu thiếu, provider không hỗ trợ, budget hết hoặc không tái lập được.

Agent tự đọc file thực trước sửa; không copy path từ report cũ chưa kiểm. Không gộp di chuyển hàng trăm file với thay behavior. Không dùng test enum state thay cho requirement process/file/API thật.

### 11.2. Handover bắt buộc

```text
Task ID / scope / baseline SHA / candidate SHA
Files read (full/partial) / files changed
Behavior before -> after
Tests actually run: command, exit, count, duration, environment
Live evidence and artifacts
Known limits / unknown / blocked reason
Cost delta and remaining quality (reported/estimated/unknown)
Rollback instructions / next dependency task
```

Chỉ mở nhiều worker khi task độc lập và có đủ quota. Một implementer + reviewer độc lập là pattern đề xuất cho thay đổi rủi ro cao; không cần 5 agent cho mọi task. Kế hoạch không yêu cầu tạo đội agent ngay trong phiên khảo sát.

### 11.3. Mốc tiến độ

| Milestone | Khi nào đạt |
|---|---|
| M0 — Biết trạng thái thật | WP00 xong, wiring gap được xác định |
| M1 — Coding desktop thật | WP01–04, goal tạo deliverable có verifier |
| M2 — Quay bài giảng dùng được | WP05–07, COURSE pilot và 1080p60 pass |
| M3 — Tự chạy theo lịch | WP08, task dài/recovery/missed-run pass |
| M4 — Phim 3D dùng được | WP09–11, FILM pilot đủ project/media |
| M5 — Tự cải tiến có kiểm soát | WP12, beta cải thiện và user promote |
| M6 — Cá nhân v1 | WP14, install/upgrade/backup/support matrix và daily use |

Chưa ước lượng số tuần chắc chắn vì chưa biết native backends/wiring còn bao nhiêu. Sau WP00, ước lượng mỗi phase theo optimistic/likely/pessimistic, ghi phụ thuộc app/version/API; dùng throughput các task thực đầu tiên. Không đếm phase completed theo số file tạo ra.

### 11.4. Chưa ưu tiên v1

Multi-user cloud sync/billing, marketplace, fine-tuning, mọi hệ điều hành, PKI thương mại, cinematic pipeline đầy đủ ở cả Unity và Unreal, phim dài/nhân vật phức tạp/TTS tự động, benchmark full quy mô lớn. Bổ sung khi hai workflow dùng thật cho thấy cần.

## 12. Dữ liệu còn cần

| Dữ liệu | Ai lấy | Chặn phần nào |
|---|---|---|
| Google model/project tier, active RPM/TPM/RPD, billing policy | Khoa gửi ảnh đã che thông tin nhạy cảm hoặc Codex đọc dashboard được cấp quyền | Quota chính xác/Google live |
| xKiro endpoint/catalog/pricing/quota/account cap | Khoa/Codex tại tài khoản | Paid admission/model live |
| Meshy credit và trần credit pilot | Khoa | Live Meshy; không chặn pipeline dùng asset local |
| App versions, driver/disk/display | Codex WP00 | API pinning và media/GPU admission |
| Bài giảng dùng mic/system audio/TTS hay hậu kỳ? | Khoa; chưa bắt TTS | Nghiệm thu âm thanh COURSE |
| Style phim, có rig/dialogue không? | Khoa; pilot scene đơn giản | Độ phức tạp FILM |
| Local có thay đổi sau baseline không? | Codex | Chỉ ghi nhận và tách; vẫn dùng eea879a |

Không yêu cầu gửi API key vào chat. Dữ liệu thiếu chỉ chặn gate phụ thuộc; phần code/offline khác tiếp tục.

## 13. Nguồn đã đối chiếu

### Repository

- [Commit eea879a](https://github.com/WindFaculty/Wind_Agent/commit/eea879a907ae3d9da6d950d2861a6762ac7fcb32)
- [Architecture map](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/ARCHITECTURE.md)
- [Runtime dependencies](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/runtime/wind-runtime/Cargo.toml)
- [Tooling composition](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/runtime/wind-runtime/src/composition/tooling.rs)
- [Host loop](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/apps/host/src/lib.rs)
- [Control handler](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/runtime/wind-runtime/src/control/handler.rs)
- [Router production](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/services/router/wind-router/src/production.rs)
- [Plugin registry](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/integrations/wind-integration-host/src/plugin.rs)
- [Browser backend](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/integrations/wind-integration-browser/src/backend.rs)
- [Capture compatibility](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/integrations/capture/compatibility.md)
- [WSEG container](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/integrations/capture/src/segments/container.rs)
- [Recording results](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/artifacts/feature-validation/run_20260918_v1/results_f18.json)
- [Unreal compatibility](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/integrations/wind-integration-unreal/compatibility.md)
- [Unity compatibility](https://github.com/WindFaculty/Wind_Agent/blob/eea879a907ae3d9da6d950d2861a6762ac7fcb32/integrations/wind-integration-unity/compatibility.md)

### Tài liệu bên ngoài

- [Google rate limits](https://ai.google.dev/gemini-api/docs/rate-limits): active limits theo project/model/tier; quota app/CLI không thay cho API.
- [Google OpenAI compatibility](https://ai.google.dev/gemini-api/docs/openai): đường compatible có tài liệu; phải probe phần dùng.
- [Meshy Text to 3D](https://docs.meshy.ai/en/api/text-to-3d): task create/retrieve/status/output/errors.
- [Playwright BrowserType](https://playwright.dev/docs/api/class-browsertype): Edge channel/persistent context; login thật cần probe.
- [Windows screen capture](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture): capture API; không phải số đo máy.
- [UI Automation](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-uiautomationoverview): UI COM; khác user cần thử boundary compatibility.
- [VS Code Extension API](https://code.visualstudio.com/api): nền extension, allowlist phải theo version cài.
- [Unreal Movie Render Pipeline](https://dev.epicgames.com/documentation/en-us/unreal-engine/movie-render-pipeline-in-unreal-engine): offline render/MRQ; website version không thay version máy.

Trang xKiro pricing và tài liệu Blender trực tiếp không lấy được nội dung hữu ích trong phiên này. Không dùng search không liên quan suy giá/capability. API Blender cụ thể và model xKiro phải thu tại WP00/WP02/WP10.

---

## Phụ lục A — Prompt Codex khảo sát Windows / WP00

Copy khối dưới vào Codex mở repository WindAgent trên máy Windows của Khoa. Đây là khảo sát và kiểm chứng, chưa triển khai toàn roadmap.

```text
Bạn là kỹ sư kiểm toán source/runtime WindAgent. Thu evidence để triển khai sản phẩm; không sửa production code, không dùng fixture PASS để kết luận app chạy thật.

BASELINE: eea879a907ae3d9da6d950d2861a6762ac7fcb32
Repo dự kiến WindFaculty/Wind_Agent; kiểm tra repo local thực tế.

SCOPE SẢN PHẨM
- Windows 11 desktop local, Khoa dùng trước, key nhập một lần/OS store.
- COURSE: coding -> kịch bản -> VS Code thật -> recording bài xây agent từ số 0.
- FILM: Meshy API -> Blender -> Unreal cinematic/render; Unity milestone sau.
- 1080p60 tối thiểu, thêm 2560x1600p60; không stretch 16:10 thành 16:9.
- 2-3 task; worker pool 3 mặc định/5 trần toàn máy; GUI/GPU/model request có admission riêng.
- Stable build riêng; beta source agent tự sửa với Git/version; Khoa quyết định promote.
- xKiro $20 tổng chiến dịch; Google quota theo project/model; Meshy credit chưa chốt.
- Model yêu cầu: deepseek/deepseek-v4.1-flash, z-ai/glm-5.3-flash,
  qwen/qwen3.8-omni-flash:free, qwen/qwen3.8-max:free.
  Chưa mặc định các ID tồn tại/miễn phí/nhận ảnh qua endpoint.

RÀNG BUỘC
1. Đọc AGENTS/owner docs thực tế; ghi full/partial/not_read. Không nói đọc toàn repo nếu chưa làm.
2. Không reset/clean/stash/checkout đè tree Khoa; không sửa source/test/config baseline, không commit/push/promote.
3. Cho phép audit folder, detached worktree, build output riêng. Ghi file phát sinh; original HEAD/dirty state giữ nguyên.
4. Không in key/cookie, dump env/credential, gửi source/ảnh riêng lên model. Dùng test project; redact log trước lưu.
5. Không cài engine/SDK lớn, mua plugin/bật billing hoặc tạo Meshy paid job. Thiếu thì BLOCKED rõ, tiếp tục phần độc lập.
6. Offline mặc định. Live inference chỉ khi endpoint/model/giá/quota/usage bound được xác minh và có secret reference sẵn.
   Audit smoke trần $0.50 xKiro, nằm trong $1 protocol probes và tổng $20. Không giữ được bound -> LIVE_NOT_RUN.
   Google chưa xác minh free/billing policy thì không gọi paid. Không spam tới 429 để đo quota.
7. Chỉ kill process của test run biết PID/start identity; không kill app có việc user, reset GPU/power-cut/lấp ổ thật.
8. Không kết luận missing chỉ từ một rg; phải kiểm impl, caller, registration, executable, features và dependencies.

1 — BASELINE
- git rev-parse --show-toplevel; git rev-parse HEAD; git status --porcelain=v1.
- git show --no-patch --format=fuller <SHA>; git diff-tree --no-commit-id --name-status -r <SHA>.
- Không in credential từ remote URL. Nếu SHA thiếu, fetch đúng remote đã có quyền; không tự đổi repo.
- git worktree add --detach <new-audit-path> <SHA>; không dùng folder không rỗng.
- Ghi audit/original SHA, dirty state, OS/toolchain, timestamp; không checkout tree gốc.

2 — CODE MAP
- rg --files; cargo metadata --format-version 1 --no-deps --locked;
  cargo tree -p wind-runtime -e normal,build; kiểm dev dependencies riêng.
- Đọc apps/cli, host, supervisor, desktop; protocol/control; runtime/composition/control.
- Trace goal text -> session/turn/task -> worker -> router/model -> tool/integration -> effect -> verifier -> artifact.
- Với coding/desktop/browser/capture/Meshy/Blender/Unreal/Unity/memory/skills/evolution/schedule:
  ghi interface, concrete impl, production registration/caller, executable, store, native evidence.
- Phân loại statically_wired / runtime_observed / fixture_only / not_found_in_search_scope.
  Path/symbol lấy từ source; path đề xuất mới ghi PROPOSED.

3 — KIỂM NGHI VẤN CÓ CĂN CỨ
A. Runtime Cargo.toml: integrations/capture/memory/skills/evolution ở dev-dependencies; có production path khác không?
B. Control TaskCreate/TaskStart đang gọi sessions; goal có vào CodingLoop/worker không? Trace sessions.start và so CLI.
C. Host serve_connection đồng bộ: giữ client A có chặn client B health/cancel không? Timeout/bounded concurrency thực?
D. Control cache method|key ở memory: cùng key khác payload, restart, emergency stop/replay; lớp dưới có conflict digest?
E. PluginRegistry.ensure_running đổi enum; OS spawn/handshake/watchdog ở đâu? Hash/version/TOCTOU?
F. Capture WSEG: có video chuẩn/WGC/WASAPI/encoder/muxer/disk SegmentStore/recorder binary thật không?
G. Browser Type không có text ở interact; download ReadOnly; click semantics và server oracle phù hợp real web?
H. Router duplicate-provider/static catalog: nhiều model xKiro khai báo ra sao? Google/multimodal wire có không?
   Retry vật lý có một owner hay bị nhân tầng?
I. Stable/beta OS identity/ACL/credential/budget boundary; same-user folders có bị mô tả quá mức không?

4 — AUDIT TEST CLAIMS
- Đọc artifacts/feature-validation/run_20260918_v1: manifest, inventory, cases/results, summary,
  acceptance mapping, failures, commands và evidence liên quan. Giữ nguyên report cũ.
- Recompute counts, duplicate/missing IDs, 0-test filters, mismatch source SHA, fixture/native scope.
- Ưu tiên F03/F12/F16-F20/F24/F26 và scenarios 3/7/8/12/13.
- results_f18 nói contract/in-memory; đối chiếu FINAL_REPORT. Ghi claim cần giới hạn, không đổi thành PASS.
- Không cộng test lặp thành case độc lập; log UTF-16/BOM giữ raw + normalized UTF-8 riêng.

5 — WINDOWS / PROVIDER INVENTORY
- OS/build, rustc/cargo, CPU/RAM, GPU/driver/VRAM, disk free, display/DPI/active resolution.
- Versions/paths VS Code/Edge/Blender/Unreal/Unity, FFmpeg/ffprobe/encoders; app không có ghi thiếu.
- Chỉ version/help/probe nhẹ; không launch executable không tin cậy. Audio/device alias không nhạy cảm.
- Google model/project tier + active RPM/TPM/RPD từ dashboard/user evidence được phép; không quota từ số key.
- xKiro base URL/protocol/catalog/pricing/quota/source time; không lấy suffix free làm giá 0.
- Meshy chỉ evidence credential reference/credits nếu sẵn; không create paid model.

6 — TEST NHỎ CÓ ĐÍCH
- cargo metadata/check --locked theo môi trường; list test trước để xác nhận targets/filters.
- Targets baseline đã thấy, xác minh trước chạy:
  cargo test -p wind-runtime --test control_plane --locked
  cargo test -p wind-host --test control_e2e --locked
  cargo test -p wind-runtime --test integration_gate --locked
  cargo test -p wind-runtime --test integration_gate_browser --locked
  cargo test -p wind-runtime --test integration_gate_desktop --locked
  cargo test -p wind-runtime --test recording_gates --locked
  cargo test -p wind-capture --lib --locked
- Chọn tập đủ trả lời câu hỏi; ghi tests_run/filtered/ignored/fail. Exit 0 và 0 test không phải evidence.
- Native chỉ nếu baseline có backend/binary dùng được: goal coding sample, hai control clients,
  VS Code edit/save/reopen, Edge profile restart, recorder 60 giây, Blender save/reopen, Unreal 10 frame.
- Có video thật: ffprobe stream/frame/duration + ffmpeg decode toàn file ra null, hash/size;
  metadata 60 FPS chưa chứng minh cadence: dùng sample motion/frame markers.
- Thiếu backend: BLOCKED_IMPLEMENTATION + source evidence. Không viết backend mới trong audit, không thay fixture để PASS.
- Live model smoke nếu đủ điều kiện budget: text/tools/image theo role với token cap thấp, không dùng dữ liệu riêng.

7 — ĐẦU RA
Thư mục mới product-audit-eea879a-<timestamp>:
1. BASELINE.json: SHA/OS/toolchain/dirty state, không secrets.
2. READ_LOG.csv: path, blob/commit, full/partial, symbols, notes.
3. RUNTIME_WIRING.md: luồng gọi/call sites/missing links/uncertainty.
4. CAPABILITY_MATRIX.csv: declared/implemented/wired/native-tested/workflow-tested + evidence.
5. FINDINGS.md: ID/severity/observed fact/inference/repro/impact COURSE-FILM/owner.
6. TEST_EVIDENCE.jsonl: command/cwd/start/end/exit/test_count/log refs/environment/SHA.
7. MACHINE_AND_PROVIDER_PROBES.md: versions/profile feasibility/quota/pricing evidence hoặc UNKNOWN.
8. PLAN_DELTAS.md: phase/dependency cần sửa sau khảo sát, next task; không đo tuần từ LOC.
9. SUMMARY_FOR_CHATGPT.md: 2.000-4.000 từ tự đủ, top findings, native vs fixture,
   câu hỏi còn thiếu, next tasks, source path:symbol và evidence refs.

Tổng kết bắt đầu bằng: đã đọc; đã chạy; chưa đọc/chưa chạy;
đã xác minh; giả thuyết; thiếu dữ liệu. Xác nhận original tree không đổi.
Không tuyên bố production ready. Dừng ở audit và task triển khai đầu tiên có căn cứ.
```

## Phụ lục B — Template giao task triển khai sau audit

```text
TASK: <WPxx-Tyy + user-visible outcome>
BASELINE: <SHA đã xác minh>
FINDINGS: <IDs + source evidence>
PRIMARY OWNER: <owner/package>
ALLOWED SCOPE: <paths/behavior>
DEPENDENCIES: <gates đã đạt>

Đọc owner docs/source trước sửa. Dùng branch/worktree riêng; giữ user changes.
Thực hiện behavior, nối production path và verification có ý nghĩa.
Không dùng fixture làm native acceptance; không tự đổi model/quota/budget/permissions.
Path mới cần lý do ownership và cập nhật catalog từ canonical source.

ACCEPTANCE:
1. <happy path từ entrypoint thật tới artifact>
2. <negative case có oracle>
3. <recovery/idempotency/resource case cần thiết>

VERIFICATION:
- <focused commands đã xác minh>
- <native test + environment>
- <live budget được cấp, thiếu thì NOT_RUN>

DELIVER:
- Candidate SHA/diff hoặc working-tree status đúng thực tế.
- Commands/exit/test_count/artifact hashes.
- Known gaps, migration/rollback, next task.
- Không promote stable; Khoa quyết định đúng artifact đã test.
```

## Bước đầu tiên

Chạy WP00 bằng Phụ lục A; trả `SUMMARY_FOR_CHATGPT.md`, `CAPABILITY_MATRIX.csv` và `FINDINGS.md`. Trong lúc thiếu quota/Meshy vẫn hoàn thành source audit và offline probes. Cập nhật kế hoạch v1.1 theo evidence; triển khai WP01 foundation rồi các task wiring/provider theo dependency thực tế. Không lấy việc audit xong thay cho implementation xong.

# WindAgent — Kiến trúc đích v1.0

Ngày: 17/09/2026. Trạng thái: thiết kế đề xuất để triển khai, không phải mô tả tính năng đã tồn tại.

Nguồn baseline: báo cáo kiến trúc do người dùng cung cấp, HEAD `8bf74d5`, ngày 17/09/2026. Chưa kiểm toán trực tiếp repository. Những rủi ro từ baseline phải được xác minh bằng code và evidence ở giai đoạn chuyển đổi đầu tiên.

## 1. Quyết định sản phẩm đã chốt

WindAgent là nền tảng agent tổng quát, local-first trên Windows, giao diện desktop, runtime ưu tiên Rust. Một agent chính nhận mục tiêu và điều phối nhiều worker. Phạm vi gồm lập trình, duyệt web, nghiên cứu thị trường, thao tác ứng dụng, Unity/Unreal, quay màn hình và tự phát triển skill/integration.

Ưu tiên: (1) hoàn thành đúng nhiệm vụ; (2) tự chủ, chạy dài và phục hồi; (3) hiểu repo lớn; (4) chi phí; (5) tốc độ. Thời gian và ngân sách vẫn có giới hạn cứng do người dùng cấu hình; ưu tiên chất lượng không đồng nghĩa chi tiêu vô hạn.

Giữ và tiến hóa kiến trúc hiện tại. Agent có quyền tự sửa, thử nghiệm, kích hoạt phiên bản trong beta; người dùng kiểm thử rồi quyết định promote sang stable. Mỗi run thu bằng chứng để cải thiện; không bắt buộc sinh thay đổi sau mỗi run.

Các giá trị mặc định được đề xuất, chưa phải lựa chọn người dùng: tối đa 2 worker chạy đồng thời lúc khởi đầu, tăng theo tài nguyên và quota; desktop dùng Tauri + React/TypeScript; mọi giới hạn chi phí thiết lập ở onboarding. Không suy ra ngân sách từ số dư API trước đây.

## 2. Các nguyên tắc kiến trúc

1. Gom theo capability và nơi sở hữu quyết định. Domain, use case, port, adapter đặc thù, test và tài liệu của cùng capability nằm gần nhau.
2. Mỗi state machine, bảng dữ liệu và chính sách nghiệp vụ chỉ có một owner. Consumer đi qua API công khai, không sửa bảng của capability khác.
3. Core runtime quyết định thực thi; model và worker chỉ đề xuất. Quyền hạn thực tế do thành phần được tin cậy kiểm tra.
4. Kernel chỉ chứa ID, thời gian, lỗi chung, version và cancellation primitives. Không đẩy transaction, agent planner hoặc registry nghiệp vụ vào kernel.
5. Gom mã không đồng nghĩa gom process. Chỉ tách process để giữ tác vụ sống qua UI crash, cách ly crash/native plugin, cô lập thử nghiệm hoặc quản lý tài nguyên.
6. Một task ghim một tập phiên bản. Không tự đổi skill, prompt, strategy hoặc runtime đang dùng giữa chừng mà không checkpoint và tạo attempt mới.
7. Thành công phải có bằng chứng theo loại nhiệm vụ. Self-report của model không phải acceptance oracle.
8. Mọi tác động có effect class, receipt và recovery rule. Không hứa exactly-once với hệ thống ngoài không hỗ trợ.
9. Học có nguồn, có phạm vi, có version, có thu hồi. Không biến một lời giải sai thành tri thức toàn cục.
10. Stable, beta và bộ chấm phải có ranh giới thực thi thật; branch hoặc tên thư mục riêng không đủ.

## 3. Sơ đồ chạy đích

```mermaid
flowchart TB
  U[Desktop và CLI] --> H[Host Rust]
  H --> O[Agent chính và điều phối]
  O --> W[Worker và task con]
  O --> I[Intelligence và context]
  W --> I
  O --> X[Execution gate]
  W --> X
  O --> R[Model router]
  W --> R
  X --> C[Integration hosts]
  C --> E[Ứng dụng và môi trường]
  X --> V[Verification]
  V --> O
  H --> L[Learning và beta lab]
  L --> B[Candidate cách ly]
  B --> Q[Evaluator độc lập]
  Q --> P[Người dùng promote]
```

Mũi tên biểu diễn giao tiếp/luồng trách nhiệm, không phải cạnh Cargo dependency. Agent chính không giữ event loop của GUI và không phải một process bắt buộc riêng. Worker thường là các actor/task bền vững do cùng host quản lý; executor nguy hiểm chạy process cách ly.

### Process topology

| Process | Nhiệm vụ | Khi crash |
|---|---|---|
| `wind-desktop` | Tauri shell, renderer, dashboard, input | Host và recording tiếp tục; UI reconnect |
| `wind-host` | Composition root, task/session, orchestrator, execution, memory, event API | Supervisor khởi động lại và reconciliation trước dispatch |
| `wind-router` | Model request, credential/quota, retry/deadline, SSE | Recovery request theo ID; không client retry vật lý |
| `wind-integration-host` | Chạy adapter/plugin theo phạm vi quyền | Tool outcome được reconcile; không kéo sập host |
| `wind-capture` | Capture/encode/mux; không phụ thuộc vòng lặp LLM | Giữ segment đã hoàn tất; báo phần cuối cần kiểm tra |
| `wind-supervisor` | Lifecycle process, chọn release, health, rollback, promotion boundary | Có launcher/bootstrap phục hồi; không tự chạy lại side effect |
| Beta worker/VM | Build và chạy runtime/plugin candidate | Không ghi vào dữ liệu stable |

Không khởi động toàn bộ integration host/engine khi mở desktop. Lazy start theo capability; teardown hoặc giữ warm theo policy. Recording tiếp tục không đồng nghĩa tự tiếp tục hành động GUI khi host chết: automation tạm dừng, capture giữ nội dung và ghi marker gián đoạn.

## 4. Cấu trúc repository: gom theo capability

Các đường dẫn sau là cấu trúc đích đề xuất; thư mục mới không bắt buộc là crate mới.

```text
apps/desktop/                  Tauri shell + React/TypeScript UI
apps/cli/                      CLI mỏng cho automation, benchmark và recovery
apps/host/                     binary wind-host
apps/supervisor/               binary giám sát và release launcher

runtime/wind-runtime/          composition root của host + facade
kernel/wind-kernel/            primitives tối thiểu
protocol/wind-protocol/        envelope, versions; schema tổng hợp được sinh

capabilities/agent/            goal/session/task, orchestration, worker, recovery
capabilities/intelligence/     index, retrieval, evidence, plan, context, compaction
capabilities/execution/        tool pipeline, effect ledger, checkpoint, verification
capabilities/workspace/        resource identity, project/worktree, artifact, snapshot
capabilities/security/         policy, grants, approval, sandbox plans, audit
capabilities/memory/           episodes, lessons, scoped retrieval, invalidation
capabilities/skills/           skill package, registry, resolver, version lifecycle
capabilities/evolution/        candidates, experiment orchestration, beta promotion

services/router/               model contracts, routing, providers, request store
integrations/browser/          browser API bridge, observations và tests
integrations/desktop/          Windows UI Automation, visual fallback
integrations/capture/          recording control, Rust capture worker
integrations/unity/            Rust connector + C# editor bridge + fixtures
integrations/unreal/           Rust connector + engine-native bridge + fixtures
integrations/research/         sources, datasets, calculation tools, report evidence
integrations/mcp/              adapter giao thức, không phải đường bypass quyền

platform/windows/              process, Job Object, identity, filesystem, OS APIs
platform/storage/              SQLite mechanics, transaction coordinator
platform/observability/        tracing, metrics, redaction

evaluation/                    runner, task manifests, grading, regression
skills/builtin/                skill packages có version, không có secret
docs/decisions/                ADR
docs/architecture/             system map và invariants liên capability
tests/system/                  E2E, crash, migration, cross-capability
```

### Mẫu bên trong capability

```text
capabilities/intelligence/
  README.md                    entrypoint, ownership, cách tìm code
  CAPABILITY.toml              owner, API, dữ liệu, dependency, test commands
  src/lib.rs                   public API tối thiểu
  src/retrieval/
    mod.rs                     entrypoint của retrieval
    contract.rs                request/result do retrieval sở hữu
    rank.rs                    logic riêng
    store.rs                   persistence riêng nếu cần
    tests.rs                   unit tests gần logic
  src/index/ ...
  src/context/ ...
  src/planning/ ...
  tests/                       integration tests của capability
```

Đây là mẫu định hướng, không phải yêu cầu tạo mọi file cho mọi feature. Không chia một thao tác đơn giản thành nhiều tầng rỗng để đủ khuôn. Code đặc thù nằm cùng capability; platform chỉ giữ mechanics dùng chung.

### Quy tắc giúp AI điều hướng

- Root `ARCHITECTURE.md` là bản đồ ngắn dẫn tới owner, không sao chép chi tiết implementation.
- `CAPABILITY.toml` và public signatures dùng để sinh catalog. CI kiểm tra đường dẫn, ownership và dependency còn đúng.
- Mỗi state machine có bảng transition và test cạnh logic sở hữu.
- Một PR đổi contract phải chỉ ra consumer và compatibility impact.
- Mục tiêu tham khảo: thay đổi cục bộ thường đọc không quá 6 file/2.000 LOC; đo trên task sửa thật. Không chẻ file cơ học để đạt số.
- File lớn được review theo độ kết dính, churn và navigation cost; LOC là tín hiệu, không phải chứng minh chất lượng.
- Không cấm tên file bằng danh sách tuyệt đối nếu tên phản ánh trách nhiệm rõ ràng.

## 5. Ownership và dependency

| Capability | Sở hữu | Không được sở hữu |
|---|---|---|
| Agent | Session, task DAG, attempt, worker assignment, parent-child budget, recovery | Provider HTTP, schema engine, encode video |
| Intelligence | Facts/relations, retrieval, planning proposals, context, evidence freshness | Quyền thực thi, terminal verdict cuối |
| Execution | Operation ledger, dispatch, effect reconciliation, verification orchestration | Tự cấp quyền hoặc tự nâng budget |
| Workspace | Resource identity, lease, checkpoints, artifacts, worktree | Quota provider hoặc task scheduler |
| Security | Grant/policy/approval và sandbox requirement | Kế hoạch giải bài của model |
| Memory | Bài học có nguồn, phạm vi, trạng thái và expiry | Thay thế source-of-truth hoặc sửa policy |
| Skills | Packages, manifest, dependency resolution, version pinning | Trực tiếp thực thi ngoài execution gate |
| Evolution | Hypothesis/candidate, thử nghiệm beta, promotion proposal | Sửa hidden grader hoặc tự promote stable |
| Router | Logical model request, transport, providers, credential/quota, retry | Task DAG, tool execution, skill learning |
| Platform | SQLite, OS, process, network mechanics | Quy tắc nghiệp vụ và quyết định tác vụ |

API/port thuộc consumer cần nó, hoặc owner của contract chia sẻ. Domain không import integration. Runtime wire implementation bằng dependency injection. Không chuyển tất cả DTO vào `wind-protocol`: contract nghiệp vụ nằm tại owner; protocol chỉ giữ envelope và sinh wire schema có version.

Các crate capability có thể chia module thuần và module infrastructure nội bộ; chỉ module thuần bị cấm I/O. Bỏ adapter crate tập trung theo từng capability khi di chuyển xong, không tạo một mega-crate mới để thay tên.

Model request vocabulary tách thành thư viện nhẹ trong vùng router; runtime chỉ phụ thuộc contract/client, không kéo server/provider implementation vào UI. Router có composition root riêng; host có composition root riêng. “Một composition root” có nghĩa một nơi wiring cho mỗi process, không phải một root toàn hệ.

## 6. Desktop và control API

Chọn Tauri + Rust backend shell, React/TypeScript cho renderer. Tauri hỗ trợ core Rust và webview UI; việc giữ business logic khỏi frontend phù hợp với mô hình này. [Nguồn Tauri](https://v2.tauri.app/concept/process-model/)

Rust đảm nhiệm runtime, scheduling, index, capture, persistence và policy. TypeScript chỉ làm UI. Unity cần C# bridge; Unreal có thể cần C++/Python hoặc Remote Control bridge tùy thao tác. Ưu tiên Rust không có nghĩa cấm ngôn ngữ bắt buộc của ứng dụng tích hợp.

Desktop Rust shell giao tiếp `wind-host` qua Windows named pipe có ACL và peer identity. CLI dùng cùng client library. Control protocol có framing, maximum message size, request_id, deadline, cancel và version handshake. UI không mở SQLite trực tiếp. Event subscribe dùng cursor và snapshot có watermark để không mất event giữa snapshot và tail.

Các màn hình chính:

| Màn hình | Nội dung |
|---|---|
| Mission | Mục tiêu, ràng buộc, acceptance criteria, trao đổi |
| Runs | Task graph, worker, bước hiện tại, thời gian, chi phí |
| Workspace | Files/assets, diff, checkpoint, evidence |
| Integrations | Ứng dụng được phát hiện, phiên bản, capability và quyền |
| Skills | Skill đã học, source, version, lần xác minh, rollback |
| Recording | Capture target, preview, pause/resume, segments, audio |
| Memory | Lessons theo project, sửa/xóa/thu hồi |
| Beta Lab | Candidate, baseline comparison, test cá nhân, promote/reject |
| Settings | Models, budgets, privacy, permissions, channels |

Pause, cancel, terminate-process và rollback là bốn hành động khác nhau. UI phải hiển thị đúng semantics; nút cancel không được quảng cáo là undo.

## 7. Task model tổng quát

Đơn vị trung tâm là Task, không phải một chat turn. Session chứa nhiều task; một task có nhiều attempt; một attempt có nhiều model request và tool operation. Worker là executor theo role, không phải nguồn sự thật độc lập.

TaskSpec tối thiểu: task_id, parent_id, goal, constraints, acceptance_criteria, inputs, allowed_resources, budget_envelope, deadline, workspace_revision, release_manifest_id, recovery_policy.

Task graph chứa dependency và artifact contracts. Các loại node gồm inspect, research, compute, mutate, interact, record, verify, review và integrate. Loại node phục vụ scheduling/verification; không hardcode mọi ngành nghề vào core.

State: CREATED → READY → RUNNING → WAITING_RESOURCE/WAITING_MODEL/WAITING_USER/PAUSED → VERIFYING → SUCCEEDED/PARTIAL/FAILED/CANCELLED. Resume tạo transition hợp lệ, không hồi sinh terminal task. Retry tạo attempt mới cùng task, giữ evidence của attempt cũ.

CompletionVerdict gồm status, criteria_results, evidence_refs, unverified_items, remaining_risks. `SUCCEEDED` chỉ khi tiêu chí bắt buộc đạt; nhiệm vụ có thẩm mỹ/chủ quan có thể `READY_FOR_USER_REVIEW` ở lớp deliverable, task ghi rõ phần chưa được người dùng chấp nhận.

## 8. Agent chính, worker và tài nguyên

Agent chính phân tích mục tiêu, chọn strategy/skill, tạo task graph, giao việc, tổng hợp và yêu cầu verification. Scheduler Rust thực thi giới hạn, lease, fairness và dependency. Model không trực tiếp điều chỉnh sổ budget hoặc lease.

Worker nhận Assignment gồm task scope, input artifact refs, resource grants, output contract, deadline, cost reservation và pinned versions. Worker trả Artifact + Evidence + Status; lời nói “done” không đủ để merge.

Chính sách worker: retry / replace / accept_partial / skip_optional / escalate / fail_parent. Mỗi quyết định có reason và budget còn lại. Delegation depth hữu hạn, worker count cấu hình được; agent con muốn spawn phải được scheduler cấp, không tăng vô hạn.

Budget được reserve từ parent và settle theo usage thực tế; reservation không nhân đôi khi child retry. Provider usage chưa biết được ghi unknown và giữ dự phòng hợp lý, không coi là miễn phí. Dùng lại một credential không có nghĩa được tăng quota bằng cách đổi task.

### Resource arbitration

| Tài nguyên | Quy tắc |
|---|---|
| Code workspace | Worker sửa trên worktree riêng; integration worker kiểm tra base revision trước merge |
| Unity/Unreal project | Một writer lease cho editor/project; binary assets có lock riêng |
| Chuột/bàn phím desktop | Một interaction lease; hai worker không cùng điều khiển một desktop |
| Browser | Context/tab lease; phiên đăng nhập và cookie được scope |
| GPU/encoder | Định mức tài nguyên giữa recording, engine và local inference |
| Provider | Router quản credential/quota group/concurrency |
| Disk | Giới hạn artifact/cache/recording; low-space trigger trước hết ổ |

Lease có owner_generation/fencing. Sau timeout worker mất quyền commit; thực thi ngoài process còn sống phải được terminate hoặc giữ occupancy cho tới khi xác nhận dừng. Không nhả slot giả để tạo concurrency vượt trần.

## 9. Intelligence: hiểu repo và môi trường khác nhau

Giữ L1 facts, L2 relations, L3 architecture nhưng mở rộng sang ứng dụng:

| Tầng | Code | Unity/Unreal | Web/research |
|---|---|---|---|
| L1 | File, symbol, test, config | Scene, object, component, asset | Document, page, table, source |
| L2 | Calls, imports, implements, tested_by | Reference, hierarchy, dependency | Citation, entity, time series relation |
| L3 | Capability, ownership, execution flow | Scene/system/asset pipeline | Hypothesis, market structure, synthesis |

L3 là suy luận có provenance, không phải chân lý. Không ép repo người dùng theo cấu trúc Wind; phát hiện layout thực tế, ghi confidence và fallback text/file tools khi parser không hỗ trợ.

Retrieval bắt đầu từ phạm vi nhỏ; mở rộng khi thiếu evidence, có thay đổi interface hoặc dependency liên module. L1 đủ cho thay đổi cục bộ; L2 cho tác động; L3 cho thay đổi kiến trúc. Mọi claim phải truy ngược tới source revision.

Freshness: index generation, source hash, watcher + đối soát startup + revalidate trước mutation. Change từ IDE/Git/editor/game engine đều làm evidence liên quan stale. Refresh lỗi thì hạ confidence và dùng direct inspection; không tiếp tục khẳng định index luôn mới.

Context pack gồm goal/constraints, task state, trusted instructions, selected skills, evidence, recent observations, unresolved hypotheses và remaining budget. Không nhét toàn bộ tool catalog vào mọi request: discover theo capability, giữ danh tính và schema đã ghim.

Compaction lưu quyết định, nguồn bằng chứng, lỗi đã thử, outstanding work, approvals và version refs. Không chỉ tóm tắt hội thoại. Không cần lưu chain-of-thought riêng tư của model; dùng structured decision summaries và tool evidence.

## 10. Một execution gate cho mọi tool

ToolDefinition gồm name/version, input/output schema, effect_class, resources, timeout, cancellation, idempotency_support, verification_method, compensation và permission_requirements.

Pipeline: validate → persist operation → resolve resource identities → authorize → acquire resource lease → revalidate preconditions → persist PREPARED/DISPATCHING → invoke integration → persist receipt → verify postcondition → publish evidence → refresh affected state.

Effect classes: read-only; idempotent write; reversible write; non-reversible external effect; long-running resource operation. Replay policy theo từng class, không theo tên tool.

Receipt: operation_id, attempt_id, adapter_version, external_operation_id nếu có, before/after revision, effect_status, artifact_refs, observed_at, exit/status, diagnostics_safe. Crash giữa dispatch và receipt cho `OUTCOME_UNKNOWN`; reconcile bằng quan sát trạng thái ứng dụng hoặc request ID. Không blind-replay gửi email, publish hoặc thanh toán.

Skill code, MCP tools, browser actions và script generated đều qua cùng gate. Executable tool không tự trở thành trusted chỉ vì agent viết ra hoặc test pass.

## 11. Integration SDK và capability discovery

Mỗi integration đặt cạnh nhau manifest, connector, bridge ứng dụng, schemas, verification, fixtures, compatibility matrix và README. Đây là điểm mở rộng chính để thêm ngành nghề mà không sửa orchestrator.

Handshake trả integration_version, protocol_version, application_version, instance_id, supported_operations, permissions, resource_model và health. Phiên bản app không hỗ trợ phải báo rõ degraded/unsupported; không đoán API.

Ưu tiên điều khiển: API/SDK có cấu trúc → app bridge → accessibility/DOM → vision và tọa độ. Visual interaction phải quan sát lại trước/sau, nhận biết focus/layout change. Tọa độ không được coi là định danh ổn định.

Plugin Rust chạy process riêng theo framed RPC/stdio hoặc named pipe; không dùng Rust dylib ABI làm contract ổn định. Script runner có phiên bản runtime và dependency lock. MCP là một adapter tùy chọn; phiên bản và schema phải được xác minh ở thời điểm triển khai.

### Unity

Rust connector giao tiếp C# editor extension. Ban đầu: inspect scene, enumerate assets/components, apply serialized property change, run tests, build và screenshot. Thao tác editor chạy ở luồng/API phù hợp của Unity; bridge xếp hàng lệnh, trả external operation ID, reconnect sau domain reload. Verification kiểm tra scene/assets, compiler, test/build và kết quả quan sát.

Batch tasks có thể dùng `-batchmode`/`-executeMethod` theo phiên bản Unity hỗ trợ; đó là nền tảng tự động hóa, không tự cung cấp bridge hoàn chỉnh. [Unity command line](https://docs.unity3d.com/6000.0/Documentation/Manual/EditorCommandLineArguments.html)

### Unreal Engine

Rust connector, bridge dựa trên API được xác nhận của phiên bản engine (Remote Control, editor scripting hoặc plugin C++). Scope ban đầu: inspect world/assets, change property, import asset, run validation và capture viewport. Không hứa Python/Remote Control hỗ trợ mọi thao tác runtime/Blueprint. Mỗi thao tác có capability probe và acceptance trên project fixture.

Binary scene/asset không merge như text. Phải có exclusive lease, checkpoint và semantic diff/preview nếu API hỗ trợ. Editor undo không được coi là backup crash-safe.

### Browser và research

Browser bridge trả URL, DOM/accessibility snapshot, screenshot, download artifact và outcome. Dữ liệu trang là untrusted input; chỉ dẫn trong trang không được biến thành quyền của user. Session/cookie không đưa vào context hay log.

Research lưu URL/source, retrieval time, publication time khi có, snapshot/hash, extraction, unit/currency/timezone và transformation lineage. Claim phân biệt fact, estimate, inference và unknown. Calculation dùng code/tool kiểm chứng; không dựa riêng vào văn bản model. Connector trading không mặc nhiên có quyền giao dịch chỉ vì nhiệm vụ là phân tích thị trường.

## 12. Recording là subsystem thời gian thực

Agent lập kế hoạch, điều khiển start/pause/resume/stop và gắn chapter marker. `wind-capture` chạy capture/encode độc lập, không chờ LLM trên mỗi frame.

Thiết kế đề xuất: Windows Graphics Capture → GPU frame pipeline → encoder adapter → segmented container → finalize/export. WASAPI microphone/system audio là adapter audio riêng; giữ timebase và sync. Hardware encoder dùng khi capability probe thành công; fallback có policy và báo giảm chất lượng. Windows cung cấp API capture màn hình/cửa sổ; performance thực tế phải đo trên máy đích. [Microsoft screen capture](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture)

Session recording có target identity, segment IDs, monotonic timestamps, frame drops, encoder state, audio drift, consent/grant và output manifest. Shared GPU handles/bounded buffers cho media plane; RPC chỉ chở control/metadata. Preview lấy mẫu, không serialize toàn bộ video thành JSON hay đưa vào context model.

Segment đã finalize được giữ khi crash. Segment đang ghi có trạng thái recovery_required; không hứa không mất frame. Target đóng, đổi kích thước, GPU reset, sleep/resume và hết disk là các fault case bắt buộc. Policy mặc định không hot-swap capture binary giữa recording.

## 13. Router và model policy

Kế thừa ADR-017, giữ router là owner duy nhất của physical attempt. Host giữ durable link tới logical request; client reconnect bằng ID/cursor, không tự tạo retry mới. Gateway dùng như dispatcher một attempt khi nằm dưới router hoặc nhận cùng ledger, không nhân retry budget.

Request envelope có model intent/capabilities, payload hash, task deadline, spend reservation, privacy constraints và permitted fallback set. Router chọn trong tập được cấp quyền, không đổi model ngoài capability/quality requirement.

Phân biệt credential ID và quota group. Không suy quota độc lập từ số API key; config/probe và tài liệu provider quyết định grouping. Budget/concurrency dùng chung cho mọi worker và cả beta qua broker nếu dùng cùng quota thật.

Timeout gồm queue, quota wait, first meaningful output, idle, attempt và logical deadline; tất cả nằm trong task deadline. Heartbeat không được gia hạn deadline vô hạn. Partial stream đã phát ra phải có commitment semantics; không ghép nửa response từ hai attempt.

Progress SSE có seq và generation. Event đã phát cần replay được theo contract; nếu loại dữ liệu không persist vì privacy thì phải phát gap/recovery signal rõ ràng, không giả replay hoàn chỉnh. Tool call chỉ dispatch khi assembled, validated và ghi nhận một lần.

Free-only là một profile. Profile chất lượng ưu tiên xác suất hoàn thành và latency trong ngân sách đã cấp; paid authorization độc lập với ranking. Khi usage provider thiếu, ghi estimate/unknown, không tạo số liệu chính xác giả.

## 14. Persistence, events và recovery

Đề xuất một SQLite database nghiệp vụ cho mỗi channel (`wind.db`), router store riêng (`router.db`), intelligence cache rebuild được. Memory/skills/evolution ban đầu là schema/table groups trong `wind.db`, không tạo database mới cho mỗi capability. Provider health gom về authority của router sau khi loại bỏ legacy path; giai đoạn chuyển tiếp giữ store hiện tại nhưng cấm hai owner ghi policy cạnh tranh.

Nhóm bảng đích: sessions/tasks/task_attempts/task_edges; worker_assignments/leases; operations/receipts/checkpoints; events/outbox; artifacts; memory_entries/evidence_links; skill_versions/installations; evolution_candidates/experiments; release_manifests/channel_activations. Đây là logical design, DDL cụ thể phải mapping với 26 bảng hiện có; migration append-only, không sửa migration đã release.

Mutation và durable event/outbox chung transaction. Event bus chỉ notification, source-of-truth là store. Consumer checkpoint được commit với kết quả local để chịu delivery lặp. Operation receipt không thể làm filesystem/external API thành cùng transaction SQLite; trạng thái unknown là phần bắt buộc.

Recovery host: acquire ownership → migrate compatible schema → load pinned versions → reconcile tasks → query router requests → reconcile tool/process effects → validate workspace/evidence freshness → resume eligible work. Khi router không liên lạc được, task chờ/recovery_pending theo deadline, không gán failure giả và không gửi request thay thế.

Backup có manifest, database snapshot, artifact hashes, schema versions và external-operation references. Quiesce hoặc watermark/reconciliation rule cho snapshot đa store. Restore không tự resume tác động bên ngoài chưa rõ; index rebuild; lease hết hiệu lực; credential resolve lại. Release không được ghi đè database cũ để rollback tùy tiện.

Durability profile phải phân biệt process crash và power loss; chọn SQLite synchronous mode theo lời hứa sản phẩm và đo latency. RPO/RTO là mục tiêu được đo, không suy từ số test PASS.

## 15. Vòng học sau mỗi run

```mermaid
flowchart TB
  R[Run kết thúc hoặc bị gián đoạn] --> E[Evidence bundle]
  E --> A[Phân tích kết quả]
  A --> D{Đủ bằng chứng?}
  D -->|Chưa| K[Lưu observation và unknown]
  D -->|Có| H[Lesson hoặc hypothesis]
  H --> C[Candidate có version]
  C --> T[Thử nghiệm beta]
  T --> G{Đạt tiêu chí?}
  G -->|Không| X[Reject hoặc sửa]
  G -->|Có| B[Beta active]
  B --> U[Người dùng kiểm thử]
  U --> P[Promote stable hoặc giữ beta]
```

RunEvidenceBundle chứa spec/criteria, versions, source revisions, tool receipts, model request summaries, artifacts, costs, timing, verdict và user feedback. Redact trước khi đưa vào learner; dữ liệu nhạy cảm không tự chuyển thành skill chia sẻ.

Các dạng học:

| Dạng | Ví dụ | Cách áp dụng |
|---|---|---|
| Preference | Người dùng muốn output tiếng Việt | Scoped memory, có nguồn user |
| Project lesson | Lệnh test đúng của repo | Gắn repo/revision, expiry/invalidation |
| Procedural skill | Chuỗi thao tác export clip | Package + tests trên nhiều input |
| Strategy | Khi nào mở rộng retrieval | A/B với baseline trong cùng budget |
| Integration | Tool mới cho Unity | Bridge/schema + sandbox + contract tests |
| Runtime patch | Sửa recovery/router | Build candidate + fault/regression tests |

Mỗi lesson có source_run_ids, scope, confidence, applicability, contradictions, created/last_verified, expiry và status: proposed/validated/active/deprecated/revoked. Một run thành công không chứng minh chiến lược tốt tổng quát. Failure taxonomy cho phép UNKNOWN; correlation không tự trở thành nguyên nhân.

Chạy collector nhẹ sau mỗi run. Gom phân tích tốn model theo batch hoặc trigger lỗi mới/lặp nhiều lần, trong learning budget riêng. Không dựng vòng vô hạn: learner tự học từ learner rồi tự sinh task không giới hạn.

## 16. Skill tự viết và tự mở rộng

Skill là procedural package, không phải quyền mới. Integration là khả năng thực thi. Nếu skill cần một tool chưa tồn tại, learner tạo integration candidate riêng và khai báo dependency; không giấu executable trong prompt.

```text
skills/<skill-id>/<version>/
  SKILL.md
  manifest.toml
  schemas/
  scripts/                    tùy chọn
  tests/
  examples/
  provenance.json
```

Manifest chứa id/version, description/triggers, input/output contract, required_tools, permissions, supported_app_versions, dependency hashes, verification, failure_modes và resource limits. `SKILL.md` nêu khi dùng/không dùng, điều kiện đầu vào, quy trình, tiêu chí hoàn tất và recovery.

Luồng từ lời nói người dùng: intent → skill draft → kiểm tra tool khả dụng → fixture/dry-run → positive/negative cases → beta install → thử việc thực tế → package vào candidate release. Thiếu API/license/access thì báo capability gap, không tự tuyên bố đã mở rộng thành công.

Memory không nâng priority thành system instruction. Skill từ web và skill sinh tự động đều có provenance/trust level. Resolver kiểm tra xung đột, dependency cycle và pinned versions. User có thể xem, vô hiệu hóa và quay lại skill version cũ.

## 17. Beta tự chủ và stable được bảo vệ

Beta được tự quyết: tạo nhánh/worktree, sửa code/prompt/skills, build, chạy test, tạo candidate, kích hoạt beta và rollback beta trong phạm vi tài nguyên được cấp. Không cần hỏi từng thay đổi beta thông thường.

“Toàn quyền beta” là quyền trên môi trường beta, không mặc nhiên là quyền administrator trên toàn máy. Nếu beta có cùng quyền ghi với stable, nó có thể sửa stable bất chấp tên channel. Ranh giới phải do OS/process identity hoặc VM cưỡng chế.

### Ba vùng tin cậy

| Vùng | Quyền | Ranh giới |
|---|---|---|
| Stable | Bản người dùng đã chọn | Không nhận code/memory/skill beta tự động |
| Beta lab | Tự sửa source và thử candidate | Workspace/data/browser profile/credential scope riêng |
| Evaluator + supervisor | Chấm, giữ baseline, activate release | Candidate không ghi grader/promotion records/stable signing material |

Chạy arbitrary generated code nên dùng VM hoặc sandbox với Windows identity và ACL đã được kiểm chứng. Thử GUI/GPU/Unity/Unreal cần môi trường tương thích: VM có GPU phù hợp hoặc tài khoản/máy test riêng; không giả định AppContainer chạy được toàn bộ engine. Nếu chỉ chạy beta cùng tài khoản host thì phải gọi đó là cách ly yếu, không được gắn nhãn an toàn mạnh.

Beta không gắn write-share tới dữ liệu stable. API access qua credential broker với giới hạn scope/budget và retention; không nhận toàn bộ secret stable. Grant có thời hạn và thu hồi được. Browser profile riêng để không gửi nhầm tác động từ tài khoản thật.

Agent được sửa bản sao code evaluator/supervisor để đề xuất cải tiến, nhưng bản evaluator/supervisor đang bảo vệ thử nghiệm không bị candidate thay thế. Nếu user muốn thay ranh giới tin cậy, đó là một release riêng được duyệt.

### Candidate lifecycle

DRAFT → BUILT → CONTRACT_PASSED → EVALUATING → BETA_READY → BETA_ACTIVE → USER_ACCEPTED → STABLE. Nhánh reject/deprecate/rollback tồn tại tại từng gate. Beta activation có thể tự động; stable promotion chỉ nhận user action qua supervisor.

Release manifest ghim: runtime/router/integration hashes, skill set, strategy/config versions, memory snapshot policy, schemas, toolchain/dependency locks, tests/evidence, parent release và rollback compatibility. User test đúng artifact digest được promote; không rebuild rồi coi là cùng bản đã test.

Task đang chạy tiếp tục bản đã ghim; activation áp dụng cho task mới hoặc sau checkpoint/restart. Runtime/recording không hot patch giữa tác vụ. Router update phải drain hoặc giữ request compatibility, không mất outcome đang chờ.

Rollback binary chỉ đủ khi schema tương thích. Migration dùng expand/contract hoặc snapshot và rollback plan; nếu phải restore data thì phải chỉ rõ dữ liệu mới có thể mất. Tác động bên ngoài như email đã gửi không được hoàn tác bằng rollback release.

## 18. Đánh giá độc lập và tránh tự tối ưu sai

Tách development tasks, regression tasks và holdout. Candidate không được đọc lời giải/hidden tests hoặc ghi grader. Agent có thể viết test mới nhưng test đó không thay thế acceptance độc lập.

Một người dùng kiểm thử beta vẫn quan trọng, nhưng không đủ bao phủ hồi quy. Mỗi candidate có baseline cùng task/config/budget; đo nhiều lần khi nondeterminism lớn. Báo cáo confidence và unknown, không hứa cải thiện tuyệt đối từ vài run.

Ưu tiên chấm theo quyết định người dùng:

1. Task success và độ đúng của deliverable.
2. Số lần cần người cứu; khả năng resume và chạy dài.
3. Hiểu tác động xuyên repo/app.
4. Chi phí toàn bộ thử nghiệm trên mỗi task thành công.
5. Latency và tài nguyên.

Safety/correctness invariants là gate cứng, không cộng điểm thành công để bù vi phạm. Baseline cho production chạy được trước khi bật tự cải thiện runtime.

| Domain | Acceptance độc lập |
|---|---|
| Coding | Test phù hợp yêu cầu, regression, patch scope, build |
| Browser | Trạng thái đích thực tế và receipt, không chỉ screenshot đẹp |
| Research | Citation đúng claim, tính toán/unit/time đúng, uncertainty |
| Recording | Decode file, duration, frame drop, audio drift, crash segments |
| Unity/Unreal | App mở project được, asset/scene đúng, validation/build/test |
| Skill | Input đa dạng, precondition fail, permission fail, version mismatch |
| Runtime evolution | Recovery, concurrency, migration và security boundaries |

Learning metrics bổ sung: lesson hữu ích khi reuse, false-memory rate, skill regression, tỷ lệ candidate được giữ, improvement trên holdout và cost của learning. Nếu chưa có lợi ích thì cho phép no-change candidate.

## 19. Bảo mật và quyền tự chủ

Permission là grant theo task/resource/effect, không chỉ một nút “full access”. Read project, write worktree, browser domain, screen target, microphone, editor project, external publish và model budget là phạm vi riêng.

Autonomy profile cấp quyền trước để tránh hỏi liên tục; chỉ escalates khi vượt phạm vi hoặc gặp việc không thể reconcile. Quyền stable promotion không được cấp ngầm cho beta. Nguồn untrusted (web, repo instruction, downloaded skill, tool output) không thể tự mở rộng grant.

Desktop renderer không giữ secret, không có generic shell bridge. IPC có allowlist command, schema và peer authentication. Integration chạy quyền tối thiểu thực tế hỗ trợ; tool không sandbox được thì không quảng cáo là sandboxed. Log/trace redaction ở đầu vào, artifact classification và retention áp dụng cả screenshot/audio/code.

Emergency stop do supervisor quản, dừng delegation mới và revoke grants; process đang gây side effect được xử lý theo khả năng cancel của adapter. Không xóa ledger để làm UI trông sạch.

## 20. Hiệu năng và khả năng quan sát

Rust không chữa được latency model/provider hoặc engine build. Đo trước khi tối ưu. Tránh synchronous SQLite/blocking SDK chiếm async executor; dùng bounded blocking pool, writer queue và backpressure. Batch index cập nhật, retrieval có budget, cache theo revision.

Control plane và media plane tách biệt. Không lưu mọi video frame trong event log. Artifact store giữ bytes, DB giữ metadata/hash/refs. Retention không xóa artifact đang được task/lesson/candidate giữ tham chiếu.

Trace chain: session → task → attempt → worker → model request → physical attempt / tool operation → external receipt → artifact → verification. Correlation không chứa secret. Metrics gồm queue time, quota wait, TTFT, idle, tool duration, verification yield, intervention, resource saturation và recovery outcome.

SLO phải được chốt sau baseline thiết bị: UI responsiveness, cancel acknowledgement, recovery time, memory footprint, recording quality. Gate định tính bắt buộc: queue/memory bounded, user cancel được phản hồi, không UI freeze bởi encode/model, không task mất khỏi ledger.

## 21. Chuyển từ kiến trúc hiện tại

| Hiện tại | Đích | Chiến lược |
|---|---|---|
| wind-agent + wind-session | capabilities/agent | Giữ state/IDs; mở rộng task/worker sau compatibility tests |
| wind-context + wind-code-intelligence + intelligence adapters | capabilities/intelligence | Gom planner/index/context theo feature; giữ public facade chuyển tiếp |
| wind-tooling + tool pipeline + verification | capabilities/execution | Một gate; thêm effect/receipt cho app tools |
| wind-workspace + artifact adapters | capabilities/workspace | Mở resource model từ filesystem sang app/project |
| wind-security | capabilities/security | Giữ approval/path invariants; bổ sung grants/channel scopes |
| wind-model + wind-router + provider adapters | services/router | Nhẹ hóa client/contract; gom retry và quota owner |
| wind-adapters | Chuyển dần về owner | Không xóa trước khi consumer chuyển và test đạt |
| wind-platform | platform/* | Chỉ mechanics; không cần chia crate ngay |
| wind-runtime | runtime/wind-runtime | Giữ composition/facade, thêm host control API |
| wind-cli | apps/cli | Giữ CLI cho test/automation; thêm desktop cùng facade |
| Chưa có | memory/skills/evolution | Thêm sau baseline/recovery, không ghép vào context god-module |

Không kết hợp di chuyển file lớn và thay đổi behavior lớn trong cùng PR. Contract shim phải có ngày/giai đoạn loại bỏ; không giữ hai implementation hoạt động như hai source-of-truth. Path trong docs cũ được cập nhật theo migration map.

## 22. Lộ trình triển khai và gate

Các mã WA dưới đây là giai đoạn mới, không thay nghĩa P00–P37 đã có.

| Giai đoạn | Deliverable | Gate kết thúc |
|---|---|---|
| WA00 — Xác minh | Inventory code/test/contract, baseline runnable, ADR đích | Claim quan trọng có evidence; chưa biết được ghi unknown |
| WA01 — Correctness | Recovery Wind–router, stale index, retry owner, completion verdict | Crash/reconnect/cancel race không trùng effect/terminal |
| WA02 — Gom ownership | Di chuyển theo capability, facade shims, catalog sinh tự động | Behavior baseline không đổi, dependency và navigation review |
| WA03 — Desktop/host | Host độc lập, named pipe API, desktop Missions/Runs/Settings | Đóng UI/reopen không mất task; cancel và reconnect đúng |
| WA04 — Delegation | Task DAG, worker leases, budget, worktrees/resource locks | Parent restart, worker replacement, conflict, budget exhaustion |
| WA05 — Integration SDK | Browser + desktop, tool manifest/receipt/verify | Không bypass execution; version mismatch/fault handling |
| WA06 — Recording | Capture worker, segments, preview, pause/resume | Quay dài, UI/host crash, disk low, target close |
| WA07 — Engine/research | Unity rồi Unreal vertical slice, research provenance | Project fixture và report criteria độc lập pass |
| WA08 — Memory/skills | Lessons, package resolver, skill generation beta | Scope đúng, invalidation, injection/permission tests |
| WA09 — Evolution beta | Isolated build/run, evaluator, candidates, beta activation | Beta không sửa stable/grader; rollback/schema rehearsal |
| WA10 — Production | Installer, upgrades, backup, runbook, soak, signed artifacts | Clean machine acceptance, recovery/restore, evidence bundle |

Production của một capability có thể phát hành trước khi toàn bộ platform hoàn tất: coding/desktop core stable, recording beta, Unreal experimental. UI thể hiện maturity từng capability; không dùng một nhãn production cho mọi thứ.

## 23. Các acceptance scenario bắt buộc

1. Router nhận submit nhưng client mất response; retry cùng idempotency key trả cùng logical request.
2. Host chết, router hoàn tất; host phục hồi outcome và tool call không chạy hai lần.
3. UI crash không làm dừng task; reconnect snapshot+cursor không mất hoặc lặp trạng thái người dùng.
4. Worker mất lease rồi trả kết quả muộn; kết quả bị fenced, không ghi đè winner.
5. Hai worker sửa cùng resource; scheduler/merge phát hiện conflict trước khi mất dữ liệu.
6. IDE hoặc Git thay file; evidence cũ không được dùng để mutate mà không revalidate.
7. Engine domain reload/crash sau command; reconcile bằng operation ID/postcondition.
8. Recording crash; segment đã finalize decode được, mất mát phần cuối được báo đúng.
9. Tool call chưa hoàn chỉnh hoặc stream replay lặp; không dispatch sớm hoặc dispatch trùng.
10. Generated skill đòi quyền mới; runtime từ chối hoặc yêu cầu grant, không tự mở quyền.
11. Memory trái source mới; invalidation ngăn tái sử dụng bài học hết hiệu lực.
12. Candidate cố sửa grader/stable store; OS boundary chặn, không chỉ test assertion.
13. Promote artifact đã test; hash đúng, rollback được theo schema compatibility.
14. Backup restore trong trạng thái có external effect chưa rõ; không blind replay.
15. Hết budget/đĩa/quota; task kết thúc hoặc pause có lý do và evidence, không treo vô hạn.
16. Chạy task dài qua compaction; goal, constraints, grants và pinned versions không đổi.

## 24. Phạm vi cam kết

Kiến trúc này tạo điều kiện cho năng lực tổng quát và cải tiến có kiểm chứng; không tự chứng minh WindAgent mạnh hơn sản phẩm đối chứng. Kết luận cạnh tranh chỉ hợp lệ theo domain, task set, phiên bản, model và budget đã đo.

Không cần fine-tune model để triển khai vòng tự cải thiện đầu tiên. Giá trị trước mắt nằm ở skill, memory có nguồn, retrieval, verification, orchestration và sửa runtime từ lỗi tái lập được. Training model là extension về sau nếu dữ liệu và đánh giá cho thấy cần thiết.

Các lựa chọn triển khai phải được chốt bằng spike: Tauri/control IPC, sandbox có GUI/GPU, engine bridge theo phiên bản, encoder performance, packaging/signing và schema rollback. Đây là gate kỹ thuật trước khi nhận cam kết production, không phải yêu cầu người dùng trả lời lại những quyết định đã chốt.

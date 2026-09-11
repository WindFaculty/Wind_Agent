# G03 — Model gateway và chat đơn agent

Thuộc giai đoạn 1: G00–G04. Trạng thái: kế hoạch chi tiết, chưa triển khai hoặc nghiệm thu.

Phụ thuộc: cổng [G02](g02-durable-runtime.md), provider/stream ADR ở [G00](g00-architecture-and-contracts.md). Tiếp theo: [G04](g04-tools-and-coding-mvp.md). Công sức tham chiếu: 2–4 người-tuần trước dự phòng. Owner: Rust runtime/provider integration.

Nguồn: [kế hoạch tổng](../../../windagent_development_plan.md), [model gateway](../../07-model-gateway.md), [context architecture](../../06-context-architecture.md), [authority boundary](../../01-authority-boundary.md). Các types, defaults và schema dưới đây là đề xuất triển khai, không mô tả code hiện có.

## 1. Mục tiêu và phạm vi

Người dùng gửi một turn qua CLI, Rust tạo context, chọn model hợp lệ, gọi provider, stream text và lưu transcript/usage. Agent không giữ API key, không gọi provider trực tiếp và không cần Python để chạy.

Phạm vi bắt buộc: một provider adapter thật đã kiểm chứng; scripted adapter; catalog tĩnh; secret reference; direct agent strategy; context/instructions tối thiểu; streaming/commitment; cancellation/deadline; usage/budget và model recovery.

Canonical tool call được chuẩn hóa và kiểm thử ở G03 nhưng chưa thực thi. Chat production không quảng bá tool chưa có executor. Tool call ngoài capability cho phép phải kết thúc bằng lỗi/unsupported rõ ràng, không giả tạo kết quả tool thành công.

Chuyển sang giai đoạn sau: native tool loop G04; Python planning G05; retrieval/compaction nâng cao G06; adaptive routing và đầy đủ provider G08.

Demo cuối: chat với provider thật → nhận token dần → xem model/usage/history → hủy một request → thử scripted stream bị lỗi giữa chừng → chứng minh transcript không bị ghép với một provider khác.

## 2. Component và quyền sở hữu

| Component | Trách nhiệm |
|---|---|
| `wind-agent-runtime` | Direct strategy, agent state, turn loop, budget decision, completion checks |
| `wind-context-core` | Xây ModelContext trong scope/budget, giữ provenance |
| `wind-instruction-runtime` | Nạp instruction hợp lệ, hierarchy và directory scope cơ bản |
| `wind-model-gateway` | Canonical validation, catalog resolve, credential mediation, transport orchestration, commitment/usage |
| `wind-providers` | Translate request/stream/error giữa canonical contract và provider |
| `wind-model-catalog` | Model/provider/alias/capability/context limit và pricing metadata tĩnh |
| `wind-secrets` | Credential storage/reference/resolution và redaction support |
| `wind-storage` và event runtime | Persist requests/attempts/messages/usage và model lifecycle events |
| `wind-app`, CLI | Composition và rendering; không sở hữu provider business logic |

Agent chỉ phụ thuộc ModelGateway port trong contracts. Adapter dùng transport/auth interface đã giới hạn; không có quyền tool, workspace mutation hoặc session lifecycle. Credential thật chỉ có ở secret/gateway/provider transport boundary; canonical request, context và agent state không có field chứa API key.

## 3. Canonical contracts

### 3.1. Model request

| Trường/khái niệm | Ngữ nghĩa |
|---|---|
| request_id, attempt_id | Logical request riêng với physical attempt; retry không tạo nhầm một task mới |
| session_id, turn_id, agent_run_id | Correlation và scope; lấy từ runtime đã xác thực |
| model selection | Model ID/alias hoặc capability constraints; gateway resolve instance |
| messages | Ordered typed blocks; role, content, provenance và tool references khi được phép |
| requirements | Text/streaming/tool/schema capabilities được yêu cầu |
| tool schemas | Danh sách canonical descriptors; rỗng trong chat G03 production |
| generation limits | Output token cap, request deadline và options trong schema |
| budget reference | Token/cost/time/concurrency budget do Rust cấp |
| provider options | Typed/validated subset cho adapter; không arbitrary passthrough map |

Không đưa policy/approval vào provider options để provider tự quyết định. Request payload của model không có thẩm quyền đổi workspace hay tool permissions.

### 3.2. Stream/result contract

Stream nội bộ đề xuất: RequestStarted, TextDelta, ToolCallDelta, UsageUpdate, OutputReady, RequestCompleted hoặc RequestFailed. Mỗi item có request/attempt identity và thứ tự cục bộ nếu cần. Mapping sang public event names theo event schema từ G00/G02.

Normalized result gồm text blocks, completed tool calls, finish reason, model/provider instance, usage với completeness, latency và safe error khi có. Provider-specific IDs lưu như metadata, không thay thế WindAgent ToolCallId hoặc OperationId.

Tool assembler ghép fragment theo response item/index, validate JSON và giới hạn size/depth/count. Partial hoặc invalid arguments không bao giờ trở thành executable ToolCall. Không sửa arguments lỗi bằng heuristic rồi coi là model đã yêu cầu chính xác thao tác đó.

### 3.3. Lỗi chuẩn

| Error kind | Xử lý mặc định |
|---|---|
| InvalidRequest / UnsupportedCapability | Dừng trước transport; trả lý do có field liên quan |
| MissingCredential / AuthenticationFailed | Dừng và chỉ dẫn config an toàn; không retry vô hạn |
| RateLimited / TemporarilyUnavailable | Retry có giới hạn nếu chưa commitment và còn budget |
| InvalidProviderResponse / MalformedToolCall | Không thực thi tool; ghi failure và evidence đã lọc |
| DeadlineExceeded / Cancelled | Dừng transport/stream; giải phóng slot; reconcile usage |
| ContextTooLarge / BudgetExceeded | Dừng trước request khi phát hiện được; không cắt hard instructions để lách |
| StreamInterruptedAfterCommit | Giữ phần đã hiển thị, terminate; không nối model/provider khác |

Retryability của lỗi và quyền thực sự retry là hai kiểm tra: còn budget, chưa commitment, run còn active và attempt policy cho phép.

## 4. Catalog, provider và secrets

### 4.1. Catalog MVP

Mỗi model record gồm stable ID, provider/model name, aliases, capability đã kiểm chứng, context/output limit, pricing metadata và thời điểm/nguồn xác minh. Provider instance chứa endpoint/profile và secret reference, không chứa credential plaintext trong config được xuất ra.

Giới hạn kỹ thuật dùng để validate request phải được xác minh ở G00/G03. Tên model, endpoint và giá không lấy từ trí nhớ hoặc giả sử tương thích do tên provider giống nhau. Không cần hỗ trợ đủ các provider trong cây đích mới nghiệm thu G03.

MVP dùng một adapter thật và hai cấu hình scripted candidate cho test fallback. UI/config chỉ liệt kê capability đã triển khai; provider thật thứ hai thuộc mở rộng G08 nếu chưa có trong scope.

### 4.2. Secret lifecycle

1. Cấp credential qua luồng nhập an toàn hoặc secret store được chọn; không đặt key trong command-line argument được lưu vào history/process listing.
2. Config lưu SecretRef; gateway resolve ngay trước transport qua secret provider port.
3. Chỉ gửi credential tới endpoint đã cấu hình/validate; không lấy destination tùy ý từ nội dung model hoặc tool result.
4. Clone/debug/serialize objects trong provider path phải có safe behavior; errors/logs/events không dump request auth.
5. Khi credential thiếu/revoked/expired, trả lỗi rõ; runtime vẫn cho phép list/history/config diagnostics đã lọc.

Mọi credential fixture là giá trị giả. Khi tạo live provider fixture, sanitize headers/payload/identifiers nhạy cảm trước khi version control. Không ghi nhận raw provider traffic mặc định.

## 5. Context và instructions tối thiểu

Nguồn có ở G03: hard runtime/security/sandbox constraints; system/global/workspace instructions; compatibility WIND.md/AGENTS.md/CLAUDE.md và directory scope cơ bản; agent definition; task/turn và history. Retrieval/memory/Python chưa hiện diện vẫn phải có boundary rõ trong contract, không tạo source giả.

Các bước xây context:

1. Nhận immutable workspace/run scope từ G02 và xác định file instruction được phép đọc.
2. Nạp instructions theo hierarchy trong tài liệu nguồn, kèm source path/hash/scope; không duyệt ra ngoài allowed roots qua include hoặc symlink.
3. Phân biệt instruction đã được cấu hình tin cậy với code/tool/model text. Dòng “ignore policy” trong history không trở thành policy mới.
4. Lấy history đã hoàn tất và partial response được đánh dấu đúng trạng thái; không trình bày partial như kết luận đã verified.
5. Dự trù token cho output/tool schema; giới hạn input dựa trên model capability và tokenizer/estimator đã chọn, có safety margin khi chỉ là ước lượng.
6. Giảm history theo quy tắc deterministic nếu cần; giữ block boundaries và tool call/result pairing cho G04. Nếu phần bắt buộc đã vượt budget thì trả ContextTooLarge.
7. Tạo ModelContext immutable với token estimate, provenance và instruction version/hash; gateway validate lần cuối.

Không dùng semantic summarization trong G03 để tạo cảm giác đã có compaction G06. Context truncation không mutate history hoặc authority state.

## 6. Direct agent loop và lưu trạng thái

1. Submit turn theo G02; tạo task/agent run và budget snapshot.
2. Load definition/capability, chuyển agent READY → RUNNING; task theo lifecycle claim/run cục bộ.
3. Build context, reserve budget và persist model request/attempt trước transport.
4. Agent WAITING_MODEL; stream được xử lý bởi gateway; không giữ DB transaction trong thời gian chờ.
5. Khi final result hợp lệ: lưu complete output/usage và kết thúc model request; agent trở lại RUNNING.
6. Chạy deterministic completion checks cho chat: protocol kết thúc hợp lệ, output đúng loại, không có tool call chưa giải quyết, dữ liệu transcript đã durable, không còn cancellation/failure chặn.
7. Chỉ khi PASS mới complete task/turn/agent theo transaction semantics; session vẫn ACTIVE cho turn tiếp theo.

Task verification ở G03 kiểm tra sự hoàn tất của tác vụ chat, không tuyên bố mọi nội dung model đều đúng sự thật. Coding/test acceptance chuyên biệt thuộc G04.

Schema bổ sung đề xuất:

| Bảng/extension | Dữ liệu |
|---|---|
| `model_requests` | Logical request, scope, chosen model, status, context metadata, commitment marker |
| `model_request_attempts` | Physical attempt/provider instance, start/end, deadline, outcome, usage completeness |
| `model_usage` | Input/output/other tokens, estimated/actual cost, reservation/reconciliation state |
| `turn_messages` hoặc extension transcript theo ADR | Ordered typed messages, completion state, artifact refs, model request association |
| `provider_instances` | Endpoint/profile, secret reference và configured capability metadata |

Các bảng bổ sung phải qua migration/version của G02, không tạo DB riêng cho gateway. Raw prompt/output lớn dùng artifact được cấp quyền và có retention, không đưa hết vào standard event payload.

## 7. Streaming commitment và retry

| Điểm trong vòng đời | Cho phép gì |
|---|---|
| Chưa có output công khai, chưa dispatch tool | Có thể retry/fallback trong attempt/time/cost budget |
| Đã nhận fragment nội bộ nhưng chưa hiển thị | Có thể bỏ assembler của attempt lỗi và retry; tuyệt đối không ghép fragments khác attempt |
| Chuẩn bị gửi text đầu tiên hoặc complete tool output công khai | Persist commitment marker trước khi chuyển ra client |
| Đã commitment | Cố định stream/provider attempt; lỗi phải terminate |
| G04 chuẩn bị dispatch tool từ model output | Phải commitment trước dispatch, kể cả chưa có text hiển thị |
| Final response | Persist complete transcript/result trước báo completed |

Persist trước khi emit là lựa chọn bảo thủ: crash giữa hai bước có thể tạo marker dù client chưa nhìn thấy token. Recovery vẫn coi stream đã committed; không đoán trạng thái màn hình client để retry âm thầm.

Token delta có thể batch hoặc lưu tạm, nhưng commitment và terminal outcome phải durable. Nếu partial text chưa được flush trước crash, history ghi rõ incomplete/partial; không hứa từng token đã hiển thị đều có thể replay sau mất điện. Complete transcript của turn thành công phải đầy đủ.

Retry trước commitment không có nghĩa provider chưa tính phí. Mỗi physical attempt có usage/reservation riêng, bounded retries, tổng deadline và correlation. Late chunks từ attempt cũ bị bỏ qua.

## 8. Budget, cancellation và recovery

Budget MVP gồm input/output tokens, deadline, attempt count, iteration count và model concurrency. Cost cap chỉ được thực thi khi có pricing/completeness policy phù hợp; nếu strict cost cap yêu cầu giá mà catalog chưa biết thì trả lỗi cấu hình/budget, không coi chi phí bằng 0.

Reserve tài nguyên trước request; reconcile usage khi kết thúc. Usage thiếu, cancellation hoặc provider disconnect phải giữ trạng thái ước lượng/unknown theo policy bảo thủ; không tự hoàn lại toàn bộ reservation khi chưa biết đã tiêu bao nhiêu.

Cancel turn: đánh dấu cancellation intent → ngừng nhận output mới cho UI → yêu cầu transport dừng → finalize outcome và usage → release slot → commit lifecycle. Callback đến muộn không được làm turn từ CANCELLED thành COMPLETED.

| State khi restart | Xử lý |
|---|---|
| Request chuẩn bị, chưa có khả năng dispatch | Có thể tiếp tục hoặc tạo attempt theo receipt/budget |
| Attempt in-flight chưa committed | Đánh dấu interrupted/usage unknown; retry chỉ theo policy sau kiểm tra budget |
| Attempt committed, thiếu terminal result | Lưu interrupted failure và partial output; kết thúc turn/task thất bại có lý do, không nối stream mới |
| Complete transcript đã commit, client chưa nhận final | History/receipt trả kết quả đã lưu; không gọi model lại |
| Cancellation đã được ghi | Hoàn tất cleanup/reconciliation; không tự resume request đó |

Người dùng có thể tạo turn mới trong session còn ACTIVE sau một failed/cancelled turn. `resume` trình bày recovery result và không mở lại terminal turn. Pause đang WAITING_MODEL phải đưa request về trạng thái có thể giải thích được; không freeze một connection vô thời hạn.

## 9. CLI, cấu hình và defaults thử nghiệm

| Command | Hành vi |
|---|---|
| `wind-agent chat --workspace <path>` | Tạo/chọn session và tương tác trực tiếp; approval tool chưa có ở G03 |
| `wind-agent run --workspace <path> --prompt <text>` | Một chat task; trả text/JSON đúng mode |
| `wind-agent models list` | Model/capability đã cấu hình, unknown fields thể hiện rõ |
| `wind-agent providers list` | Provider instance/status, không lộ credential |
| `wind-agent resume <session-id>` | Recovery theo G02/G03 rồi tiếp tục session hợp lệ |

CLI streaming mặc định là chế độ người đọc. Nếu cung cấp mode máy đọc dạng stream, dùng event records có schema riêng; `--json` kết quả cuối không trộn text token/debug vào một JSON object. Ctrl+C hủy active turn; lệnh cancel session từ G02 có scope khác.

Config thêm ở `models.toml`, `providers.toml`, `agents.toml`; runtime đọc immutable effective config theo G01. Các defaults dưới đây là điểm khởi đầu cho profile chat thử nghiệm, chưa là SLO hoặc benchmark đã đạt:

| Giới hạn | Đề xuất ban đầu | Quy tắc |
|---|---:|---|
| Active turn/session | 1 | Theo G00/G02; submit mới trả conflict |
| Model concurrency/runtime MVP | 1 | Hữu hạn, có thể cấu hình sau kiểm chứng |
| Physical attempts/logical request | Tối đa 2 | Gồm attempt đầu; chỉ trước commitment |
| Request deadline | 60 giây | Có thể override trong policy; không vượt turn deadline |
| Chat turn deadline | 180 giây | Bao gồm mọi retry/backoff của turn |
| Max output tokens | 4.096 | Clamp theo model capability và budget còn lại |

Nếu provider/model đã chọn cần giới hạn khác, điều chỉnh profile bằng cấu hình có ghi nhận và chạy lại test; không hard-code giả định vào adapter. Tốc độ token và chất lượng được đo trên model/máy chuẩn, không lấy các defaults này làm lời hứa hiệu năng.

## 10. Backlog triển khai

| ID | Phụ thuộc | Việc và đầu ra | Nghiệm thu |
|---|---|---|---|
| G03-01 | G02 gate | Canonical model DTO, ports, errors và fixtures | Schema/version/round-trip, không có credential trong DTO |
| G03-02 | 01 | Catalog tĩnh, config và secret reference/store | Model resolve đúng; key không có trong config export |
| G03-03 | 01,02 | Scripted adapter + một provider adapter thật | Contract fixture và live smoke với budget giới hạn |
| G03-04 | 01 | Context/instruction builder tối thiểu | Hierarchy/scope/token cap; không sửa history |
| G03-05 | 01, G02 persistence | Migration model request/attempt/usage/transcript | Request lifecycle durable; fixture upgrade pass |
| G03-06 | 03,05 | Streaming assembler/commitment/errors | Fragment và token từ các attempt không bị ghép |
| G03-07 | 02,05,06 | Budget reservation, deadline/cancel/retry | Attempt và slot được giới hạn; unknown usage không thành 0 |
| G03-08 | 04,06,07 | Direct strategy và chat verification | Model result → checks → task/turn completion đúng lifecycle |
| G03-09 | 05–08 | Recovery cho in-flight/committed/cancelled model | Restart không phát lại complete request hoặc nối stream committed |
| G03-10 | 08,09 | CLI chat/run/model/provider presentation | Text/JSON/stream modes và exits đúng contract |
| G03-11 | 03–10 | Acceptance/live evidence/docs, bàn giao G04 | Tool-call contract đã kiểm chứng nhưng execution vẫn bị khóa |

PR đề xuất: contracts/catalog/secrets; provider adapter/scripted fixture; context và persistence; streaming/budget; direct loop/CLI; recovery và acceptance. Provider-specific protocol phải được xác minh từ tài liệu chính thức tại thời điểm implement; ghi version/capabilities vào integration report.

## 11. Ma trận kiểm thử

| Case | Input/fault | Assertion |
|---|---|---|
| G03-T01 | Valid/invalid canonical request và provider options | Validate trước transport; unknown field bị từ chối |
| G03-T02 | Capability thiếu, alias lạ hoặc credential thiếu | Lỗi rõ; không gửi request sai/không thẩm quyền |
| G03-T03 | Instruction xung đột, include vượt scope, history quá dài | Hierarchy/scope/budget đúng; hard constraints không bị loại |
| G03-T04 | Text stream bình thường | Token có thứ tự, complete transcript/usage và task verdict đúng |
| G03-T05 | Unicode/data frame/JSON fragment bị chia nhỏ | Assembler đúng hoặc lỗi chuẩn; không mất/nhân đôi nội dung |
| G03-T06 | Tool call fragmented/invalid/oversized | Chỉ complete valid call được chuẩn hóa; executor invocation bằng 0 ở G03 |
| G03-T07 | Lỗi trước commitment, scripted candidate thứ hai thành công | Bỏ toàn bộ partial attempt đầu; receipt/usage ghi cả hai attempts |
| G03-T08 | Lỗi sau token đầu/commitment | Không fallback/ghép stream; incomplete output được đánh dấu |
| G03-T09 | Cancel rồi callback/chunk đến muộn | Turn không trở thành COMPLETED; không hiện output mới từ request đã hủy |
| G03-T10 | Rate limit/deadline/backoff vượt budget | Dừng hữu hạn; không tạo retry storm hoặc leak semaphore slot |
| G03-T11 | Usage thiếu/giá không biết | Estimated/unknown đúng; strict cost cap không giả chi phí 0 |
| G03-T12 | Credential giả trong transport error/debug | Standard event/log/context/export không chứa key |
| G03-T13 | Crash trước/đúng/sau commitment, trước final receipt | Recovery đúng từng case; không gọi lại result đã complete |
| G03-T14 | Model result có finish sai/empty output không hợp lệ/tool unresolved | Verification không PASS; task không COMPLETED |
| G03-T15 | CLI text/JSON/stream/Ctrl+C | Output parse được theo mode; cancellation scope đúng |
| G03-T16 | Live provider trên mẫu text và tool schema | Capability đã công bố có evidence; dữ liệu lưu đã sanitize |
| G03-T17 | Không có Python runtime | Chat và toàn bộ deterministic suite vẫn chạy |

CI mặc định dùng scripted adapter/transport fixture. Live tests có credential/budget riêng và report riêng; việc không chạy live test không được hiển thị thành “provider đã được kiểm chứng”. Failed live test cần phân biệt regression adapter với outage/provider limit bằng evidence.

## 12. Evidence, invariants và bàn giao G04

Invariants trọng tâm: 20–29 về credentials/gateway/provider schema/commitment; 54 về model concurrency; 58–59 về completion; 65–66 về secret redaction; 79/81 về context và model không cấp quyền; 86–87 về canonical semantics; 99–100 về recovery và Rust-only operation. Cùng các invariants durability/scope đã có từ G02.

Đầu ra dự kiến: schema/config/migration và adapter implementation; sanitized provider contract fixtures; CI/live reports; report usage/cancellation/recovery; `docs/architecture/model-gateway.md`, `agent-runtime.md`, `docs/providers/` và CLI walkthrough.

Cổng nghiệm thu:

- [ ] Một provider thật chạy chat streaming và có live capability evidence.
- [ ] Agent runtime không gọi transport/provider SDK hoặc giữ secret.
- [ ] Context giữ scope/hierarchy và không thay đổi authority/history khi truncation.
- [ ] Request/attempt/usage/transcript có durable state và recovery rõ.
- [ ] Commitment được lưu trước output công khai; hậu commitment không fallback/ghép stream.
- [ ] Retry/cancel/deadline/budget bounded và không leak slot hoặc reset usage.
- [ ] Task chat chỉ complete sau các deterministic checks phù hợp.
- [ ] CLI output và session/turn lifecycle thống nhất G01/G02.
- [ ] Canonical tool calls/schema/result slots đủ để nối G04; chưa có đường execute tool ngoài pipeline.
- [ ] Scripted suite pass và evidence live được tách rõ khỏi mock.

G04 nhận ModelGateway port, tool-call assembly contract, commitment guard, message/result sequencing, budget state và completion/recovery hooks. Đây là các điểm nối cần giữ ổn định khi thêm vòng model → tool → model.

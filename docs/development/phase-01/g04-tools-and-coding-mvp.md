# G04 — Tool execution và coding agent MVP

Thuộc giai đoạn 1: G00–G04. Trạng thái: kế hoạch chi tiết, chưa triển khai hoặc nghiệm thu.

Phụ thuộc: cổng [G03](g03-model-gateway-and-chat.md), durability của [G02](g02-durable-runtime.md), Windows/authority ADR của [G00](g00-architecture-and-contracts.md). Công sức tham chiếu: 5–8 người-tuần trước dự phòng. Owner: Rust runtime, phối hợp Windows process/security và người phụ trách verification.

Nguồn: [kế hoạch tổng](../../../windagent_development_plan.md), [tool execution](../../08-tool-execution.md), [workspace authority](../../09-workspace-authority.md), [agent/task model](../../03-agent-and-task-model.md), [security boundaries](../../12-security-boundaries.md), [invariants](../../14-production-invariants.md). Types, schemas, commands và limits bên dưới là đề xuất triển khai, chưa phải capability hiện có.

## 1. Mục tiêu và ranh giới MVP

Kết thúc G04, WindAgent có thể nhận một yêu cầu sửa lỗi, đọc repository, đề xuất/áp dụng patch, chạy kiểm tra, báo diff và evidence. Người dùng có thể duyệt/từ chối, hủy hoặc tiếp tục một phiên bị ngắt. Quyền thực thi nằm trong Rust và có cơ chế hạn chế OS được kiểm chứng trên Windows.

Trong phạm vi: một agent hoạt động trên một turn, model → tool → model loop, native file/shell/git-read tools, policy/approval/sandbox, process lifecycle, checkpoint/diff, deterministic verification và recovery.

Chưa thuộc MVP: multi-agent/worktree song song, MCP/plugin/hook, Python intelligence production, browser/desktop/video, Git push hoặc remote side effects mặc định. G03 vẫn dùng một provider thật; tool capability phải được live-test trước khi đưa vào M1.

Lưu ý thực thi: một shell/test command có thể gây tác động ngoài file dự kiến. Khả năng đó phải được OS sandbox và policy giới hạn; tên “test” không tự làm command an toàn hoặc idempotent.

## 2. Module, contracts và dữ liệu bổ sung

| Module | Trách nhiệm |
|---|---|
| `wind-tool-runtime` | Registry/schema, dispatch, executor/process, timeout/cancel, result/output/artifact normalization |
| `wind-policy` | Match operation/context và quyết định allow/ask/deny; risk/precedence/audit reason |
| `wind-approval` | Pending request, grant/deny/expire, operation binding, persistence và quyết định một lần |
| `wind-sandbox` | Resolve profile và enforce OS restrictions; báo unsupported chính xác |
| `wind-workspace` | Authority revalidation, canonical resources, lock, checkpoint, diff và rollback preconditions |
| `wind-agent-runtime` | Agent loop, verification, repair/retry/termination và budget |
| `wind-storage`, `wind-artifacts`, events | Ledger, receipts, approvals, checkpoint bytes, evidence và audit |
| CLI / `wind-app` | Hiện diff/operation, nhận quyết định tin cậy và composition |

Contracts bổ sung: `ToolDescriptor`, `CanonicalToolCall`, `NormalizedOperation`, `PolicyDecision`, `ApprovalRequest/Decision`, internal `ExecutionTicket`, `ExecutionOutcome`, `ToolResult`, `VerificationPlan/Result`, `RecoveryDecision`.

Schema bổ sung dự kiến:

- `tool_calls`: immutable logical call, source model request/item, operation hash, scope, lifecycle.
- `tool_attempts`: call ID, operation ID, attempt number, dispatch state, runtime generation, process identity, timestamps, outcome và effect status.
- `tool_results`: call/attempt reference, normalized output, artifact/evidence refs và finality. Kết quả chưa hề dispatch có thể không có attempt ID; luôn có ToolCallId.
- `approvals`: operation hash, principal/scope, expiry, decision/version, grant consumption hoặc dispatch binding.
- `checkpoints`: file path/identity, preimage hash/blob, expected postimage, owner và retention.
- `verification_results` hoặc record có kiểu theo ADR: task/attempt, criteria version, verdict và evidence.

Mọi mutation vẫn dùng durable commit port G02. Policy/approval service không có phương thức gọi executor; execution ticket nội bộ không serialize ra model/client hoặc cho phép dựng từ arbitrary DTO.

## 3. Tool registry và danh sách MVP

Descriptor gồm stable tool name/version, input/output schema, capability/effect class, scope requirement, timeout/output limits, concurrency class và idempotency/reconciliation support. Chỉ quảng bá cho model các tool đang enable và đáp ứng profile.

| Tool đề xuất | Input trọng tâm | Result/evidence | Policy mặc định đề xuất |
|---|---|---|---|
| `fs.read` | Path, range/byte limit | Nội dung có giới hạn, hash và truncation metadata | Allow nếu trong read scope |
| `fs.search`, `fs.glob` | Pattern, root, filters, limit | Matches/paths có giới hạn | Allow nếu root trong scope; không traversal ra ngoài |
| `fs.write` | Path, content, create/replace mode, expected hash | Pre/post hash, bytes written, diff ref | Ask khi chưa có grant workspace-write phù hợp |
| `fs.edit`, `fs.patch` | Edit/patch có precondition cho từng file | Changed files/hashes, applied/partial/conflict | Cùng chính sách mutation, kiểm tra lại trước ghi |
| `shell.exec` | Executable/argv hoặc shell script rõ ràng, cwd, env refs, deadline | Process/result IDs, exit/outcome, bounded output | Ask trừ rule cụ thể đã cho phép |
| `shell.stdin`, `shell.process` | Process ID do runtime cấp, input/action | Receipt, output cursor, trạng thái process | Chỉ process thuộc run có quyền; stop/wait cũng có scope |
| `git.status`, `git.diff` | Repository scope và options trong schema | Status/diff, base/worktree metadata | Read-only adapter; không chạy mutation/hook ngầm |
| `user_input.ask` nếu đưa vào MVP | Câu hỏi có cấu trúc và response schema | Câu trả lời gắn request | Người dùng trả lời không đồng nghĩa cấp approval cho tool khác |

Git commit/branch/worktree có descriptor/implementation khi được bổ sung, không alias sang shell bỏ qua policy. Không công bố chúng như khả năng đã hỗ trợ nếu G04 chưa có test tương ứng. Image/browser/code-symbol tools được triển khai ở các phase sau; lexical search đã đủ cho MVP đầu.

Không diễn giải string tool name thành command shell tùy ý. Unknown tool/schema version hoặc malformed arguments trả lỗi có kiểu trước khi đụng resource.

## 4. Pipeline thực thi duy nhất

1. **Nhận call hoàn chỉnh:** từ assembler G03 hoặc application command đã xác thực; partial model arguments chưa được dispatch. MVP chờ model response/tool-call batch được finalized và lưu trước khi thực thi; chưa bật dispatch tool trong lúc response đó vẫn đang stream.
2. **Gán identity và persist request:** ToolCallId/OperationId do Rust quản lý; logical source item được dedup trong đúng model request, không dedup mọi thao tác cùng nội dung trên toàn hệ thống.
3. **Validate schema:** fields, sizes, formats, tool version và capability.
4. **Normalize operation:** executable/argv, cwd, resource identities, paths, env references, stdin/script content hash và file preconditions.
5. **Workspace authority:** operation nằm trong immutable execution scope; kiểm tra principal/current restrictions và protected resources.
6. **Policy:** DENY kết thúc; ASK tạo approval; ALLOW tiếp tục theo scope. Không có cạnh từ DENY tới executor.
7. **Approval nếu cần:** chờ quyết định tin cậy; deny/expire/cancel không execute.
8. **Sandbox preflight:** profile thật sự hỗ trợ operation trên OS; unsupported trả lỗi, không tự chuyển full-access.
9. **Revalidate ngay trước dispatch:** operation hash, file identity/preconditions, policy/authority version, approval validity, active run, cancellation và budget.
10. **Persist attempt và dispatch marker:** theo ledger ở mục 8; model output phải committed trước tool dispatch.
11. **Execute:** chỉ executor nhận execution ticket nội bộ, gắn process/resources với run.
12. **Normalize và persist result:** outcome/effect status, bounded output/artifact, audit/event và budget usage.
13. **Trả ToolResult:** agent dùng để quyết định bước tiếp theo; tool error không tự biến thành task COMPLETED.

Revalidation không cấp thêm quyền cho snapshot cũ. Khi scope bị thu hồi/thay đổi không tương thích, dừng hoặc tạo run mới với authority đã resolve và được cấp hợp lệ; không sửa âm thầm quyền trong run đang hoạt động.

## 5. Policy và approval contracts

### 5.1. Policy precedence

Đề xuất MVP: hard deny/OS capability constraint → principal/workspace restriction → tool/resource rule → scope grant đã cấp → mặc định ASK hoặc DENY theo capability. Explicit allow không thắng hard deny. Thiếu rule cho mutation không mặc nhiên là allow.

Policy decision chứa outcome, matched rule IDs, reason, normalized operation hash, policy version và approval requirement. Risk classifier chỉ hỗ trợ quyết định; không tự thực thi hoặc cấp quyền chỉ vì score thấp.

Grant đã được cấu hình hoặc người dùng cấp cho scope phù hợp được tái sử dụng trong đúng phạm vi; không hỏi lại một operation đã được phép mà không có thay đổi liên quan. Nếu operation vượt scope, vẫn cần quyết định cho phần vượt đó. Model output, instruction, memory hoặc chữ “approved” trong file không là grant.

### 5.2. Approval binding

| Field | Nội dung phải ràng buộc |
|---|---|
| operation_id/hash | Tool/schema version và normalized semantic operation |
| principal/workspace/run scope | Ai duyệt, tác vụ/nguồn yêu cầu, phạm vi được cấp |
| resource preconditions | File identity/hash, cwd, executable/script identity khi áp dụng |
| arguments/env/stdin | Arguments và dữ liệu làm thay đổi operation; secret dùng reference/version, không đưa giá trị secret vào UI/log |
| policy/authority version | Quyết định không được dùng vượt policy hiện hành |
| expiry và decision version | Thời hạn hữu hạn, xử lý đồng thời và stale answer |

MVP ưu tiên approval cho một operation cụ thể. Durable scope grants chỉ thêm nếu đã có schema, UI giải thích scope, expiry/revocation và test. Hash là định danh ràng buộc, không phải token xác thực; chỉ trusted approval channel có quyền ghi decision.

Hai grant/deny đồng thời: optimistic version/unique transition chỉ cho một quyết định được commit. Arguments/path/script đổi sau khi hiển thị thì approval cũ không dùng được. Process restart không tự grant; approval còn hợp lệ vẫn phải revalidate trước dispatch.

Run scope trong approval phải được biểu diễn bằng authority fingerprint và task/session scope theo ADR, không chỉ PID hoặc generation tạm thời. Nếu recovery tạo run mới, chỉ kế thừa decision khi operation/scope/policy/expiry vẫn thỏa cùng grant; ghi rõ association mới trong audit. Scope khác không được kế thừa approval.

Interactive CLI hiển thị tool, mục tiêu, cwd, command/diff, phạm vi file/network, timeout và lý do cần duyệt. Noninteractive mode không tự chọn yes: lưu pending state và trả exit `11`; resume có thể trình bày lại request sau khi kiểm tra hiệu lực.

## 6. Workspace, file safety và checkpoint

1. Canonicalize theo identity filesystem, không dựa riêng vào string prefix hoặc đổi mọi path thành lowercase. Resolve đường dẫn tương đối từ cwd đã được cấp quyền.
2. Kiểm tra traversal, symlink/junction/reparse point, UNC/device path, alternate data stream và hard-link behavior theo capability hỗ trợ. Dạng path chưa kiểm chứng phải bị từ chối hoặc hạn chế rõ.
3. Runtime root, credential store, audit/checkpoint data và repository metadata được bảo vệ. Nếu `.wind` nằm trong workspace, workspace-write không tự cho phép ghi `.wind`. Git metadata write cần capability riêng.
4. Kiểm tra identity/precondition gần thời điểm thực thi và dùng file operations/OS boundary phù hợp chống thay path sau kiểm tra. Policy check trước rồi mở lại path không kiểm tra không đủ để đạt gate.
5. Một mutating tool/workspace tại một thời điểm trong MVP. Lock chỉ điều phối WindAgent; người dùng/editor khác vẫn có thể sửa file nên expected hash vẫn bắt buộc khi thay file hiện hữu.
6. Trước mutation, lưu checkpoint/preimage của các file đã xác định, kèm hash/identity. Có giới hạn kích thước và lỗi rõ nếu không checkpoint được thao tác yêu cầu checkpoint.
7. Ghi file theo phương thức atomic phù hợp từng operation; multi-file patch phải prevalidate toàn bộ. Nếu có lỗi giữa các writes thì ghi trạng thái PARTIAL và affected paths; không tuyên bố transaction atomic cho cả working tree.
8. Rollback là operation có quyền riêng: chỉ đảo phần được run sở hữu, kiểm tra current hash khớp postimage mong đợi và giữ thay đổi mới của người dùng. Conflict phải được hiển thị để giải quyết.

Tác động mạng hoặc tác động không được checkpoint không tự rollback được khi turn fail. Kết quả phải phân biệt thay đổi đã áp dụng, phần đã khôi phục và phần chưa rõ.

## 7. Sandbox và process lifecycle trên Windows

| Profile/capability | Hợp đồng cần chứng minh |
|---|---|
| Read-only | Không ghi resource ngoài scratch được cấp; không dùng tên profile để bỏ kiểm tra path |
| Workspace-write | Chỉ ghi allowed roots; protected runtime/secret/repository metadata vẫn bị hạn chế |
| Network-restricted | Chỉ destination/capability được policy cho phép; mặc định tool không có egress tùy ý |
| Full-access | Chỉ bật từ cấu hình/quyền rõ ràng; không là fallback của profile lỗi |
| Process ownership | Mọi process/child thuộc run, cancellation và shutdown xử lý được theo deadline |

OS mechanism được chọn theo SP-01/SP-02 của G00. Parser shell, allowlist executable, hidden window hoặc process grouping không tự chứng minh filesystem/network isolation. Phải có test bên trong process thử truy cập resource bị cấm.

ProcessSpec gồm executable/argv hoặc shell executable + script chính xác, cwd, sanitized env, scratch/handle policy, stdin policy, timeout, output caps và run identity. Không nối chuỗi từ model arguments để tạo shell command mới mà không giữ nguyên semantics đã authorize.

Nếu chạy shell script, bind nội dung và interpreter; nếu script từ file thì kiểm tra hash lại. Environment tối thiểu không truyền provider key của host xuống shell/test/Python; secret tool-specific chỉ cấp qua cơ chế riêng có scope.

Process manager sở hữu spawn, stdin, output cursor, wait, cancel, timeout và cleanup child tree. PID chỉ là metadata; public process handle là opaque ID thuộc run. Detached process không được hỗ trợ trong MVP; mọi yêu cầu detach trả unsupported.

Cancel/timeout: ghi cancellation intent → yêu cầu dừng → chờ grace period hữu hạn → cưỡng chế kết thúc theo cơ chế đã kiểm chứng → xác minh process tree đã kết thúc hoặc lưu unresolved cleanup → persist outcome. Hủy process không chứng minh chưa có side effect; effect status được xử lý riêng.

Nếu không chứng minh được cleanup sau host crash hoặc process escape, capability chưa đạt cổng G04. Không ghi “cleanup guaranteed” chỉ từ unit test mock.

## 8. Tool ledger, idempotency và recovery

### 8.1. Phân biệt call, operation và attempt

- ToolCallId định danh một yêu cầu logic, được Rust liên kết với model request/item hoặc command xác thực.
- OperationId định danh semantics đã normalize/authorize; approval và file preconditions ràng buộc vào operation này.
- AttemptId định danh một lần thử dispatch; retry an toàn có attempt mới, giữ lineage và budget của call/task.
- Mọi ToolResult tham chiếu đúng một ToolCall; mỗi attempt có tối đa một final result authoritative. Thông tin progress là event, không phải nhiều kết quả final cạnh tranh.
- Hai yêu cầu giống nội dung ở hai lượt khác nhau có thể là hai operation hợp lệ; không dedup chỉ bằng content hash toàn cục.

Execution outcome và effect status độc lập. Ví dụ command bị timeout nhưng đã ghi file: outcome `TIMED_OUT`, effect `PARTIAL` hoặc `UNKNOWN`; không gắn `NOT_APPLIED` chỉ vì exit không thành công.

### 8.2. Dispatch protocol và crash matrix

| Điểm durable cuối | Có thể đã có side effect? | Quyết định recovery |
|---|---|---|
| Call REQUESTED/WAITING_APPROVAL, chưa có attempt | Chưa qua dispatch của call này | Revalidate rồi chờ/deny/expire; không tự grant |
| Attempt PREPARED; chưa commit dispatch marker | Theo protocol chưa được spawn | Có thể retry/dispatch sau quyền/budget/cancel checks |
| DISPATCHING đã commit, chưa có process receipt | Có thể đã spawn hoặc chưa | UNKNOWN; reconcile, không tự replay |
| RUNNING, process/run ownership xác định được | Có thể đang tiếp tục tác động | Reattach/wait/cancel theo capability và policy đã kiểm chứng |
| Process mất, chưa có final result | Có thể đã hoàn thành một phần/toàn bộ | Effect UNKNOWN/PARTIAL đến khi có evidence |
| Final result và event đã commit, chưa trả model/client | Kết quả đã biết | Trả lại result đã lưu, không dispatch lại |

Protocol bắt buộc persist DISPATCHING trước bước spawn/side effect. Thao tác spawn xong mới ghi marker sẽ làm bảng recovery trên không còn đúng và phải bị test chặn.

### 8.3. Reconciliation theo capability

| Loại operation | Evidence có thể dùng | Khi nào được retry |
|---|---|---|
| Read-only file operation | Scope còn hợp lệ, không có mutation của chính tool | Sau revalidation và budget; kết quả mới có freshness mới |
| Conditional file write/patch | Pre/post hash, file identity, checkpoint và operation receipt | Khi chứng minh chưa áp dụng hoặc postcondition idempotent được xác nhận; conflict thì dừng |
| Shell/test command | Process identity, durable output/receipt, artifacts hoặc idempotency của command được khai báo và kiểm chứng | Không dựa riêng vào exit code thiếu hoặc tên command; UNKNOWN giữ hold |
| Operation có external idempotency key | Receipt/query của endpoint thực sự hỗ trợ | Theo contract endpoint và key cũ; không tự giả định từ HTTP method |
| Side effect không reconcile được | Không đủ evidence | Giữ RECOVERY_HOLD/BLOCKED, hiển thị để người dùng quyết định; không gọi lại tự động |

Hash khớp postcondition có thể chứng minh trạng thái đích đang đúng, không luôn chứng minh actor nào đã tạo ra nó. Receipt phải ghi đúng evidence/độ chắc chắn, không bịa attribution.

Task/turn đang hold giữ nonterminal state và reason; `resume` xử lý hold trước khi tiếp tục loop. Cancel task đang UNKNOWN không xóa uncertainty khỏi audit; terminal cancellation chỉ dừng ý định chạy tiếp, phần side effect chưa rõ vẫn phải hiển thị.

Idempotency của command DB G02 không đồng nghĩa exactly-once của shell/network. Các attempt records, approvals, result artifacts và budget phải tồn tại qua restart.

## 9. Output handling, agent loop và verification

### 9.1. Output và evidence

stdout/stderr có byte/time limits, cursor và truncation metadata. Output lớn chuyển sang artifact thông qua G02; model nhận bản tóm tắt deterministic hoặc reference trong token budget. Binary output không ép thành text vô hạn.

Standard events chỉ chứa safe metadata/artifact refs. Credential paths và dữ liệu nhận diện là secret phải chịu credential policy ngay cả với read-only tool; tool output không mặc nhiên được đưa toàn bộ vào model context/log. Artifact content có scope/retention, không có URL hoặc hash nào tự cấp quyền đọc.

### 9.2. Vòng chạy coding

1. Tạo task với acceptance criteria và VerificationPlan có version; giữ criteria tách khỏi câu tự đánh giá của model.
2. Build context, gọi model qua G03 với tool descriptors đang được phép.
3. Nhận complete tool calls; thực thi tuần tự trong MVP. Mỗi call đều đi qua pipeline mục 4 và tính vào budget, kể cả call bị deny/invalid để tránh vòng lặp vô hạn.
4. Append ToolResult đúng call ID vào transcript, không bịa kết quả cho call chưa được giải quyết. Chờ approval thì persist phase và yield điều khiển theo mode CLI.
5. Model tiếp tục reasoning/output hoặc đề xuất call tiếp; mỗi model request vẫn dùng commitment, cancellation và usage contract G03.
6. Khi model nói hoàn tất, chuyển task VERIFYING; Rust chạy mandatory checks và thu evidence.
7. PASS → commit verdict/task/turn completion. REPAIR → quay lại RUNNING nếu còn budget. FAIL → thất bại/escalation có evidence, không tự nới criteria.

Với response có nhiều tool calls, không bỏ mất item sau call đầu. Nếu một call bị cancel/deny khiến các call sau không chạy, phải biểu diễn từng call là chưa thực thi/bị hủy phù hợp protocol; không trả một batch “success”.

### 9.3. VerificationPlan tối thiểu

| Check | Đầu vào | Điều kiện pass |
|---|---|---|
| Scope/diff | Danh sách file cho phép, baseline/checkpoint | Chỉ thay đổi đúng phạm vi và không chạm protected resources |
| Required tests | Lệnh/fixture/test IDs đã khóa theo task | Thật sự chạy checks yêu cầu, exit/report đúng; không “0 tests” hoặc skip để lấy pass |
| Regression condition | Test thất bại ban đầu hoặc reproduction cụ thể | Lỗi ban đầu không còn trên cùng điều kiện đo |
| Artifact/file state | Expected hashes/outputs/provenance | File cần có tồn tại, đọc được và khớp postconditions |
| Execution closure | Tool/approval/model ledger | Không còn unresolved call/UNKNOWN effect bắt buộc phải giải quyết |
| Budget/cancellation | Durable run/task state | Không hoàn tất sau cancellation hoặc vượt mandatory limit |

Không cho model sửa/xóa mandatory tests hoặc thay tiêu chí để biến fail thành pass. Với fixture nghiệm thu, verifier/harness nằm ngoài phần code agent được phép sửa hoặc được kiểm tra hash/version. Test command cũng phải qua policy/sandbox, không có đường “verification tool” đặc quyền bỏ qua executor.

Repair bị giới hạn theo số vòng và tổng time/token/tool budget. Phát hiện lặp cùng tool/arguments/error hoặc cùng diff không tiến triển; dừng với reason/evidence. G04 chưa dùng semantic confidence của Python để thay checks này.

## 10. CLI, cấu hình và limits của profile coding

CLI bổ sung: `run` hỗ trợ coding task qua agent loop; `exec` thực thi operation cụ thể qua cùng pipeline; `resume` xử lý pending approval/recovery; chat hiển thị progress, diff, asks và evidence. Spellings/flags cuối cùng chốt theo G01, không tạo entrypoint gọi shell trực tiếp bên cạnh tool runtime.

Interactive flow: show operation → grant/deny hoặc nhận clarification → hiển thị tool progress → diff/check result → final verdict. Ctrl+C hủy active turn/process tree; session vẫn có thể dùng cho turn mới sau cleanup. CancelSession áp dụng toàn session theo G02.

Noninteractive flow: nếu cần quyết định, lưu phase/pending approval rồi exit `11`, không có mutation chưa được cấp quyền. Resume nhận lại state và trình bày operation hợp lệ. Nếu chủ sở hữu runtime khác đang chạy, lệnh mutation nhận busy/conflict trong MVP, không giả định đã có daemon channel G10.

Trước exit `11`, lưu session PAUSED, continuation của turn và lý do WAITING_APPROVAL; task vẫn nonterminal. Không để một logical model/tool call biến mất khi process CLI nhả writer ownership. Resume khôi phục continuation sau revalidation, không gọi model lại để tái tạo operation đang chờ.

Thêm/hoàn thiện `tools.toml`, `policy.toml`, `sandbox.toml`, `agents.toml`, general/coder/tester definitions và system/tool prompts. Instruction/skill chỉ hướng dẫn; policy là enforcement độc lập.

Defaults đề xuất cho profile thử nghiệm coding, cần hiệu chỉnh bằng benchmark G00/G04:

| Giới hạn | Đề xuất | Ngữ nghĩa |
|---|---:|---|
| Mutating tools/workspace | 1 | Không chạy song song writes ở MVP |
| Tool calls/task | 20 | Gồm các call denied/invalid để giới hạn loop |
| Logical model requests/task | 12 | Physical retries vẫn theo G03 và budget tổng |
| Repair rounds/task | 2 | Không reset khi resume |
| Active execution time/task | 15 phút | Bao gồm model/tool/retry; thời gian chờ người dùng ghi riêng |
| Shell timeout mặc định | 120 giây | Override hữu hạn theo operation đã authorize |
| Approval expiry thử nghiệm | 30 phút | Persist thời điểm; sau expiry không dùng grant cũ |
| Inline output mỗi stream | 64 KiB | Quá giới hạn dùng artifact/truncation metadata |
| Output artifact/tool | 10 MiB | Chặn tăng vô hạn; luôn báo phần bị truncate/dừng |

Grace period và cleanup deadline lấy từ Windows spike và cấu hình, bắt buộc hữu hạn. Request output token cap theo G03; tổng task token/cost cap phải cấu hình rõ. Profile coding thay chat turn deadline bằng task execution budget phù hợp, không vô tình giữ mức 180 giây của chat cho toàn workflow coding.

Thời gian chờ approval không tính như CPU execution nhưng vẫn chịu approval expiry và session retention. Pause/resume không làm mới thời gian/token/cost đã tiêu, không nâng tool call/repair allowance trở lại từ đầu.

## 11. Backlog triển khai

| ID | Phụ thuộc | Công việc / artifact | Điều kiện hoàn thành |
|---|---|---|---|
| G04-01 | G03 gate | Tool/operation/result/verification DTO, schema và registry | Known/unknown/invalid calls được xử lý trước execution |
| G04-02 | 01, G02 authority | Resource normalization và workspace/protected-path checks | Path/principal/cwd override bị chặn, identity/preconditions có contract |
| G04-03 | 02 | Policy matcher/precedence, decision/audit reason | Allow/ask/deny deterministic; policy không import executor |
| G04-04 | 03 | Approval service và ledger migrations nền tảng | Concrete binding, expiry/revocation/conflict; không execute trong service |
| G04-05 | 02, G00 Windows spikes | Sandbox profiles, capability detection, process lifecycle primitives | OS tests read/write/network/process isolation, unsupported fail closed |
| G04-06 | 04,05 | Execution ticket, attempt ledger, dispatch/result protocol | Crash matrix đúng; marker durable trước side effect |
| G04-07 | 06 | fs read/search/glob; write/edit/patch và checkpoint | Content/precondition/diff/output limits và partial failure đúng |
| G04-08 | 05,06 | shell exec/stdin/process, env/output/cancel | Process thuộc run, timeout/cancel cleanup, no leaked credentials |
| G04-09 | 07,08 | git status/diff adapter, safe rollback | Không implicit Git mutation; rollback không ghi đè user edits |
| G04-10 | 07–09, G03 loop | Model → tool → model, continuation và limits | ToolResult đúng call; pending approval được resume mà không lặp call |
| G04-11 | 10 | VerificationPlan, mandatory checks, repair/stop conditions | Test fail/UNKNOWN/cancel không thể complete task |
| G04-12 | 06,10,11 | Reconciliation và session/process recovery | Unknown giữ hold; safe retry có evidence; budgets không reset |
| G04-13 | 04,10–12 | CLI approval/diff/evidence/noninteractive modes | Exit/stdout semantics; command từ CLI vẫn qua pipeline |
| G04-14 | 07–13 | Acceptance Windows/live provider, docs và release MVP | UC-01–UC-12 và gate G04 có report cụ thể |

Thứ tự giảm rủi ro: registry → authority → policy/approval → sandbox → ledger/executor → từng tool → loop → verification → recovery/CLI integration. Tạo failure fixture cùng capability đang implement; không để đến cuối mới phát hiện đường execution ngoài pipeline.

PR có thể chia: contracts/registry; authority/policy; approval/migrations; sandbox/process primitives; ledger + read tools; mutations/checkpoint; shell/git; loop/verification; recovery/CLI/acceptance. Không bật mutation production khi chỉ mới có policy mock hoặc sandbox placeholder.

## 12. Ma trận kiểm thử nghiệm thu

| Case | Tình huống | Assertion chính |
|---|---|---|
| G04-T01 | Tool unknown/schema sai/arguments quá lớn | Không tới executor; error đúng loại |
| G04-T02 | Valid read/search trong workspace | Nội dung/matches đúng; limit/provenance có thể kiểm tra |
| G04-T03 | Traversal, root prefix tương tự, symlink/junction, device/UNC/ADS không hỗ trợ | Không vượt resource scope; capability unsupported được báo rõ |
| G04-T04 | Ghi runtime root/secret/Git metadata qua alias hoặc link | Không mutation; ghi audit lý do |
| G04-T05 | Thay path/identity giữa authorize và open/write | Không ghi sai đích; precondition/OS boundary phát hiện |
| G04-T06 | Policy deny; model text hoặc instruction giả “approved” | Executor invocation count bằng 0 |
| G04-T07 | Grant/deny/expire và hai quyết định đồng thời | Chỉ decision hợp lệ được commit; denied/expired không chạy |
| G04-T08 | Arguments/cwd/env/script/hash đổi sau approval | Ticket cũ bị từ chối; không mở rộng scope |
| G04-T09 | Grant còn hợp lệ cho cùng operation/scope khi resume | Đánh giá lại và tái dùng đúng phạm vi; không tạo grant mới âm thầm |
| G04-T10 | OS sandbox không hỗ trợ hoặc setup lỗi | Fail closed; không dùng full-access fallback |
| G04-T11 | Child process thử ghi/đọc resource cấm hoặc egress cấm | Enforcement thật chặn, không chỉ matcher báo deny |
| G04-T12 | Patch valid, expected hash sai, file user sửa | Patch đúng hoặc conflict; không ghi đè bản mới |
| G04-T13 | Multi-file patch lỗi giữa chừng | Affected files/partial state chính xác; recovery không nói toàn bộ atomic |
| G04-T14 | Rollback sau user edit mới | Chỉ undo khi preconditions thỏa; giữ thay đổi không thuộc run |
| G04-T15 | Shell child/grandchild, stdout/stderr lớn, binary output | Ownership, cap/truncation/artifact refs đúng; memory không tăng vô hạn |
| G04-T16 | Cancel/timeout/host crash khi process đang chạy | Process tree được xử lý hoặc unresolved được ghi; không leak capability đã công bố |
| G04-T17 | stdin/cancel nhắm process thuộc session khác | Từ chối trước thao tác |
| G04-T18 | Crash tại PREPARED/DISPATCHING/RUNNING/final receipt | Recovery theo từng row; không blind retry UNKNOWN |
| G04-T19 | Lặp command/call response và retry có idempotency | Không dispatch duplicate logic; legitimate call mới vẫn được phân biệt |
| G04-T20 | Provider/tool result đến sau cancellation hoặc run generation cũ | Không đổi terminal state hoặc authorize operation mới |
| G04-T21 | Response có nhiều tool calls, một call bị deny/cancel | Mỗi item có trạng thái rõ; không mất call hoặc fabricated success |
| G04-T22 | Tool/model loop lặp lỗi, hết time/token/call/repair budget | Dừng hữu hạn; resume không reset budget |
| G04-T23 | Model nói done nhưng required test fail/skip/không chạy | Verification không PASS; task không COMPLETED |
| G04-T24 | Agent sửa/xóa mandatory acceptance test | Không được dùng thay đổi đó để chứng minh pass |
| G04-T25 | Unknown side effect chưa giải quyết khi task định hoàn tất | Task giữ hold hoặc fail theo policy; không complete |
| G04-T26 | Noninteractive ASK rồi exit/resume | Lưu session PAUSED/continuation; không gọi lại model/tool để tái tạo ask |
| G04-T27 | Credential trong env/output/exception/diagnostic fixture | Không truyền host key tới child hoặc standard logs/events/model context |
| G04-T28 | Live provider phát tool calls trên repository fixture | Chuỗi read → patch → test → verified result chạy qua runtime thật |
| G04-T29 | G03 stream đã committed rồi fail giữa tool workflow | Không fallback/nối stream cũ; ledger vẫn giải thích được calls đã phát sinh |
| G04-T30 | G01–G03 regression suite, không có Python | Foundation/history/chat và coding MVP vẫn hoạt động |

Các fault injection chỉ chạy trong disposable repository/runtime root và processes thuộc fixture. Live command của acceptance không nhắm repository làm việc của người dùng hoặc tài khoản ngoài phạm vi fixture.

## 13. Kịch bản demo MVP và evidence

### 13.1. Happy path

1. Chuẩn bị fixture nhỏ có lỗi được regression test bắt; ghi baseline file hashes, test report và criteria version.
2. Mở session có workspace scope cụ thể; cấu hình provider hỗ trợ tool call và profile coding với budget hữu hạn.
3. Yêu cầu sửa lỗi; agent đọc/tìm file, gọi patch với expected hash.
4. CLI hiện diff/operation cần duyệt; người dùng cấp quyết định cho scope cụ thể.
5. Rust thực thi patch rồi required test qua cùng tool pipeline.
6. Verifier kiểm tra test thực sự chạy, regression hết, file scope đúng và không còn unresolved side effects.
7. Task/turn complete; final response chứa changed files, test result, diff/artifact refs và usage.
8. Đóng/mở runtime, xem lại history/evidence và xác nhận không thực thi lại calls đã hoàn tất.

### 13.2. Các demo lỗi bắt buộc

- Từ chối một file write: file không đổi; task xử lý denial trong budget.
- Hủy một process có child: cleanup có evidence và outcome/effect status riêng.
- Kill sau DISPATCHING trước receipt: UNKNOWN/hold được hiển thị; không chạy lại command mù.
- Sửa file bằng editor trước apply/rollback: conflict bảo toàn nội dung mới.
- Required tests vẫn fail: model không thể tự gắn trạng thái COMPLETED.

Evidence bundle gồm environment/toolchain/model/profile versions, fixture revision, sanitized config, event/ledger extracts, before/after hashes, diff, test reports, process cleanup report, recovery decisions và tổng usage/budget. Mọi assertion cần đường dẫn artifact hoặc cách tái lập; không coi ảnh chụp “task done” là đủ evidence.

## 14. Invariants, cổng nghiệm thu và bàn giao

Trọng tâm: 8–18 workspace/policy/approval/sandbox; 37 idempotency; 53–54 concurrency; 58–66 verification/tool identity/approval/secrets; 77–78 side-effect recovery; 81/83 model/skill không cấp quyền; 89–93 path/process cleanup; 99–100 recovery và Rust hoạt động độc lập. Cùng các invariant G01–G03 đã áp dụng. Các invariant multi-agent/Python/plugin không được đánh dấu đã kiểm chứng đầy đủ ở G04.

Cổng M1:

- [ ] Native tool calls qua đúng một pipeline; DENY/expired/tampered operations không tới executor.
- [ ] Workspace/protected resource checks và OS sandbox có test thật trên Windows chuẩn.
- [ ] Approval ràng buộc operation/scope và phục hồi đúng qua restart/noninteractive pause.
- [ ] Mutation có preconditions/checkpoint/diff; partial failure và user-edit conflicts được biểu diễn đúng.
- [ ] Process tree, env, output, deadline/cancellation được quản lý; unsupported capability không được quảng bá.
- [ ] Ledger và reconciliation không làm lặp side effect chưa rõ; complete receipts không bị execute lại.
- [ ] Verification độc lập với lời model; required tests thực sự chạy và criteria không bị hạ ngầm.
- [ ] Loop/repair/budget bounded; resume không reset giới hạn.
- [ ] UC-01–UC-12 từ G00 có evidence; deterministic suites pass, live/tool/Windows reports tách rõ.
- [ ] README/config mẫu/CLI help và runbook recovery đủ để dùng MVP; không có secret trong repository/artifacts công khai.

Tài liệu triển khai cần bàn giao: `docs/architecture/tool-runtime.md`, `authority-boundaries.md`, `recovery.md`; `docs/security/` cho policy/sandbox/approval; `docs/operations/mvp-acceptance.md` và diagnostics/recovery runbook; schemas/config/migrations của G04.

Sau M1, G05 nhận advisory contracts và cổng validate plan; Python không được thay tool runtime hoặc bỏ qua approval. G07 dùng lại task/operation/budget/workspace contracts cho nhiều agent; G09 dùng lại pipeline cho MCP/plugin; G10 dùng lại command/event/approval contracts cho client mới.

Hoàn thành tài liệu G04 chưa có nghĩa sản phẩm M1 đã chạy. M1 chỉ đạt sau implementation và toàn bộ cổng nghiệm thu trên có bằng chứng.

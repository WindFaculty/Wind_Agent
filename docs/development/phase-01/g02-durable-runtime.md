# G02 — Storage và runtime có trạng thái bền vững

Thuộc giai đoạn 1: G00–G04. Trạng thái: **đã triển khai và nghiệm thu** — xem [test report](g02/g02-test-report.md), [final verdict](g02/g02-final-verdict.md), [evidence](../../../evidence/g02/README.md).

Phụ thuộc: cổng [G01](g01-foundation-and-ci.md) và ADR lifecycle/storage của [G00](g00-architecture-and-contracts.md). Tiếp theo: [G03](g03-model-gateway-and-chat.md). Công sức tham chiếu: 3–5 người-tuần trước dự phòng. Owner: Rust runtime/storage.

Nguồn: [kế hoạch tổng](../../../windagent_development_plan.md), [storage model](../../04-storage-model.md), [event model](../../05-event-model.md), [workspace authority](../../09-workspace-authority.md), [recovery model](../../10-recovery-model.md). Các bảng, fields và paths dưới đây là thiết kế đề xuất để triển khai, chưa phải schema/code đang có.

## 1. Mục tiêu, phạm vi và demo

Xây đường chạy CLI → command validation → workspace/session runtime → một durable transaction → event/history query. Sau khi dừng và khởi động tiến trình, authority state vẫn nhất quán; replay không tạo lại side effect.

Có trong G02: workspace registration/authority snapshot, session/turn/task/agent data model, writer ownership, command idempotency, event persistence/replay, artifact/snapshot, lifecycle, recovery và backup cơ bản.

Chưa có trong G02: provider request thật, agent strategy đầy đủ, shell/file mutation do agent, approval/tool ledger production, task DAG hoặc nhiều worker cạnh tranh. Test fixture có thể mô phỏng task hoàn tất, nhưng cần verification result xác định và không được quảng bá như tác vụ coding thật.

Demo cuối: tạo workspace/session → tạo một turn fixture → persist state/event → đọc history → dừng tiến trình tại checkpoint → reopen/recover → đọc lại cùng kết quả → fork session mới mà không chạy lại thao tác lịch sử.

## 2. Module và ports

| Thành phần | Trách nhiệm ở G02 |
|---|---|
| `wind-command-runtime` | Validate envelope; idempotency/conflict; điều phối handler; trả receipt |
| `wind-session-runtime` | Lifecycle của session/turn; history, snapshot và recovery decisions |
| `wind-workspace` | Đăng ký principal/workspace/repository; canonical root; resolve authority snapshot |
| `wind-storage` | SQLite connection/migration/writer/repositories; file primitives; backup/integrity |
| `wind-event-runtime` | Append qua commit port, sequence, publish, cursor/replay, subscriber limits |
| `wind-artifacts` | Metadata/provenance/version và lifecycle của artifact |
| `wind-domain`, `wind-contracts` | State/transition input/output và typed ports |
| `wind-app` | Wiring, runtime ownership, bootstrap/recovery/shutdown |

Ports cần định nghĩa theo use case: read stores, `DurableCommit` hoặc unit-of-work, event query, artifact blob store, workspace authority resolver, clock và ID source. Tên chính thức do ADR-012 chốt. Một commit batch chứa expected versions, mutations, event drafts và command receipt; runtime không nhận SQLite connection hay tự viết SQL.

Repository methods không tự commit ngoài batch khi use case cần atomicity xuyên nhiều bảng. `wind-event-runtime` không duy trì một event database khác biệt với transaction state.

## 3. Runtime root, ownership và bootstrap

1. Load config đã validate từ G01; resolve `runtime_root` độc lập với cwd và workspace do client khai báo.
2. Xác định principal cục bộ từ nguồn tin cậy của host. Principal ID trong request không tự chứng minh identity.
3. Lấy exclusive ownership cho writer trên storage root. G02–G04 dùng CLI embedded runtime; một CLI mutation khác phải trả busy/conflict nếu writer đang được sở hữu.
4. Mở DB, kiểm tra version/integrity phù hợp và áp dụng migration cần thiết dưới ownership.
5. Cài writer queue có capacity/deadline; read connections được dùng song song trong phạm vi đã kiểm chứng.
6. Đọc unfinished state và chạy recovery classification; hoàn tất bước bắt buộc trước khi nhận mutation mới.
7. Cho phép read commands và lifecycle commands; chưa khởi động model/tool executor ở G02.

Owner record phải có process/run identity và generation theo ADR; không xác định owner chỉ từ file PID vì PID có thể được dùng lại. Khi takeover, chứng minh owner trước không còn quyền ghi; không xóa lock chỉ vì thấy timeout. Lease/fencing đa worker ở G07 không thay thế yêu cầu một writer hiện tại.

Data layout theo `.wind/` trong tài liệu nguồn: DB/WAL, artifacts, snapshots, checkpoints, logs, backups. Chỉ tạo phần đang sử dụng. Runtime root và dữ liệu authority phải được bảo vệ khỏi agent tools tại G04, kể cả khi nằm dưới repository root.

## 4. Schema MVP và ràng buộc

Đây là logical schema để viết migration; chưa cố định số migration theo danh sách 0001–0011 trong cây đích. Tên/DDL cuối phải thống nhất ADR trước code.

| Bảng/nhóm | Fields trọng tâm | Constraint bắt buộc |
|---|---|---|
| `schema_versions` | version, checksum, applied_at | Version duy nhất; checksum đã phát hành không đổi |
| `principals` | id, local identity reference, status | Identity mapping duy nhất trong scope storage |
| `workspaces`, `repositories` | IDs, canonical root, owner, config/policy reference | Không cấp quyền bằng cách sửa string root từ payload |
| `sessions` | id, principal/workspace IDs, state, revision, archived_at, lineage | FK hợp lệ; lifecycle qua transition checks |
| `turns` | id, session_id, ordinal, state, execution_phase, input, revision | Unique session/ordinal; tối đa một nonterminal turn/session ở MVP |
| `tasks`, `task_attempts` | task/turn/session, state, criteria, attempt/status, budget usage | Attempt tăng theo task; COMPLETED cần verification PASS |
| `agents`, `agent_runs` | session, actor state, run ID, authority snapshot, budget | Mỗi agent đúng một session; scope snapshot immutable/run |
| `events` | envelope, session sequence, payload/version, correlation/causation | Event ID duy nhất; unique session/sequence; append-only |
| `idempotency_keys` | scoped key, payload hash, command ID, receipt | Unique principal/workspace/command-kind/key trong scope áp dụng |
| `artifact_metadata` | id, path/blob key, hash, size, state, owner refs, provenance/version | Metadata finalized chỉ tham chiếu bytes đã finalize |
| `session_snapshots` | session, schema, revision, event cursor, blob/hash | Snapshot dẫn xuất; liên kết đúng source revision |
| `audit_entries` | action, actor, scope, result, safe details | Có correlation; không chứa secret |

`sessions.revision` tăng theo authority commit cần kiểm soát cạnh tranh; event sequence tăng theo từng event của session. Hai số này không đồng nghĩa và không được dùng thay nhau. Entity revision bổ sung khi cần kiểm tra cập nhật riêng.

Turn messages/model requests/usage được thêm ở G03; approval/tool call/result/checkpoint detail được thêm ở G04. Chưa tạo model hoặc tool row giả để làm đầy schema.

SQLite settings: WAL, foreign keys, busy timeout, writer queue hữu hạn, durability profile theo ADR-004. Kiểm chứng riêng process crash và cam kết power-loss. Không nâng lời hứa durability vượt bằng chứng của profile đang bật.

## 5. Command transaction và idempotency

### 5.1. Luồng commit

1. Parse/schema validate command và lấy principal tin cậy.
2. Resolve/authorize workspace; lấy aggregate và expected revision.
3. Chuẩn hóa payload cho hash: loại field vận chuyển biến động, giữ tất cả field ảnh hưởng ngữ nghĩa/quyền.
4. Đưa request vào bounded writer; full queue trả lỗi hữu hạn và không ghi một phần.
5. Trong transaction: kiểm tra scoped idempotency key. Đã có cùng hash → trả receipt đã lưu; khác hash → conflict.
6. Kiểm tra expected version và transition guard; cập nhật state, allocate sequence, append events và lưu receipt trong cùng transaction.
7. Commit xong mới trả durable success và publish event. Nếu client mất kết nối, retry command lấy lại receipt.

Không giữ transaction qua network/model/approval/process hoặc ghi blob lớn. Event subscriber và CLI rendering không được nằm trong critical section của writer.

### 5.2. Cases phải định nghĩa

| Tình huống | Xử lý |
|---|---|
| Cùng key, cùng payload, command trước đã commit | Trả cùng result IDs và cursor; không sinh thêm events |
| Cùng key, payload khác | Conflict có mã ổn định; không overwrite receipt |
| Cùng key từ principal/workspace khác | Scope độc lập; vẫn phải authorize riêng |
| Process dừng trước transaction commit | Không có mutation/receipt đã cam kết; có thể submit lại |
| Process dừng sau commit, trước trả response | Receipt cho biết command đã thành công |
| Expected revision cũ | Conflict; client/runtime đọc lại state trước quyết định mới |
| Writer full/busy quá deadline | Retryable availability error; caller vẫn kiểm tra receipt nếu kết quả commit chưa rõ |

G04 sẽ phân biệt receipt “operation đã được nhận” với “external side effect đã hoàn tất”. Receipt command không là bằng chứng shell/test/network action đã chạy thành công.

## 6. Lifecycle và semantics của resume/fork

| Command | Điều kiện | Mutation và kết quả |
|---|---|---|
| CreateSession | Principal/workspace hợp lệ | Session CREATED, event `session.created` |
| StartSession | CREATED | ACTIVE; cho phép tạo turn |
| SubmitTurn | ACTIVE, không có nonterminal turn | Tạo turn CREATED và task/agent state cần thiết; cấp ordinal |
| StartTurn | Turn CREATED | RUNNING; phase phù hợp; event `turn.started` |
| PauseSession | ACTIVE | PAUSED; turn/run được đưa đến safe pause boundary |
| ResumeSession | PAUSED hoặc có recovery hold đủ điều kiện | Revalidate quyền và budget; tiếp tục nonterminal work đã xác định an toàn |
| CompleteTurn | RUNNING, mọi check bắt buộc PASS | Turn/task hoàn tất theo transaction đã định; session vẫn ACTIVE |
| CancelTurn | Turn nonterminal | Turn/task/agent run bị hủy theo scope; session có thể tiếp tục turn mới |
| CancelSession | Session chưa terminal | Ngừng mọi work trong session, rồi commit cancellation lifecycle |
| CompleteSession | Không còn work chưa giải quyết | Session COMPLETED |
| FailSession | Lỗi theo policy không thể phục hồi trong scope | Session FAILED với reason và evidence |
| ForkSession | Nguồn tồn tại, principal có quyền đọc và tạo fork | ID mới, lineage/cursor rõ; không copy pending approval hoặc chạy lại side effects |
| ArchiveSession | Session terminal hoặc PAUSED với work đã dừng an toàn | Ghi archived_at; không xóa dữ liệu và không tự chạy lại |

Ở G02 chưa có OS tool đang chạy; safe pause/cancel dùng fixture. G03/G04 bổ sung propagation và chỉ báo paused/cancelled sau khi phần đang thực thi đã được xử lý đúng contract. Timeout cleanup hoặc effect chưa rõ phải được biểu diễn riêng, không báo “đã dừng an toàn” vô căn cứ.

Terminal turn/task/agent không chuyển ngược RUNNING bởi `resume`. Session terminal được đọc hoặc fork; session ACTIVE sau CancelTurn có thể nhận turn mới. Unarchive chỉ đổi metadata hiển thị, không resume execution.

G00 phải bổ sung các event còn thiếu trong danh mục nguồn, ví dụ archive/cancelled turn và checkpoint recovery, với schema/version. Không phát event tự đặt tên mà không có contract test.

## 7. Events, projection và replay

- Durable event append cùng state transaction. Publish sau commit; subscriber có thể nhận lặp và phải dedup theo event ID/cursor.
- Sequence monotonic trong từng session; thứ tự giữa các session không được dùng làm total ordering của business logic.
- Event global như workspace registration có event ID nhưng không giả mạo một session ID; quy tắc cursor global cần contract riêng nếu sử dụng.
- API nội bộ đọc `after_sequence` với limit; snapshot/read model kèm cursor để dựng lại view rồi đọc bù không mất khoảng giữa hai bước.
- Subscriber chậm được bounded buffer, disconnect/resync hoặc đọc bù; không chặn writer và không silently bỏ durable event.
- Schema event cũ được đọc theo version hoặc báo unsupported; không sửa payload lịch sử để ép tương thích.
- Replay dựng view/history; không dispatch command/tool hay thực hiện lại lifecycle side effects.
- Source of truth là authority tables và blobs đã commit. Event log/snapshot không phải giấy phép xóa tables rồi cho rằng mọi thứ sẽ tự tái dựng.

G03 có token delta tạm thời/batched riêng; durable lifecycle events và transcript cuối phải tồn tại để recovery giải thích được phiên.

## 8. Artifact, snapshot và backup

### 8.1. Artifact commit

Allocate artifact ID/temp path → ghi bytes có giới hạn → tính hash/size → flush theo OS/durability profile → rename vào final namespace trên điều kiện hỗ trợ đã kiểm chứng → transaction insert metadata/event → trả ArtifactRef.

| Điểm lỗi | Trạng thái mong muốn | Phục hồi |
|---|---|---|
| Trong temp write | Không có finalized metadata | Bỏ/quarantine temp hết hạn, giữ file đang được writer dùng |
| Sau rename, trước DB commit | Có file chưa được tham chiếu | Scanner đánh dấu orphan, chờ grace period rồi xử lý theo policy |
| Sau DB commit | Metadata trỏ tới file đã finalize | Đọc/hash verify được hoặc báo integrity error rõ ràng |
| Scanner chạy trong lúc finalize | Có coordination/ownership marker | Không xóa file đang có commit hợp lệ |

Blob bytes đã finalized là immutable; cập nhật artifact tạo version/blob mới. Content hash không thay thế authorization: người có hash không mặc nhiên được đọc blob đó.

### 8.2. Snapshot và backup

Snapshot chứa schema version, session revision, event cursor, checksum và dữ liệu view. Đọc snapshot chỉ khi metadata khớp; hỏng thì rebuild projection từ dữ liệu authority hợp lệ. Corrupt authority DB cần restore/quarantine theo integrity policy, không suy đoán state từ Python hoặc text log.

Backup phải tạo DB snapshot nhất quán với manifest artifact được tham chiếu, bao gồm commits đang nằm trong WAL. Không coi bản copy đơn lẻ một file DB đang hoạt động là evidence đã backup đúng. Artifact GC không được xóa bytes của backup còn giữ retention.

Restore vào runtime root thử riêng, kiểm tra schema/checksum/FK và history trước khi cho phép writer dùng. G02 có đường backup/restore cơ bản; quy trình upgrade/downgrade production hoàn thiện ở G13.

## 9. Recovery và shutdown

1. Acquire writer ownership → open/check/migrate DB → append recovery start phù hợp.
2. Load nonterminal sessions/turns/tasks/runs; phân loại trạng thái trước khi chạy lại.
3. Kiểm tra snapshot/artifact integrity; dựng view từ dữ liệu hợp lệ.
4. Mark in-flight phase cần xử lý thành `RECOVERY_HOLD`; không reset task hoặc budget về đầu.
5. Resume chỉ sau khi principal/workspace được kiểm tra lại. Run mới có authority snapshot immutable mới, quyền không vượt phạm vi công việc đã được cấp; quyền bị thu hồi buộc dừng/đánh giá lại.
6. Lưu recovery decisions/events cùng thay đổi state; trả summary cho CLI.

G02 chỉ resume fixture state không có side effect thật. G03 thêm model request recovery; G04 thêm tool/approval reconciliation. Khi gặp state của capability chưa hỗ trợ phải giữ hold hoặc trả lỗi rõ ràng, không tự bỏ qua record.

Shutdown: ngừng nhận mutation mới → yêu cầu pause/cancel theo mode → drain writer đến deadline → flush/persist trạng thái cần thiết → đóng resources → nhả ownership. Nếu deadline hết, ghi/hiển thị tình trạng chưa kết thúc khi có thể; lần bootstrap sau xử lý pending work. Không báo mọi task COMPLETED chỉ vì tiến trình đóng bình thường.

## 10. CLI slice và khả năng quan sát

Các command dưới đây là giao diện đề xuất, dùng application facade và exit conventions G01. Cần chốt spelling/help text trước triển khai.

| Command | Kết quả |
|---|---|
| `wind-agent sessions create --workspace <path>` | Register/resolve workspace có quyền rồi tạo session; trả ID |
| `wind-agent sessions list` | List session thuộc principal/scope, có state và cursor |
| `wind-agent sessions show <id>` | History, trạng thái và unfinished work đã được lọc quyền |
| `wind-agent sessions pause <id>` | Safe pause hoặc báo pending/conflict |
| `wind-agent sessions cancel <id>` | Cancel toàn session; không tự xóa artifact |
| `wind-agent sessions complete <id>` | Kết thúc session khi không còn work chưa giải quyết |
| `wind-agent resume <id>` | Recovery summary và tiếp tục nếu hợp lệ; terminal session trả hướng đọc/fork |
| `wind-agent fork <id>` | Session mới có lineage; không copy execution đang pending |
| `wind-agent sessions archive <id>` | Ẩn khỏi active listing; dữ liệu vẫn tồn tại |

Fixture submit/start/complete turn có thể qua test harness/application API, không cần thêm một command production giả cho người dùng. List/show chỉ đọc; mutation chịu writer ownership. Việc gửi command tới một CLI process đang chạy từ client khác là khả năng của daemon/IPC ở G10, chưa giả định có ở G02.

Metrics/log cần có: writer queue depth/wait, transaction duration/result, command dedup/conflict, session event cursor, recovery duration/classification, artifact orphan/integrity count. Dữ liệu input/history có thể nhạy cảm; logs chỉ chứa safe IDs/metadata theo G01.

## 11. Backlog triển khai

| ID | Phụ thuộc | Việc và output | Nghiệm thu |
|---|---|---|---|
| G02-01 | G01 gate | Vertical slice create session → state/event commit → history | SQLite thật; restart giữ ID/state/cursor |
| G02-02 | 01 | Migration/checksum/config PRAGMA và ownership lock | Schema version/lock conflict có lỗi rõ; hai writer không cùng hoạt động |
| G02-03 | 02 | Bounded writer, commit batch và expected version | Concurrent commands cho kết quả serializable theo contract |
| G02-04 | 03 | Scoped idempotency và durable receipt | Retry trước/sau commit, same-key/different-payload đúng semantics |
| G02-05 | 03,04 | Workspace/principal/scope snapshots | Body/cwd không override authority; cross-workspace bị từ chối |
| G02-06 | 05 | Session/turn/task/agent lifecycle handlers | Valid/invalid transitions và one-active-turn constraint pass |
| G02-07 | 04,06 | Event cursor/query/publisher và replay | Crash trước publish vẫn đọc bù được; replay không invoke execution |
| G02-08 | 02,03 | Artifact store, metadata transaction, orphan coordination | Failure injection không tạo dangling finalized metadata |
| G02-09 | 07,08 | Snapshot/read model, backup/restore cơ bản | Snapshot lỗi phục hồi view; restore DB+artifacts kiểm tra được |
| G02-10 | 06–09 | Bootstrap recovery và bounded shutdown | Nonterminal state được phân loại, budget không reset |
| G02-11 | 06,07,10 | CLI lifecycle/history và diagnostics | Output/exits đúng G01; mutation không bỏ qua ownership |
| G02-12 | 04–11 | Crash suite, README và handoff G03 | Báo cáo các case dưới đây; các invariant áp dụng có evidence |

G02-01 được làm ở mức hẹp với DB thật; G02-02 trở đi củng cố nền tảng trước khi mở rộng lifecycle. Không đưa slice ban đầu thành production release nếu chưa qua các bước durability/authority sau đó.

PR đề xuất: initial schema + create/history; writer/idempotency/ownership; lifecycle/authority; events/replay; artifacts/snapshot/backup; recovery/CLI/acceptance. Migration đã được chia sẻ không sửa in-place để tránh làm sai fixture upgrade.

## 12. Ma trận kiểm thử bắt buộc

| Case | Fault/input | Assertion |
|---|---|---|
| G02-T01 | DB mới | Migration đúng version/checksum; settings bắt buộc có hiệu lực |
| G02-T02 | Nâng cấp DB fixture cũ, checksum sai | Upgrade hợp lệ pass; checksum/version sai bị dừng có lý do |
| G02-T03 | Hai runtime cùng storage root | Chỉ một writer owner; runtime còn lại busy/conflict |
| G02-T04 | Kill trước transaction commit | State/event/receipt đều chưa commit |
| G02-T05 | Kill sau commit trước response/publish | Receipt có thể đọc lại; event đọc bù đúng một bản ghi durable |
| G02-T06 | Lặp command cùng key/hash | Không tăng thêm entity/revision/event do retry |
| G02-T07 | Cùng key khác hash hoặc expected version cũ | Conflict, dữ liệu cũ nguyên vẹn |
| G02-T08 | Hai SubmitTurn đồng thời | Tối đa một nonterminal turn; command còn lại conflict |
| G02-T09 | Task muốn COMPLETED không có PASS | Transition bị từ chối |
| G02-T10 | CancelTurn rồi submit turn mới; CancelSession rồi resume | Trường hợp đầu hợp lệ theo session state; terminal session không chạy lại |
| G02-T11 | Fork session có history/pending state | ID/lineage đúng; không copy authorization hoặc dispatch side effect |
| G02-T12 | Subscriber chậm, reconnect hoặc nhận event lặp | Writer không bị chặn; view resync/dedup đúng |
| G02-T13 | Replay history nhiều lần | Cùng projection; invocation count của executor fixture bằng 0 |
| G02-T14 | Artifact fail trước/sau rename/DB commit | Theo crash matrix; scanner không dọn active finalize |
| G02-T15 | Snapshot checksum/version sai | Rebuild view từ authority hoặc trả unsupported phù hợp |
| G02-T16 | Backup khi có WAL commits; restore root riêng | State/events/artifact manifest nhất quán sau restore |
| G02-T17 | DB busy, writer queue full, disk full | Lỗi hữu hạn; không commit một phần và không treo shutdown |
| G02-T18 | Scope/principal bị thay đổi hoặc quyền bị thu hồi lúc resume | Không dùng snapshot cũ để mở rộng quyền; hold/reject có event |
| G02-T19 | Restart ở nonterminal fixture task | State/budget giữ đúng; recovery event được lưu |
| G02-T20 | Không cài Python/provider | Toàn bộ suite G02 vẫn hoạt động |

Test dùng temporary runtime roots và disposable repository fixtures. File/process fault injection phải có ranh giới sở hữu rõ, không kill hoặc xóa tài nguyên ngoài fixture. Đếm mutation/invocation bằng dữ liệu authority/test recorder, không chỉ nhìn log text.

## 13. Invariants, evidence và cổng nghiệm thu

Nhóm invariant liên quan: 3–13 về durable entities/scope; 30–40 về storage/event/snapshot; 41 về recovery; 58–59 về completion guard; 65–66 về dữ liệu nhạy cảm; 88 về domain isolation; 99–100 về recovery/Rust-only operation. Các invariant có phần tool/Python chưa xuất hiện phải ghi applicability chính xác.

Đầu ra bàn giao dự kiến:

- Migrations và repository/commit ports, fixture DB phiên bản trước, document logical schema.
- Reports G02-T01–T20, crash checkpoints và cách chạy lại.
- `docs/architecture/storage.md`, `session-runtime.md`, `recovery.md` và ADR đã cập nhật nếu thay đổi.
- CLI/history demo và runbook backup/restore thử nghiệm.
- Contract handoff cho G03: tạo turn/task/agent run, lưu transcript/model metadata, append event và recover nonterminal execution.

Cổng nghiệm thu:

- [ ] State, durable event và receipt commit cùng transaction trong các use case yêu cầu.
- [ ] Một writer/storage root, queue hữu hạn và conflict handling có test thật.
- [ ] Lifecycle/terminal/resume/fork semantics thống nhất G00 và CLI.
- [ ] Authority không được lấy trực tiếp từ request body hoặc cwd.
- [ ] Event replay không tạo side effect và hỗ trợ subscriber đọc bù.
- [ ] Artifact/snapshot/backup có evidence trong điều kiện lỗi đã mô tả.
- [ ] Bootstrap/shutdown không reset budget hoặc đánh dấu work hoàn tất giả.
- [ ] Suite G02 chạy không cần Python hoặc credentials.
- [ ] G03 có ports bền vững để thêm model request mà không viết SQL trong agent runtime.

G02 đạt nghĩa là nền móng M0 chạy được. Không suy từ kết quả này rằng side effect bên ngoài đã an toàn để retry; phần đó phải được nghiệm thu ở G04.

# WA01 — Correctness, recovery và completion

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §7, §9–10, §13–14, §23.
Đọc trước: [quy ước](README.md), [WA00](WA00-verification-baseline.md). Tiếp theo: [WA02](WA02-capability-ownership.md).

## Mục tiêu và đầu vào

Sửa các lỗi được WA00 chứng minh: host mất liên kết router, retry nhiều owner, evidence stale, stream replay và verdict thành công thiếu bằng chứng. Giữ layout hiện tại để tách sửa behavior khỏi chuyển file. Gate đầu vào: WA00 pass, fixture tái lập và contract-map sẵn sàng.

> **Đầu vào từ WA00 (17/09/2026)**: baseline khóa tại revision `8bf74d5`; backlog ưu tiên B01–B09 tại [WA01-backlog.md](WA01-backlog.md) (B01 flake process spawn, B02/B03 recovery hold + turn non-terminal, B04 retry một tầng, B05 health một writer, B06 fault test interleaving, B09 router baseline run). Claim/evidence: [claim-evidence.md](../../architecture/target-v1/claim-evidence.md); scenario map: [acceptance-matrix.md](../../architecture/target-v1/acceptance-matrix.md). Fault harness `scripts/wa00-fault-harness.ps1` là test nền phải giữ xanh; quyết định owner/stores ở [ADR-018](../../adr/ADR-018-target-v1-baseline.md).

## Read-set và vùng sửa

| Hiện có | Trách nhiệm cần đọc |
|---|---|
| `crates/wind-router/src/{client,state,persistence,router}.rs` | Logical request, replay, fencing, outcome |
| `core/agent/wind-agent/src/execution/` và `src/recovery/` | Submit/commit/reconcile host |
| `runtime/wind-runtime/src/composition/recovery.rs` | Startup wiring |
| `adapters/wind-adapters/src/persistence/model/` | Durable link/request/tool call |
| `adapters/wind-adapters/src/tools/pipeline/` | Dispatch, ledger, receipt |
| `core/context/wind-context/src/evidence/` và adapters intelligence | Freshness/provenance |
| `core/agent/wind-agent/src/completion/` và `src/verification/` | Verdict và criteria |

Đọc theo từng bug, không nạp cả bảng cùng lúc. File mới đặt cạnh owner hiện tại; đường dẫn sau WA02 được cập nhật qua migration-map.

## WA01.P1 — Durable host–router request link

**Đầu vào:** reproduction lost-submit/restart và ADR-017.

1. `WA01.P1.T1`: định nghĩa link gồm task/attempt, logical request ID hoặc idempotency key đã persist trước submit, payload hash, generation, cursor, deadline, reservation, reconciliation status.
2. `WA01.P1.T2`: thêm migration append-only và API store; lưu ý host DB và router DB không cùng transaction. Mất response phải lookup/re-submit cùng key+hash theo contract, không tạo request mới.
3. `WA01.P1.T3`: recovery host acquire ownership → load pins → reconcile tasks/requests → effects → freshness → dispatch eligible. Router unavailable giữ recovery_pending đến deadline.
4. `WA01.P1.T4`: commit outcome và consumer checkpoint atomically trong host store; repeated delivery không tạo terminal/event/tool intent lần hai.

**Đầu ra:** durable link, recovery transition table, consumer compatibility notes.
**Gate:** lost-submit và host kill khi router đang chạy/đã xong trở lại cùng logical request; không có request mồ côi bị âm thầm thay thế.

## WA01.P2 — Một retry owner và stream commitment

**Đầu vào:** P1 và inventory gateway/provider paths.

1. `WA01.P2.T1`: router sở hữu physical retry/fallback. Khi gateway nằm dưới router, chỉ dispatch một attempt hoặc dùng chung ledger; bỏ retry multiplier đã xác minh.
2. `WA01.P2.T2`: ràng buộc queue/quota/first-output/idle/attempt timeout trong logical/task deadline; heartbeat không gia hạn vô hạn. Giữ credential/quota group chung, paid authorization độc lập ranking.
3. `WA01.P2.T3`: validate seq/generation, duplicate/gap replay và commitment. Không ghép response của hai physical attempts; gap do retention/privacy có recovery signal explicit.
4. `WA01.P2.T4`: assembler chỉ tạo tool intent sau complete+schema validation+durable dedup. Xử lý cancel vs success theo CAS/terminal rule; worker chưa chết vẫn chiếm slot thật.

**Đầu ra:** retry contract duy nhất, stream cases, usage estimate/unknown rõ ràng.
**Gate:** fault test xác nhận số physical attempts đúng budget, tool stream thiếu không dispatch, replay không nhân operation, terminal chỉ commit một lần.

## WA01.P3 — Freshness và mutation preconditions

**Đầu vào:** WA00 stale-file fixture; workspace identity/path invariants.

1. `WA01.P3.T1`: gắn evidence với source hash/revision và index generation. Startup đối soát và watcher invalidation; watcher chỉ là tín hiệu, không bảo đảm tuyệt đối.
2. `WA01.P3.T2`: ngay trước mutate, resolve resource, kiểm quyền/lease rồi revalidate precondition. Thay file bởi IDE/Git hoặc reparse/path race phải bị phát hiện theo authority contract.
3. `WA01.P3.T3`: index refresh lỗi trả stale/unknown, hạ confidence và direct inspection; không silently dùng snapshot cũ để patch.
4. `WA01.P3.T4`: invalidation ảnh hưởng relations/context liên quan, tránh full reindex vô điều kiện; cache key bao gồm revision.

**Đầu ra:** freshness contract và mutation regression tests.
**Gate:** file đổi giữa retrieval và apply dẫn tới reject/replan hoặc revalidation có evidence; không ghi đè dữ liệu mới.

## WA01.P4 — Effect reconciliation và verdict có evidence

**Đầu vào:** receipt/verification baseline; P1–P3.

1. `WA01.P4.T1`: review crash windows persist intent → PREPARED/DISPATCHING → external effect → receipt → verify. Persist mutation/event/outbox chung transaction khi cùng store.
2. `WA01.P4.T2`: trường hợp dispatch không có receipt trở thành OUTCOME_UNKNOWN; dùng operation ID/postcondition để reconcile. Non-reversible effect không blind replay.
3. `WA01.P4.T3`: CompletionVerdict chứa status, criteria_results, evidence_refs, unverified_items, remaining_risks. Model “done” không tự chuyển SUCCEEDED.
4. `WA01.P4.T4`: mandatory criteria thiếu/fail phải PARTIAL/FAILED hoặc trạng thái chờ hợp lệ; thẩm mỹ có deliverable READY_FOR_USER_REVIEW, không bịa acceptance người dùng.
5. `WA01.P4.T5`: cancel lưu durable reason; không xóa operation đang unknown hoặc tuyên bố rollback external effect.

**Đầu ra:** transition table, verdict contract và regression fixtures.
**Gate:** crash/cancel/reconnect không trùng terminal hoặc effect trong trường hợp có dedup; trường hợp không biết giữ unknown có hướng xử lý hữu hạn.

## WA01.P5 — Fault matrix và đóng gate

**Đầu vào:** tất cả sửa lỗi đã có targeted tests.

1. `WA01.P5.T1`: đăng ký test kill/restart multiprocess với barrier trước/sau durable writes; chạy lại baseline coding.
2. `WA01.P5.T2`: chạy router, agent, context, adapters và runtime suites liên quan, sau đó aggregate gate. So sánh contract/public output với baseline và giải thích thay đổi đúng mong muốn.
3. `WA01.P5.T3`: cập nhật migration-map, rủi ro còn lại và evidence cho WA02; không gộp move-only changes vào PR sửa lỗi.

**Đầu ra:** fault report và baseline correctness mới. **Gate:** tất cả cases dưới đây đạt.

| ID | Tình huống | Oracle |
|---|---|---|
| WA01-T01 / S01 | Submit nhận rồi mất response | Một logical request; hash conflict bị từ chối |
| WA01-T02 / S02 | Host chết trước/sau router outcome | Outcome recover; tool operation không nhân đôi |
| WA01-T03 / S06 | IDE/Git đổi file sau retrieval | Stale evidence không cho mutate vô điều kiện |
| WA01-T04 / S09 | Tool args partial, event replay/gap | Không dispatch sớm/lặp; gap có trạng thái rõ |
| WA01-T05 | Cancel/success race, model tự báo done | Một terminal commit; SUCCEEDED cần criteria evidence |
| WA01-T06 / S15 | Quota hết, deadline, provider treo | Wait/cancel hữu hạn; concurrency không vượt trần |

## Rollback và bàn giao

Mỗi nhóm sửa có PR riêng: durable links → retry/stream → freshness → verdict → fault gate. Trước migration chụp fixture backup; compatibility expansion cho phép binary cũ chỉ nếu đã test. Không downgrade store bằng xóa bảng chứa request/effect đang chạy. Khi rollback runtime, dừng dispatch mới và reconcile operation tồn đọng trước khi resume. Bàn giao WA02 API signatures và tests bắt buộc giữ nguyên behavior.

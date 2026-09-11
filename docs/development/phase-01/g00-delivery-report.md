# G00 — Báo cáo thực hiện, review G01–G04 và bàn giao G01

Trạng thái: **hoàn thành G00-01..G00-10** (SP-07 capture deferred có ghi nhận). Ngày: 2026-09-11. Owner: kiến trúc/Rust, phối hợp Windows systems.

Nguyên tắc xuyên suốt: chỉ đánh dấu đạt khi có evidence chạy thật; không tuyên bố coding agent, sandbox production hay intelligence production chỉ vì spike chạy được.

## 1. Đầu ra đã bàn giao

| G00 ID | Đầu ra | Đường dẫn | Trạng thái |
|---|---|---|---|
| G00-01 | Phạm vi MVP, UC-01..UC-12, fixture, máy chuẩn, ngưỡng | [mvp-acceptance](../../operations/mvp-acceptance.md), `fixtures/**` | Hoàn thành |
| G00-02 | ADR-001/006/010/011/013; ownership matrix | `docs/adr/ADR-00{1,6}-*.md`, `ADR-010`, `ADR-011`, `ADR-013`, [authority-boundaries](../../architecture/authority-boundaries.md) | Hoàn thành |
| G00-03 | ADR-002/003/004/005/007/008/009/012/014; state/protocol contracts | `docs/adr/ADR-00{2,3,4,5,7,8,9}-*.md`, `ADR-012`, `ADR-014`, [lifecycle-contracts](../../architecture/lifecycle-contracts.md), [protocol-v1](../../architecture/protocol-v1.md) | Hoàn thành |
| G00-04 | SP-01, SP-02 + cập nhật ADR-010 | [SP-01](../../architecture/spikes/SP-01-windows-sandbox.md), [SP-02](../../architecture/spikes/SP-02-process-tree.md), `spikes/SP-01-sandbox/`, `spikes/SP-02-process-tree/` | Hoàn thành (6/6, 5/5) |
| G00-05 | SP-03, SP-04 + cập nhật ADR-003/004/005 | [SP-03](../../architecture/spikes/SP-03-sqlite-durability.md), [SP-04](../../architecture/spikes/SP-04-artifact-atomic-write.md), `spikes/SP-03-sqlite/`, `spikes/SP-04-artifact/` | Hoàn thành (7/7, 7/7) |
| G00-06 | SP-05 + model mediation | [SP-05](../../architecture/spikes/SP-05-python-ipc.md), `spikes/SP-05-ipc/`, `fixtures/ipc/` | Hoàn thành (9/9) |
| G00-07 | SP-07 hardware matrix + deferred | [SP-07](../../architecture/spikes/SP-07-recording.md), `spikes/SP-07-recording/evidence/run.json` | Ma trận xong; capture deferred |
| G00-08 | 100 invariants → owner/phase/case/evidence | [invariant-traceability](../../architecture/invariant-traceability.md) | Hoàn thành (100 dòng; 25 evidence) |
| G00-09 | SP-06 live + technology baseline | [SP-06](../../architecture/spikes/SP-06-provider.md), `spikes/SP-06-provider/`, [ADR-014](../../adr/ADR-014-technology-and-capability-baseline.md) | Hoàn thành (7/7, ~0,00007 USD) |
| G00-10 | Review G01–G04, issue/PR split, bàn giao | tài liệu này | Hoàn thành |

## 2. Evidence index (spike)

| Spike | Case | Kết quả | Evidence |
|---|---|---|---|
| SP-01 sandbox | T1 canonical/junction; T2 ACL deny; T3 AppContainer launch; T4 lowbox fs; T5 lowbox network; T6 baseline | 6/6 pass | `spikes/SP-01-sandbox/evidence/run.json` |
| SP-02 process tree | T1 TerminateJobObject; T2 kill-on-close; T3 hai run độc lập; T4 timeout; T5 no survivors | 5/5 pass | `spikes/SP-02-process-tree/evidence/run.json` |
| SP-03 SQLite | T1 commit/reopen; T2 crash before; T3 crash after; T4 idempotency; T5 reader; T6 sequence; T7 sync profiles | 7/7 pass | `spikes/SP-03-sqlite/evidence/run.json` |
| SP-04 artifact | T1 happy; T2 mid-write; T3 before-rename; T4 after-rename/quarantine; T5 concurrent scanner; T6 metadata resolve; T7 orphan ledger | 7/7 pass | `spikes/SP-04-artifact/evidence/run.json` |
| SP-05 IPC | IPC-01..09 handshake/version/noisy/oversize/timeout/crash/env/model mediation | 9/9 pass | `spikes/SP-05-ipc/evidence/run.json` |
| SP-06 provider | C1 catalog; C2 text stream; C3 tool call; C4 cancel; C5 error; C6 fixture; C7 reasoning | 7/7 pass (live) | `spikes/SP-06-provider/evidence/run.json` |
| SP-07 recording | NVENC/libx264 benchmark; dshow devices; WGC/WASAPI support | Matrix only | `spikes/SP-07-recording/evidence/run.json` |

Chạy lại:

```powershell
cd spikes
cargo run --offline -p sp01-sandbox --bin sp01-sandbox
cargo run --offline -p sp02-process-tree --bin sp02-process-tree
cargo run --offline -p sp03-sqlite --bin sp03-sqlite
cargo run --offline -p sp04-artifact --bin sp04-artifact
cargo run --offline -p sp05-ipc --bin sp05-ipc
cargo run -p sp06-provider --bin sp06-provider   # cần OPENROUTER_API_KEY
```

## 3. Review G01–G04

### 3.1. Kết luận chung

- Các tài liệu G01–G04 dùng đúng tên entity/state/port với [lifecycle-contracts](../../architecture/lifecycle-contracts.md) và [protocol-v1](../../architecture/protocol-v1.md); không phát hiện xung đột chặn triển khai.
- Các điểm lệch nhỏ dưới đây đã được xử lý bằng tài liệu G00 (không sửa G01–G04), ghi rõ để G01/G02 implement theo.

| # | Phát hiện | Xử lý | Ảnh hưởng |
|---|---|---|---|
| 1 | G02 gọi bảng idempotency là `idempotency_keys`; protocol/ADR-003 gọi khái niệm `CommandReceipt` | Chốt: bảng storage tên `idempotency_keys`, mỗi hàng chứa receipt; contract vẫn là `CommandReceipt` | G02 migration dùng đúng tên bảng; không đổi ngữ nghĩa |
| 2 | G02 dùng `sessions.revision`; protocol-v1 dùng `committed_version` | Chốt: `committed_version` trong receipt = revision đã commit; cột schema là `revision` | Ghi chú mapping ở ADR-012; không cần đổi contract |
| 3 | G02 §6 yêu cầu bổ sung event archive/cancel/recovery còn thiếu | [lifecycle-contracts](../../architecture/lifecycle-contracts.md) §8 bổ sung `session.archived`, `turn.cancelled`, `task.cancelled`, `agent.cancelled`, phân loại durable/transient | G02 dùng đúng tên event; G01 fixture schema bám theo |
| 4 | G03 dùng "error kind" (RateLimited, DeadlineExceeded...) trong khi protocol-v1 dùng code ổn định | Mapping: RateLimited→`PROVIDER_RATE_LIMITED`, TemporarilyUnavailable→`PROVIDER_TIMEOUT`, InvalidRequest→`INVALID_COMMAND`, MissingCredential→`SECRET_MISSING`, StreamInterruptedAfterCommit→`PROVIDER_MALFORMED_STREAM` (giữ committed output) | Adapter map kind→code tại gateway; CLI exit code theo bảng §3.3 |
| 5 | Tên CLI: G01/G02 dùng `wind-agent`; mvp-acceptance dùng `wind` | Đã sửa mvp-acceptance sang `wind-agent` | Không còn hai spelling |
| 6 | G03 thêm bảng `model_request_attempts`, `provider_instances`; G04 thêm `approvals`, `checkpoints`, `verification_results` | G02 §4 cho phép bổ sung theo phase; ADR-012 ghi thứ tự migration | Không tạo DB riêng; migration tăng dần |
| 7 | G04 nói detached process không hỗ trợ MVP; lifecycle nói "trừ detached" | Chốt: MVP trả `unsupported` cho detach; semantics detached giữ cho G07, không hứa ở G04 | G04 implementation trả lỗi rõ |
| 8 | G02 §8.1 artifact commit chưa nhắc inflight marker | ADR-005 bắt buộc marker + owner-liveness; SP-04 chứng minh grace mtime đơn thuần không đủ | G02 phải thêm marker vào `atomic_write` |
| 9 | G01 exit code (0/2/10/11/12/13/14/70) và protocol error code | Ánh xạ: `POLICY_DENIED`/`APPROVAL_DENIED`→10; `APPROVAL_EXPIRED`/pending→11; `TURN_ALREADY_ACTIVE`→12? Không: cancel→12; `TURN_ALREADY_ACTIVE`/`VERSION_CONFLICT`/idempotency→14; verification fail→13; `INVALID_COMMAND`→2; còn lại→70 | G01 in bảng mapping trong CLI contract; G02–G04 dùng thống nhất |
| 10 | G03 catalog yêu cầu version/giá xác minh ngoài trí nhớ | ADR-014 ghi nguồn xác minh live ngày 2026-09-11 và điều kiện smoke primary/fallback trước khi chốt | G03 không được "chốt" model khi chưa smoke |
| 11 | SP-07 chưa có capture | ADR-013/ADR-014 giữ recording ở trạng thái chưa hỗ trợ; G12 phải test trước khi tuyên bố | Không ảnh hưởng G01–G04 |

### 3.2. Điểm đã được G00 tháo chặn

- **Sandbox/process trên Windows**: SP-01 + SP-02 chứng minh AppContainer/ACL/job object chạy thật, không cần admin → G04 có thể triển khai profile và cleanup mà không còn câu hỏi "làm được không".
- **Durability**: SP-03/SP-04 xác nhận transaction, idempotency, sequence, artifact commit, scanner → G02 không bị chặn bởi câu hỏi WAL/atomic rename.
- **Python boundary**: SP-05 chứng minh JSON-RPC, version, timeout, env tối thiểu, không key → G05 có contract tham chiếu.
- **Provider**: SP-06 chứng minh streaming/tool-call/reasoning/error/cancel với OpenRouter thật → G03 có baseline và fixture.
- **Contracts**: protocol-v1 + lifecycle-contracts là nguồn thống nhất cho ID/envelope/state/error/idempotency.

### 3.3. Điểm vẫn phải xử lý ở G01–G04 (không chặn G01)

- G01: thiết kế redaction cụ thể (invariants 65/66 đang `review-required`); migration runner; dependency check.
- G03: smoke thật primary/fallback; rate limit; cancel API nếu có.
- G04: capability `internetClient`; AC + job + `cmd.exe`/PowerShell; breakaway; TOCTOU; crash sau side effect trước receipt (C6); ghi/rename/delete trong lowbox.
- G02: power-loss profile (quyết định `synchronous=FULL` theo yêu cầu sản phẩm); pid reuse trong inflight marker (thêm process start time).

## 4. Cổng nghiệm thu G00

| Điều kiện | Trạng thái | Ghi chú |
|---|---|---|
| UC-01–UC-12 có cách kiểm chứng, phạm vi MVP rõ | [x] | mvp-acceptance §3, fixture §5 |
| ADR nền tảng chốt; dependency/transaction boundary triển khai được | [x] | 14 ADR + authority-boundaries |
| State/command/event/model/tool/approval contracts thống nhất ID/ngữ nghĩa | [x] | protocol-v1 + lifecycle-contracts |
| SP-01–SP-06 evidence; SP-07 có kết quả/deferred ghi nhận | [x] | 41/41 case spike pass; SP-07 matrix + deferred |
| Sandbox Windows đủ để tiếp tục G04; không đồng nhất parser với isolation | [x] | SP-01/SP-02; ADR-010 |
| 100 invariants có owner; G05+ gắn kế hoạch, chưa đánh dấu pass | [x] | invariant-traceability: 25 evidence, 71 planned, 4 review-required |
| Fixture và ngưỡng quality/cost/latency; credentials không trong repo | [x] | mvp-acceptance §4/§5; `fixtures/**`; key chỉ ở env |
| G01 nhận toolchain baseline, schema contract, dependency rules, acceptance suite outline | [x] | §6 dưới đây |

Điều kiện còn treo có chủ đích: SP-07 capture (deferred, không chặn coding MVP); smoke primary/fallback (G03); capability network chi tiết (G04).

## 5. Chia issue/PR cho G01–G04

### G01 — Nền tảng (1–2 người-tuần)

| PR | Issues | Nội dung | Phụ thuộc | Nghiệm thu |
|---|---|---|---|---|
| G01-P1 | G01-01 | Cargo/uv workspace, `rust-toolchain.toml`, lockfile, scripts bootstrap/build/test/lint | G00 | Clean machine build; lockfile không đổi |
| G01-P2 | G01-02, G01-04 | Domain IDs/envelope/error, contracts/ports, schema generation + fixtures | P1 | Round-trip + negative fixtures; sinh schema 2 lần không diff |
| G01-P3 | G01-05, G01-06 | Config layering/validation, effective view, CLI `doctor`/`config`/`version` | P2 | Exit/stdout/stderr đúng contract; doctor chỉ đọc |
| G01-P4 | G01-03, G01-07, G01-08 | Test harness, scripted fixtures, dependency/redaction checks, CI, README | P2, P3 | CI Windows chạy thật; dependency cấm và secret fixture fail đúng |

### G02 — Durable runtime (3–5 người-tuần)

| PR | Issues | Nội dung | Phụ thuộc | Nghiệm thu |
|---|---|---|---|---|
| G02-P1 | G02-01, G02-02 | Migration runner + schema MVP + writer ownership; vertical slice create session/history | G01 | G02-T01–T03; restart giữ state |
| G02-P2 | G02-03, G02-04 | Bounded writer, commit batch, scoped idempotency/receipt | P1 | G02-T04–T07 |
| G02-P3 | G02-05, G02-06 | Authority snapshot + session/turn/task/agent lifecycle handlers | P2 | G02-T08–T11; invalid transitions |
| G02-P4 | G02-07 | Event append/publish/cursor/replay | P2, P3 | G02-T12, T13, T19 |
| G02-P5 | G02-08, G02-09 | Artifact store + scanner; snapshot/backup/restore | P1, P2 | G02-T14–T17; ADR-005 marker |
| G02-P6 | G02-10, G02-11, G02-12 | Recovery/shutdown, CLI, crash suite, bàn giao G03 | P3–P5 | G02-T18–T20; cổng G02 |

### G03 — Model gateway và chat (2–4 người-tuần)

| PR | Issues | Nội dung | Phụ thuộc | Nghiệm thu |
|---|---|---|---|---|
| G03-P1 | G03-01, G03-03 | Canonical model DTO/errors/fixtures + scripted adapter + adapter thật (OpenRouter) | G02 | Contract fixtures; scripted pass CI |
| G03-P2 | G03-02, G03-05 | Catalog tĩnh + secret store/ref; migration model request/attempt/usage/transcript | G02, P1 | Key không vào event/log; schema lên đúng |
| G03-P3 | G03-04 | Context/instruction builder tối thiểu | G02 | Hierarchy/scope/token; không đọc ngoài allowed |
| G03-P4 | G03-06, G03-07 | Streaming assembler/commitment, budget reservation, deadline/cancel/retry | P1, P2 | UC-08; cost/usage đúng; reasoning tách |
| G03-P5 | G03-08, G03-09 | Direct strategy, chat verification, recovery in-flight/committed | P3, P4 | UC-02; restart không lặp stream |
| G03-P6 | G03-10, G03-11 | CLI chat/run, acceptance/live evidence, bàn giao G04 | P5 | Smoke primary/fallback; cổng G03 |

### G04 — Tool execution và coding MVP (5–8 người-tuần)

| PR | Issues | Nội dung | Phụ thuộc | Nghiệm thu |
|---|---|---|---|---|
| G04-P1 | G04-01, G04-02 | Tool/operation/result DTO, registry; resource normalization, protected resources | G03 | Unknown tool/schema bị chặn trước resource |
| G04-P2 | G04-03, G04-04 | Policy matcher/precedence; approval service + migrations | P1 | Allow/ask/deny; approval operation-bound |
| G04-P3 | G04-05 | Sandbox profiles + capability detection + process manager (job object, AppContainer) | P1, SP-01/02 | Test bên trong process thử truy cập bị cấm |
| G04-P4 | G04-06, G04-07, G04-08 | Execution ticket/attempt ledger; fs tools + checkpoint; shell tools + cancel/timeout | P2, P3 | UC-05/06/09; crash matrix |
| G04-P5 | G04-09, G04-10, G04-11 | git status/diff; model→tool→model loop; VerificationPlan + repair | P4, G03 loop | UC-03/11; test fail không COMPLETED |
| G04-P6 | G04-12, G04-13, G04-14 | Reconciliation + recovery; CLI approval/diff/evidence; acceptance M1 | P5 | UC-01..12; cổng G04 |

Thứ tự tối thiểu: G01 → G02 → G03 → G04 (một luồng). Nếu có ≥3 người: P3 của G02 và P2–P3 của G03 có thể chạy song song sau khi contract G00 ổn định; G04-P3 (sandbox) bắt đầu ngay sau G01 vì cơ chế đã kiểm chứng.

## 6. Bàn giao G01

| Hạng mục | Nội dung |
|---|---|
| Toolchain baseline | [ADR-014](../../adr/ADR-014-technology-and-capability-baseline.md): Rust 1.97.1 MSVC, edition 2021, pin `rust-toolchain.toml`; Python 3.11.15/uv optional; SQLite bundled 3.45.0; reqwest/rustls; windows-sys 0.59; sha2 0.10 |
| Schema contract | [protocol-v1](../../architecture/protocol-v1.md) §2–§13; [ADR-012](../../adr/ADR-012-schema-and-migration-lifecycle.md); G02 §4 logical schema; bảng `idempotency_keys`, `events(unique session,sequence)`, `schema_versions` |
| Dependency rules | [ADR-001](../../adr/ADR-001-authority-and-dependency.md) §3.8; [dependency model](../../13-dependency-model.md); G01 §3.1; CI check bắt buộc |
| Acceptance suite outline | [mvp-acceptance](../../operations/mvp-acceptance.md) UC-01..12; G01-T01..T10; G02-T01..T20; case ID `INV-*` trong [invariant-traceability](../../architecture/invariant-traceability.md) |
| Fixtures | `fixtures/repo-mini` (lỗi off-by-one), `fixtures/tasks-20.jsonl`, `fixtures/provider/scripted-sse/scenarios.json`, `fixtures/idempotency/cases.json`, `fixtures/crash/points.md`, `fixtures/ipc/worker.py` + `scenarios.md` |
| Spike tham chiếu | `spikes/SP-01..SP-06` (code + evidence); `spikes/SP-07` (matrix) |
| Ràng buộc bắt buộc khi implement G01 | Không copy crate spike thành production; không commit credential; `spikes/` không là workspace member của repo sản phẩm |

## 7. Rủi ro còn lại (theo dõi)

| Rủi ro | Mức | Xử lý |
|---|---|---|
| AppContainer network capability chưa test | Cao cho profile network | G04 test `internetClient` + firewall trước khi bật; nếu fail → từ chối dispatch |
| AC + job object + shell tools chưa test cùng lúc | Cao cho G04 | G04-P3/P4 test thật; không coi SP-01/02 riêng lẻ là đủ |
| Crash sau side effect trước receipt (C6) | Cao cho side effect an toàn | G04-P4/G04-P6 test; reconcile UNKNOWN |
| Power-loss SQLite | Trung bình | Quyết định profile `FULL` theo sản phẩm; tài liệu hóa giới hạn NORMAL |
| Migration nâng cấp schema | Trung bình | G02-T02; forward-only + backup |
| Provider primary/fallback/rate limit | Trung bình | G03 smoke; G08 mở rộng |
| WGC/WASAPI capture | Thấp cho MVP | G11/G12; ước lượng G12 giữ 6–12 người-tuần |
| Pid reuse trong inflight marker | Thấp | G02 thêm process start time |

## 8. Không tuyên bố

- Chưa có coding agent, chưa có sandbox production, chưa có intelligence production.
- Các con số hiệu năng/chi phí trong spike là đo trên máy chuẩn A, không phải SLA sản phẩm.
- G00 đã xong về hợp đồng và bằng chứng kỹ thuật; G01–G04 vẫn phải triển khai và nghiệm thu theo cổng của chúng.

## 9. Bổ sung hoàn thiện deliverable G00 (2026-09-11)

Chuẩn hóa artifact theo [g00.md](../../../g00.md) §15, không thay đổi quyết định kiến trúc:

| Artifact | Đường dẫn | Nội dung |
|---|---|---|
| JSON Schema v1 | [`schemas/`](../../../schemas/README.md) | command-envelope, event-envelope, errors, ipc-v1 + examples |
| Contract test G00-03 T01–T06 | `schemas/tests/`, [`evidence/g00/contracts/run.json`](../../../evidence/g00/contracts/run.json) | transition, idempotency, round-trip, version rejection, error mapping, IPC malformed — **6/6 PASS** |
| Contract docs | [`docs/contracts/`](../../contracts/) | identifiers, commands, events, errors, idempotency, state-machines, ipc-v1 |
| G00 deliverables | [`docs/development/phase-01/g00/`](g00/README.md) | M1 scope/use-cases/scenarios, reference environment, authority matrix, invariant matrix, báo cáo SP, test report, final verdict |
| Evidence index | [`evidence/g00/`](../../../evidence/g00/README.md) | contracts/windows/storage/ipc/recording |
| Sửa lỗi workspace spike | `spikes/Cargo.toml` | `exclude = ["SP-07-recording"]` (SP-07 không có Cargo.toml làm cargo workspace fail) |

Re-run toàn bộ (2026-09-11): SP-01 6/6, SP-02 5/5, SP-03 7/7, SP-04 7/7, SP-05 9/9, SP-06 7/7 live, contract 6/6; SP-07 matrix (2 PASS / 5 BLOCKED capture).

**Kết luận cập nhật:** `READY_FOR_G01` — xem [g00-final-verdict.md](g00/g00-final-verdict.md). Tổng hợp test: 58 PASS / 0 FAIL / 5 BLOCKED (recording capture deferred).

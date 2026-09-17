# WA03 — Host độc lập và desktop control plane

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §3, §6–7, §14, §19–20.
Đọc trước: [quy ước](README.md), [WA02](WA02-capability-ownership.md). Tiếp theo: [WA04](WA04-delegation-resources.md).

## Mục tiêu và đầu vào

Desktop đóng/crash không làm task mất; UI/CLI dùng cùng host control API và hiển thị đúng trạng thái durable. Gate đầu vào: WA02 pass, WA01 recovery giữ nguyên. Tauri + React/TypeScript là lựa chọn thiết kế cần spike xác nhận packaging/IPC; không chuyển scheduling, secrets hay DB vào renderer.

## File đích

```text
apps/host/src/{main,control,lifecycle}/
apps/supervisor/src/{main,lifecycle,emergency_stop}/
apps/desktop/src-tauri/          shell và typed IPC commands
apps/desktop/src/features/{missions,runs,settings}/
apps/cli/                       consumer của cùng control client
runtime/wind-runtime/src/control/{contract,client}/
platform/windows/src/ipc/       named pipe mechanics/peer identity
protocol/wind-protocol/         framing/envelope/schema sinh
tests/system/host_control/      đăng ký runner ở P1
```

Tên module là định hướng; file đơn giản không cần thư mục riêng. Agent sở hữu TaskSpec/status; control layer chuyển request tới facade, không tạo một task store khác.

## WA03.P1 — Spike IPC và contract control API

**Đầu vào:** runtime facade, Windows baseline, schema/version conventions.

1. `WA03.P1.T1`: spike named pipe ACL, peer identity, framing, cancel/deadline và reconnect trên Windows thực. Xác minh cả identity được phép và identity bị từ chối.
2. `WA03.P1.T2`: chốt envelope request_id/version/deadline, max message size, typed errors, idempotency và compatibility window. Start task lặp cùng key không tạo task mới.
3. `WA03.P1.T3`: định nghĩa create/get/list task, pause/resume/cancel, snapshot/subscribe, settings/grants qua owner API. Command allowlist, không generic shell bridge.
4. `WA03.P1.T4`: thiết kế snapshot watermark + event tail; cursor expired trả yêu cầu resnapshot, không giả đã replay đủ. Backpressure và slow subscriber có policy bounded.

**Đầu ra:** spike evidence, versioned contracts, test runner registration. **Gate:** framed roundtrip, denied peer, oversized/malformed message và reconnect đã thử thật.

## WA03.P2 — Tách lifecycle host/supervisor

**Đầu vào:** P1, recovery sequence WA01.

1. `WA03.P2.T1`: host có composition root từ runtime; startup ownership lock ngăn hai host cùng channel. Chỉ nhận dispatch sau recovery gate.
2. `WA03.P2.T2`: supervisor minimal khởi động/health/restart host/router, có restart backoff/ceiling và diagnostics. UI không sở hữu host process lifetime.
3. `WA03.P2.T3`: Job Object/process-tree policy phân biệt UI, host, tool và capture tương lai; kill desktop không giết host theo inherited job ngoài ý muốn.
4. `WA03.P2.T4`: emergency stop ngừng dispatch/delegation, revoke grants qua security owner, cancel tool theo adapter; giữ ledger và trạng thái unknown nếu chưa xác nhận dừng.

**Đầu ra:** host/supervisor binaries và lifecycle transitions. **Gate:** UI kill không làm host chết; host kill restart reconcile đúng; restart storm bị chặn có lý do.

## WA03.P3 — Client chung và durable event views

**Đầu vào:** P1/P2 và task/event store owner.

1. `WA03.P3.T1`: client Rust dùng chung CLI/Tauri shell; contract/client không import host implementation.
2. `WA03.P3.T2`: snapshot đọc nhất quán ở watermark; subscribe từ watermark, dedup seq/generation trong projection. Kết nối mất giữa snapshot và tail không mất transition.
3. `WA03.P3.T3`: reconnect exponential backoff có deadline/cancel; phân biệt host unavailable và task failed. Client không tự replay mutation thiếu idempotency.
4. `WA03.P3.T4`: CLI automation chuyển cùng facade/API; giữ documented compatibility hoặc báo deprecation explicit.

**Đầu ra:** shared client, projection tests, CLI contract cập nhật. **Gate:** UI/CLI quan sát cùng task ID/version/terminal verdict sau reconnect.

## WA03.P4 — Missions, Runs, Settings

**Đầu vào:** typed client và error semantics.

1. `WA03.P4.T1`: Missions nhập goal, constraints, acceptance criteria; kiểm required fields; không tự suy ngân sách từ tài khoản cũ.
2. `WA03.P4.T2`: Runs hiển thị state, current step, artifacts/evidence, model/tool usage và unknown. Chuẩn bị view task graph nhưng không giả đã có worker delegation.
3. `WA03.P4.T3`: Settings cấu hình model profile, budget, privacy/grants và channel; secret nhập qua cơ chế bảo vệ, renderer không lưu/log secret dài hạn.
4. `WA03.P4.T4`: pause, cancel, terminate, rollback dùng nhãn/confirmation phù hợp semantics; user thấy tác động còn pending/unknown. UI loading/error/empty/reconnect states đầy đủ.

**Đầu ra:** desktop vertical slice từ nhập mission đến artifact/verdict. **Gate:** chạy scripted coding task thật; đóng/mở app vẫn thấy đúng trạng thái, không freeze bởi model/tool.

## WA03.P5 — Fault và bảo mật control plane

**Đầu vào:** desktop slice P4.

1. `WA03.P5.T1`: chạy kill/reconnect, snapshot-gap, slow consumer, unauthorized peer, invalid schema và version mismatch.
2. `WA03.P5.T2`: đo responsiveness/cancel acknowledgement/memory trên máy baseline; ghi ngưỡng trước acceptance. Kiểm log redaction và renderer command allowlist.
3. `WA03.P5.T3`: ghi operational notes startup/stop/diagnostics; bàn giao resource hooks cho WA04 và process lifecycle hooks cho WA06.

**Đầu ra:** E2E evidence và SLO baseline. **Gate:** mọi case bắt buộc dưới đây pass.

| ID | Tình huống | Oracle |
|---|---|---|
| WA03-T01 / S03 | Kill UI lúc task đang chạy | Task tiếp tục, reopen cùng task/outcome |
| WA03-T02 / S03 | Event phát sinh giữa snapshot và tail | Projection không mất/lặp transition |
| WA03-T03 | Host crash/router complete | Recovery WA01, không tool duplicate |
| WA03-T04 | Peer sai, frame lớn, protocol sai | Fail closed trước dispatch; host vẫn sống |
| WA03-T05 | Pause/cancel/terminate và reconnect | State đúng semantics; cancel không bị hiểu là undo |

## Rollback và bàn giao

Giữ CLI làm recovery client nếu desktop lỗi. Rollback UI không đổi task store; client cũ chỉ kết nối trong compatibility window đã test. Khi host binary rollback, drain/checkpoint hoặc giữ pins và reconcile như WA01; không chạy song song hai host trên cùng channel. PR order: IPC spike/contracts → host/supervisor → client → UI → E2E.

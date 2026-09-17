# WA04 — Task DAG, worker và quản lý tài nguyên

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §7–9, §14, §19–20, §23.
Đọc trước: [quy ước](README.md), [WA03](WA03-desktop-host.md). Tiếp theo: [WA05](WA05-integration-sdk.md).

## Mục tiêu và đầu vào

Một agent chính giao task con bền vững, Rust scheduler quyết định dispatch, lease và budget. Worker trả artifact/evidence; parent không merge chỉ vì worker báo done. Gate đầu vào: host/recovery/control API WA03 pass; resource identity và execution gate hiện tại dùng lại.

## File đích và owner

```text
capabilities/agent/src/{tasks,scheduler,workers,budget,recovery}/
capabilities/workspace/src/{resources,leases,worktrees,artifacts}/
capabilities/security/src/grants/
capabilities/intelligence/src/{planning,context}/
apps/desktop/src/features/runs/
tests/system/delegation/
```

Agent sở hữu task DAG, worker assignment/generation và parent-child budget. Workspace sở hữu resource leases/identity/checkpoints. Router sở hữu provider quota/credential concurrency. Hai loại lease chia contract fencing rõ, không cùng ghi một bảng lease từ nhiều capability.

## WA04.P1 — Task/assignment contracts và persistence

**Đầu vào:** task model hiện tại, WA01 IDs/verdict và version pinning.

1. `WA04.P1.T1`: mở rộng TaskSpec: parent, goal/constraints/criteria, inputs, resources, budget/deadline, revision, release manifest, recovery policy; giữ mapping task/turn cũ explicit.
2. `WA04.P1.T2`: task_edges có artifact input/output contracts; validate cycle, missing dependency và optional node. Planner chỉ đề xuất graph, scheduler validate trước persist.
3. `WA04.P1.T3`: Assignment chứa role/scope/artifacts/grants/deadline/reservation/pins/generation. Worker result chứa Artifact+Evidence+Status và generation, không trực tiếp ghi terminal parent.
4. `WA04.P1.T4`: append-only migration tasks/attempts/edges/assignments và events atomically. Transition table có WAITING_*, PAUSED, VERIFYING và terminal; retry tạo attempt mới.

**Đầu ra:** contracts, migrations, graph validator. **Gate:** DAG sai bị reject trước scheduling; terminal task không bị resume; old tasks migrate được.

## WA04.P2 — Scheduler, worker lifecycle và fencing

**Đầu vào:** P1, host cancellation/lifecycle.

1. `WA04.P2.T1`: implement ready queue bounded, fairness, dependency satisfaction, worker count/depth caps; đề xuất mặc định 2 worker là config có thể đổi.
2. `WA04.P2.T2`: acquire/renew assignment lease với generation; late completion dùng CAS fencing và không thể overwrite winner/artifact refs.
3. `WA04.P2.T3`: retry/replace/accept_partial/skip_optional/escalate/fail_parent ghi reason và budget. Process chưa xác nhận chết giữ occupancy; không mở slot giả.
4. `WA04.P2.T4`: parent restart reconstruct graph/leases, reconcile running children trước cấp assignment mới. Cancellation lan xuống children nhưng không xóa receipt.

**Đầu ra:** durable scheduler/worker state machine. **Gate:** restart và worker replacement không tạo hai winner hoặc vượt concurrency.

## WA04.P3 — Resource arbitration và tích hợp kết quả

**Đầu vào:** scheduler leases, workspace identity.

1. `WA04.P3.T1`: worker code dùng worktree riêng từ base revision; integration step kiểm base, conflict, test và scope trước merge. Conflict lưu artifact diff và chờ xử lý, không force overwrite.
2. `WA04.P3.T2`: resource lease cho editor/project, binary assets, desktop interaction, browser context/tab; global resource identity tránh alias cấp hai writer.
3. `WA04.P3.T3`: admission GPU/encoder/disk dựa capacity; lock acquisition order hoặc deadlock detection và timeout, không giữ resource vô hạn khi chờ model.
4. `WA04.P3.T4`: workspace cấp lease handle/fencing token cho execution; grant kiểm bởi security và revalidate trước effect. Thu hồi lease không đồng nghĩa external process đã dừng.

**Đầu ra:** resource model và merge/verify pipeline. **Gate:** hai worker đụng cùng resource bị serialize/conflict trước mất dữ liệu; không vượt lease nhờ đổi path/tab alias.

## WA04.P4 — Budget, context và nhiệm vụ dài

**Đầu vào:** task graph, router usage/deadline contracts.

1. `WA04.P4.T1`: reserve từ parent atomically trước child dispatch, settle theo actual, giữ reserve cho usage unknown; child retry không reserve kép hoặc reset tổng chi phí.
2. `WA04.P4.T2`: deadline child nằm trong parent; model fallback phải thuộc permitted set. Worker/beta dùng chung quota thật qua router; không suy thêm quota từ API key.
3. `WA04.P4.T3`: context compaction giữ goal, constraints, decisions, outstanding work, source refs, grants, budget và pinned versions; không nâng instruction untrusted thành trusted.
4. `WA04.P4.T4`: version thay đổi chỉ áp dụng task mới hoặc checkpoint+attempt mới. UI hiển thị task tree, reservation/usage unknown và nguyên nhân wait.

**Đầu ra:** budget ledger, context checkpoint và Runs graph. **Gate:** hết budget/deadline dừng/pause có reason; compaction/restart không mất constraints hoặc mở quyền.

## WA04.P5 — Multi-worker acceptance

**Đầu vào:** P1–P4 và registered system runner.

1. `WA04.P5.T1`: chạy task hai worker trên repo fixture: sửa hai vùng độc lập, rồi fixture conflict; kiểm parent chỉ SUCCEEDED khi integration verification đạt.
2. `WA04.P5.T2`: fault parent kill, expired lease, late result, hanging process, cancelled child và unknown usage; quan sát store generations/reservations.
3. `WA04.P5.T3`: stress bounded queue/fairness và task dài qua nhiều compactions; báo measured limits thay vì hứa worker vô hạn.

**Đầu ra:** trace task → attempt → worker → operation → artifact → verification. **Gate:** matrix dưới đạt và không regression WA01/WA03.

| ID | Tình huống | Oracle |
|---|---|---|
| WA04-T01 / S04 | Worker lease hết rồi trả muộn | Late result fenced; winner không đổi |
| WA04-T02 / S05 | Hai worktree/editor writers xung đột | Conflict/serialization; không mất dữ liệu |
| WA04-T03 / S15 | Retry child, usage unknown, budget hết | Không reserve kép; tổng chi không vượt policy |
| WA04-T04 / S16 | Compaction + parent restart | Goal/grants/pins/remaining work giữ đúng |
| WA04-T05 | Process treo khi lease hết | Occupancy còn giữ tới khi xác nhận dừng |
| WA04-T06 | Cycle/depth overflow/cancel tree | Reject hoặc terminal đúng; không spawn vô hạn |

## Rollback và bàn giao

Tắt delegation admission để chạy single-worker trên contract mới; không xóa DAG/reservations của task đang chạy. Drain/checkpoint workers, reconcile leases/effects, chỉ downgrade schema khi compatibility đã test. Bàn giao WA05 Assignment/resource grant/lease API; WA08 dùng RunEvidenceBundle nền từ artifacts/verdict. PR order theo P1–P5, tách scheduler khỏi UI view.

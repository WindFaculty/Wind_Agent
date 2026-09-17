# WA01 B06 — Fault test interleaving host chết / router hoàn tất (S02): PASS

Run: `20260917T185331Z-d571480`. Revision nguồn: `d571480` + working tree (xem `manifest.json`).

## Test mới

`router_phase7_multiprocess::host_death_while_router_completes_keeps_one_logical_request`

1. Router binary thật chạy scenario `text-pause` (có khoảng nghỉ giữa stream).
2. Child **host process** (chính test binary, chế độ `WIND_P7_CHILD_*`) submit logical request, ghi marker, ở lại attached.
3. Parent đợi request được admit + `attempts_count >= 1` rồi **kill child giữa chừng**.
4. Router tiếp tục detached execution: terminal `Succeeded`, `attempts_count = 1`.
5. Host mở lại replay cùng `request_id` + idempotency key + payload hash: cùng outcome, **vẫn 1 physical attempt**.
6. Reattach từ cursor 0: đúng 3 `TextDelta` (`ABC`), không nhân đôi event; `list` chỉ có 1 logical request.

## Phủ S02

| Tầng | Oracle |
|---|---|
| Router (mới) | 1 physical attempt, 1 committed outcome, event replay không nhân đôi, 1 logical request |
| Host (đã có) | harness `restart-host`/`stale-file`: tool effect không replay, unknown operation giữ nguyên; `g04_e2e::e2e_07_crash_after_dispatch_is_reconciled_without_replay` |

## Evidence

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| `router_phase7_multiprocess` | 5/5 PASS | `logs/b06-multiprocess.log` |
| `cargo test -p wind-router` | PASS toàn bộ | `logs/b06-multiprocess.log` |
| Fault harness `router-restart` | PASS | `logs/router-restart.json` |
| `scripts/check.ps1` | PASS | `logs/check-b06.log` |

## Unknown còn lại

Host mở lại hiện resume qua idempotency key (B02); đường `RouterModelPort::attach` từ link bền vững host↔router (WA01.P1.T1/T2) chưa nối vào agent resume.

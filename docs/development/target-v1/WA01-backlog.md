# WA01 — Backlog thực thi (chốt từ WA00)

Trạng thái: **hoàn tất** (chốt kết quả 18/09/2026). Nguồn: WA00 [claim-evidence](../architecture/target-v1/claim-evidence.md), [acceptance-matrix](../architecture/target-v1/acceptance-matrix.md), [baseline](../architecture/target-v1/baseline.md), [ADR-018](../../adr/ADR-018-target-v1-baseline.md).
Revision baseline: `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9`. Không sửa evidence cũ; mỗi mục dưới đây phải để lại evidence run mới.

Bảng ưu tiên dưới đây giữ nguyên bản chốt từ WA00 (không viết lại lịch sử); kết quả thi hành nằm ở mục "Kết quả thi hành".

## Thứ tự ưu tiên

| ID | Severity | Lỗi | Owner (WA01) | Test cần đạt | Reproduction + bằng chứng |
|---|---|---|---|---|---|
| B01 | **critical** | `exec` spawn fail ngẫu nhiên `CreateProcessW ... (win32 2)` dưới tải song song; verification INCONCLUSIVE → turn Failed | WA01.P2 (process/stream) + phối hợp platform/process | `cargo test -p wind-cli --test p27_coding_ux` 10/10; `scripts/wa00-fault-harness.ps1` stress 4 worker không fail; S01/S09 vẫn pass | Stress 10× target p27: 1/10 fail; harness 4 worker × 20: 4/80 fail; signature trong `tool_operations.error_message_safe`; fixture `fixtures/p27-parallel/` (P2 run `20260917T152517Z-8bf74d5`) |
| B02 | **critical** | Sau crash, retry cùng idempotency key bị chặn bởi `RECOVERY_HOLD`; không có đường non-interactive tiếp tục logical request (F-P3-1) | WA01.P1.T3/T4 | Harness `lost-submit` PASS (retry hoàn tất đúng 1 logical request, 1 turn, không effect lần hai) | `scripts/wa00-fault-harness.ps1 -Scenario lost-submit`; DB snapshot `fixtures/lost-submit/` (turn RUNNING/RECOVERY_HOLD, request INTERRUPTED, exit 70) |
| B03 | **high** | Crash để lại turn non-terminal vĩnh viễn: session ACTIVE nhưng `nonterminal_turns=1`, không thể `session complete` (F-P2-2) | WA01.P1 (recovery transition) | Fault test crash `after_tool_effect` + reopen: turn đạt terminal trung thực (interrupted/failed) hoặc hold có đường resume rõ; `session show` nhất quán | Harness `restart-host` (P3) + P2 `fixtures/t4/recover2-session-show.json` (`nonterminal_turns=1`, `unknown_operations=1`) |
| B04 | **high** | Retry hai tầng khi router bật (gateway RetryPolicy bên trong service) — trái ADR-017 §3.5(4) | WA01.P2.T1 | Test đếm physical attempts đúng budget khi router-backed; gateway dưới router không retry; ADR-017 phase7 suite vẫn pass | Inventory P1 §4; `crates/wind-router/src/production.rs:628,660` (gateway_retry) + `router.rs` schedule_retry; ADR-018 §3.1 |
| B05 | **medium** | Provider health hai store/không một writer policy (SQLite adapters vs in-memory wind-model) | WA01.P2.T1/T2 (chốt vị trí store) | Một authority health; cooldown/half-open probe quan sát được qua một store; không hai writer | Inventory P1 §4; `adapters/providers/health_store.rs`, `wind-model/routing/health/store.rs`; ADR-018 §3.2 |
| B06 | **medium** | Thiếu test interleaving 2 process "host chết trong khi router hoàn tất logical request" (S02) | WA01.P1 (thêm fault test) | Test mới: host kill giữa chừng, router commit outcome, reopen host → cùng logical request, tool không chạy lại, outcome nhất quán | Acceptance matrix S02 (gap); ADR-017 phase7 multiprocess là mẫu harness |
| B07 | **medium** | Disk quota/space chưa có test/cơ chế (S15) — hiện UNKNOWN, không được coi là an toàn | WA10 (phối hợp WA04/WA06) | Test hết disk/quota trả lý do hữu hạn, artifact/tool không hỏng state | Claim-evidence C11; acceptance-matrix S15 |
| B08 | **low** | 2 live-provider suite NOT_RUN (thiếu credential) | WA01/WA10 khi có grant | `g03_live_smoke`, `router_live_smoke` chạy với budget/grant; ghi usage unknown nếu thiếu dữ liệu | P2 `check-p2-rerun.log` (ignored lines); ADR-018 §8 |
| B09 | **low** | `wind-router` binary chưa được chạy baseline thật (chỉ suite in-process) | WA01.P1 (một lần chạy admin/metrics vào evidence) | Router process + `/health/ready`, `/metrics`, `/v1/admin/prune` có evidence; restart sweep kiểm tra | P1 inventory §1 (không graceful shutdown); P2 baseline §6 |

## Kết quả thi hành

Chốt ngày 18/09/2026. Chín mục B01–B09 đều có evidence run riêng; B07 được kéo vào WA01 sau khi gate đóng (owner gốc WA10) vì đây là lỗ correctness cuối cùng của S15.

| ID | Kết quả | Evidence run | Ghi chú |
|---|---|---|---|
| B01 | **FIXED** | `20260917T174947Z-86aff15` | Không còn tái đăng ký AppContainer profile; p27 10/10, stress 8×15 = 0/120 fail |
| B02 | **FIXED** | `20260917T181534Z-1fbd6a6` | Resume non-interactive qua idempotency key (ADR-018 §8.1), `ClearHold` durable + idempotent |
| B03 | **FIXED** | `20260917T181954Z-d2b6764` | Startup finalize held turn trung thực; `nonterminal_turns=0`; operation giữ unknown |
| B04 | **FIXED** | `20260917T183642Z-2dd6b27` | Gateway nhúng dưới router cố định 1 attempt; physical attempts = budget router |
| B05 | **FIXED** | `20260917T184643Z-fbdb428` | Một writer health khi router-backed (ADR-018 §8.2) |
| B06 | **ADDED** | `20260917T185331Z-d571480` | `host_death_while_router_completes_keeps_one_logical_request` |
| B07 | **FIXED** | `20260917T200708Z-0382b02` | Admission floor 64 MiB (`storage.min_free_bytes`) cho artifact + output spill; lỗi đầy đĩa typed/hữu hạn; doctor thêm `disk_space`; xem claim-evidence C11, acceptance-matrix S15 |
| B08 | **PASS** | `20260917T194247Z-43a17b8` | Grant `OPENROUTER_API_KEY` + model `openrouter/stealth/union-alpha`; `g03_live_smoke` 1 request, `router_live_smoke` 8/8 task 1 attempt/task, usage 8/8 known, cost 0.0 |
| B09 | **PASS** | `20260917T185825Z-1ba0d56` | Binary thật: ready/metrics/prune + restart sweep; finding low: chưa graceful shutdown |

Run tổng hợp P5: `20260917T190252Z-c9678d2` (fault harness 19/19, workspace 1034 passed/0 failed/3 ignored, check.ps1 PASS, p27 10/10, stress 0/120).

## Ràng buộc thực hiện

- Mỗi mục là một PR một mục tiêu; behavior fix tách khỏi di chuyển file (ADR-018 §3.4).
- Mỗi PR chạy: targeted suite → `scripts/check.ps1` → acceptance matrix liên quan → fault harness; ghi evidence run mới.
- Không đóng B01–B03 bằng cách nới test hoặc bỏ qua; unknown phải giữ nguyên nhãn UNKNOWN nếu chưa xác minh.
- Không tạo retry policy thứ ba; mọi thay đổi retry forward theo ADR-017 (ADR-018 §2).

## Definition of done WA01 (theo gate kế hoạch) — kết quả

| Gate WA01 | Điều kiện | Kết quả |
|---|---|---|
| Lost-submit/host kill | B02 + B06 pass; cùng logical request, không request mới thay thế | **PASS** — harness `lost-submit` 5/5 check; B06 1 attempt/1 logical request |
| Retry owner | B04 pass; physical attempts đúng budget khi router-backed | **PASS** — B04 evidence |
| Stream replay/thiếu-lặp | S09 suite + fault test vẫn pass | **PASS** — harness `replay-stream` 3/3; suite S09 xanh |
| Stale evidence | S06 suite + harness `stale-file` pass | **PASS** — harness `stale-file` 5/5 |
| Verdict có evidence | S01/S02/S15 cases có verdict + artifact; không có "thành công" thiếu evidence | **PASS** — S01/S02 qua harness; S15 đóng bởi B07 (`20260917T200708Z-0382b02`) |
| Baseline | `scripts/check.ps1` PASS với B01 stress 10/10 | **PASS** — P5 `check-final.log`, `p27-stress-10x.log`, `p27-parallel-8x15.log` |

# WA01 — Kết quả tổng hợp (P5 đóng gate)

Run: `20260917T190252Z-c9678d2`. Revision nguồn: `c9678d2` + working tree. Baseline: `8bf74d5a`.

## Kết quả theo gate

| Gate WA01 | Điều kiện | Kết quả | Evidence |
|---|---|---|---|
| Lost-submit/host kill | B02 + B06 pass; cùng logical request, không request mới thay thế | **PASS** | `20260917T181534Z-1fbd6a6`, `20260917T185331Z-d571480` |
| Retry owner | B04 pass; physical attempts đúng budget khi router-backed | **PASS** | `20260917T183642Z-2dd6b27` |
| Stream replay/thiếu-lặp | S09 suite + fault test vẫn pass | **PASS** | `logs/fault-harness-all.json` (replay-stream 3/3) |
| Stale evidence | S06 suite + harness stale-file pass | **PASS** | `logs/fault-harness-all.json` (stale-file 5/5) |
| Verdict có evidence | S01/S02/S15 cases có verdict + artifact | **PASS_WITH_BLOCKER** | S01/S02 PASS qua fault harness; S15 = B07 UNKNOWN (WA10) |
| Baseline | `scripts/check.ps1` PASS với B01 stress 10/10 | **PASS** | `logs/check-final.log`, `logs/p27-stress-10x.log`, `logs/p27-parallel-8x15.log` |

## Backlog B01–B09

| ID | Nội dung | Trạng thái | Evidence |
|---|---|---|---|
| B01 | exec spawn flake `CreateProcessW win32 2` | FIXED | `20260917T174947Z-86aff15` |
| B02 | Lost-submit retry bị RECOVERY_HOLD | FIXED | `20260917T181534Z-1fbd6a6` |
| B03 | Turn non-terminal vĩnh viễn sau crash | FIXED | `20260917T181954Z-d2b6764` |
| B04 | Retry hai tầng khi router bật | FIXED | `20260917T183642Z-2dd6b27` |
| B05 | Provider health hai store | FIXED | `20260917T184643Z-fbdb428` |
| B06 | Thiếu fault test interleaving S02 | ADDED | `20260917T185331Z-d571480` |
| B07 | Disk quota/space (S15) | **UNKNOWN — owner WA10** | `blockers.md` |
| B08 | Live-provider suites | **BLOCKED — thiếu credential** | `logs/b08-live-provider-not-run.log`, `blockers.md` |
| B09 | Router binary baseline thật | PASS | `20260917T185825Z-1ba0d56` |

## Chạy tổng hợp

| Kiểm chứng | Kết quả | Log |
|---|---|---|
| Fault harness toàn bộ | 5/5 scenario PASS (19 check) | `logs/fault-harness-all.json` |
| p27 10× | 10/10 | `logs/p27-stress-10x.log` |
| Stress 8 worker × 15 | 0/120 fail (WA00: 4/80 fail) | `logs/p27-parallel-8x15.log` |
| `cargo test --workspace --all-features` | 1034 passed / 0 failed / 3 ignored | `logs/workspace-tests.log` |
| `scripts/check.ps1` | PASS | `logs/check-final.log` |
| Live-provider (2 suite) | NOT_RUN (ignored, thiếu key) | `logs/b08-live-provider-not-run.log` |

## Không đóng bằng cách bỏ qua

- B07 giữ nhãn **UNKNOWN**; không suy diễn "an toàn" từ việc thiếu test.
- B08 **BLOCKED**; lệnh chạy lại khi có grant nằm trong `blockers.md`.

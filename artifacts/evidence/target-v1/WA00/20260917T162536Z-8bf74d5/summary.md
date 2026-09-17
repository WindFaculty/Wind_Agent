# WA00.P4 — Evidence summary

- Run: `20260917T162536Z-8bf74d5` — revision `8bf74d5` (main, dirty docs-only).
- P4 là phase tài liệu/quyết định: không chạy test mới; mọi kết quả test tham chiếu P2/P3 đã hash.
- Kết quả: T1–T4 PASS; **WA00 kết thúc `passed`** (gate cuối: baseline runnable + inventory/ADR/backlog bàn giao được).

## Đầu ra

| Mục | File | Vai trò |
|---|---|---|
| ADR | `docs/adr/ADR-018-target-v1-baseline.md` | Owner runtime/router, source-of-truth stores, channel boundaries, compatibility, strangler; liên kết ADR-017 |
| Backlog WA01 | `docs/development/target-v1/WA01-backlog.md` | B01–B09 severity + reproduction/expected/owner/test |
| Batch WA02 + spike | `docs/architecture/target-v1/migration-map.md` §4 | B1–B4, SP-A..SP-E |
| Handoff | `docs/architecture/target-v1/baseline.md` §8 | Read-set, baseline hashes, commands, open questions |
| Kế hoạch cập nhật | `README.md`, `WA01-*`, `WA02-*`, `progress/WA00.md` | Trạng thái WA00 + đầu vào từ WA00 (không viết lại evidence cũ) |

## Gate WA00 (cuối)

| ID | Kiểm chứng | Kết quả | Bằng chứng |
|---|---|---|---|
| WA00-T01 | Tái lập baseline từ revision/config | PASS | P2 `check-p2-rerun.log` + `fixtures/t3-*` |
| WA00-T02 | Inventory so Cargo metadata/schema | PASS | P1 `logs/cargo-targets.txt`, `migration-tables.txt`, `table-writers.txt` |
| WA00-T03 | Evidence review | PASS | P3 `claim-evidence.md` (14 claim) + `suite-*.log` |
| WA00-T04 | Runner discovery | PASS | P3 `p3-executed-tests.txt` (437 test) |
| — | Live provider suites | NOT_RUN (thiếu credential, owner ghi rõ) | P2 `check-p2-rerun.log` |

## Đường đi rủi ro → đầu việc (gate P4)

| Rủi ro | Đầu việc | Tiêu chí nghiệm thu |
|---|---|---|
| Flake process spawn (F-P2-1) | B01 | p27 10/10 + harness stress không fail |
| Recovery hold chặn tiếp tục (F-P3-1) | B02 | Harness `lost-submit` PASS |
| Turn non-terminal sau crash (F-P2-2) | B03 | Fault test reopen: terminal trung thực hoặc hold có resume |
| Retry hai tầng | B04 | Physical attempts đúng budget khi router-backed |
| Health hai store | B05 | Một authority/writer; cooldown quan sát qua một store |
| Thiếu test interleaving S02 | B06 | Fault test 2 process pass |
| Disk quota UNKNOWN (S15) | B07 (WA10) | Test hết disk/quota trả lý do hữu hạn |
| Live suites NOT_RUN | B08 | Có grant + evidence |
| Router binary chưa chạy baseline | B09 | Router process + metrics + restart sweep evidence |

## Baseline khóa (handoff)

- Revision `8bf74d5a8f27dc57aa2b7ba1057a008e1f420bd9`; 3 run P1–P3 hash-verified.
- Commands tái lập + open questions: `baseline.md` §8.
- Bước tiếp theo: WA01.P1.T1 (durable host↔router link) theo backlog B02/B06.

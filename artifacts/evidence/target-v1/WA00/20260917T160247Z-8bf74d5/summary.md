# WA00.P3 — Evidence summary

- Run: `20260917T160247Z-8bf74d5` — revision `8bf74d5` (main, dirty docs-only).
- Kết quả: P3.T1–T4 **PASS với finding**; 437 test chuyên đề chạy thật (8 suite, 0 fail); fault harness 17/19 check PASS, 2 FAIL là finding sản phẩm (không phải lỗi harness).

## Đã chạy

| Suite | Kết quả | Log |
|---|---|---|
| `cargo test -p wind-router` | 105 passed / 0 failed | `logs/suite-router.log` |
| `cargo test -p wind-model` | 150 / 0 | `logs/suite-model.log` |
| `wind-adapters` tool/p21/agent_cas/session_recovery/event_sequence/verification | 38 / 0 | `logs/suite-adapters-core.log` |
| `wind-context` context_pack/evidence_foundation | 18 / 0 | `logs/suite-context.log` |
| `wind-agent` | 37 / 0 | `logs/suite-agent.log` |
| `wind-cli` g03/crash_recovery/p33/p29 | 38 / 0 | `logs/suite-cli-recovery.log` |
| `wind-runtime` g04/p19/p21/durable_runtime | 39 / 0 | `logs/suite-runtime-loop.log` |
| `wind-platform` migrations/transactions | 11 / 0 | `logs/suite-platform.log` |
| Fault harness (5 scenario) | 17/19 check PASS, exit 1 | `logs/fault-harness.log`, `fixtures/fault-harness-report.json` |

## Findings

1. **F-P3-1 (REFUTED — host-side lost-submit)**: sau crash `after_model_request`, reopen đánh dấu turn `RECOVERY_HOLD` + request `INTERRUPTED`; `wind run --session ... --idempotency-key` retry cùng key **exit 70**, không tạo model request mới. Logical request được giữ (1 turn, event `model.request.interrupted`) nhưng không có đường tiếp tục non-interactive (`wind chat` chỉ resume PAUSED; `session complete` chặn bởi non-terminal turn). DB snapshot + session show/history ở `fixtures/lost-submit/`. Owner WA01 (S01/S02).
2. **F-P2-1 mang sang**: flake `CreateProcessW win32 2` dưới tải song song (P2 evidence) — owner WA01/WA03.
3. **F-P2-2 mang sang**: crash để lại turn non-terminal (P2) — cùng gốc recovery hold với F-P3-1.

## Gate P3

| Tiêu chí | Kết quả |
|---|---|
| Mọi claim correctness trọng yếu có evidence hoặc unknown cụ thể | PASS — 14 claim: 11 CONFIRMED, 1 REFUTED, 1 REFUTED một phần, 1 UNKNOWN (disk quota) |
| Unknown không bị diễn giải thành "đã an toàn" | Tuân thủ — disk quota/UI reconnect/S02 interleaving ghi UNKNOWN + owner |
| S12/S13 ghi NOT_RUN, không ép beta | Tuân thủ |
| Test nằm trong runner thực | PASS — 437 tên test trong log; mọi target từ `cargo metadata` |
| Harness tái dùng WA01 | PASS — `scripts/wa00-fault-harness.ps1` (deterministic, tự assert, report JSON) |

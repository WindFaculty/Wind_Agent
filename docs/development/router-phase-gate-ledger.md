# Router phase-gate ledger (ADR-017, P0 → P7)

Tài liệu này là **nhật ký gate** của đợt tách router thành service riêng: mỗi
phase có task assignment, báo cáo, test đặc trưng và trạng thái gate. Mục đích:
khắc phục việc lịch sử git chỉ có một commit squashed (`3cf5d8a`) nên không thể
audit gate theo từng commit; mọi gate dưới đây đều tái lập được bằng lệnh.

Nguồn: [wind_agnet_v2.md](../../wind_agnet_v2.md),
[ADR-017](../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[phase0_baseline.md](../refactor/phase0_baseline.md).

## 1. Gate theo phase

| Phase | Task assignment | Báo cáo / artifact | Test đặc trưng | Gate |
|---|---|---|---|---|
| P0 — Baseline & hợp đồng | `.tasks/phase0_task.md` | `docs/refactor/phase0_baseline.md`, ADR-017 | `cargo test -p wind-model` (150/150 tại `c52c797`) | PASS |
| P1 — Contract & skeleton | `.tasks/phase1_task.md` | `docs/development/phase-01/p01-contract-and-service-skeleton.md` | `router_contract` (8 gốc) | PASS |
| P2 — Persistence & recovery | `.tasks/phase2_task.md` | `docs/development/phase-02/p02-persistence-and-recovery.md` | `router_persistence_and_recovery` (11) | PASS |
| P3 — Credential pool & quota | `.tasks/phase3_task.md` | `docs/development/phase-03/p03-credential-pool-and-quota.md` | `router_quota_pool` (9) | PASS |
| P4 — Wait-based dispatch | `.tasks/phase4_task.md` | `docs/development/phase-04/p04-wait-based-dispatch.md` | `router_dispatch_wait` (10) | PASS |
| P5 — Deadline & stream progress | `.tasks/phase5_task.md` | `docs/development/phase-05/p05-deadline-and-stream-progress.md` | `router_stream_timeouts` (11) | PASS |
| P6 — Wind client, CLI, diagnostics | `.tasks/phase6_task.md` | `docs/development/phase-06/p06-wind-client-cli-diagnostics.md` | `wind-cli router_cli_integration` | PASS |
| P7 — Integration & migration | `.tasks/phase7_task.md` | `docs/development/phase-07/p07-integration-and-migration.md` | 12 kịch bản (19 test) + 3 multiprocess | PASS |

**Commit triển khai:** `3cf5d8a` (P0–P7 trong một commit). Gate được thực thi
tuần tự trong quá trình triển khai; artifact của từng phase là báo cáo + test ở
bảng trên.

## 2. Hardening sau Phase 7 (đợt sửa 8 lỗ hổng)

| # | Lỗ hổng | Sửa | Bằng chứng |
|---|---|---|---|
| 1 | Live smoke/benchmark chưa có bằng chứng | Harness `router_live_smoke` + `scripts/router-live-smoke.ps1` + runbook | `evidence/router-live-smoke/20260917T093844Z/report.json` (8/8 PASS, model free) |
| 2 | Binary production chỉ có backend scripted | `production.rs`: `WIND_ROUTER_CONFIG` (providers, pool, access, profiles) | `router_production_config` (5 test) |
| 3 | Retention chưa có implementation | `retention.rs` + `prune_terminal` + prune định kỳ + admin/CLI | `router_retention` (3 test) |
| 4 | Auth fail-open khi bind non-loopback | `security.rs::validate_bind_security` (binary + `http::serve`) | unit test + `router_configuration.md` §2 |
| 5 | Mâu thuẫn slot transport khi worker treo | Worker bị bỏ rơi **giữ nguyên** transport turn + credential lease đến khi thoát | S12 (`router_phase7_integration`) |
| 6 | ADR-017 §8 stale | Cập nhật §8 theo trạng thái sau Phase 7 | ADR-017 §8 |
| 7 | Thiếu báo cáo P01/P02, không audit được gate | Hai báo cáo mới + ledger này + archive kế hoạch cũ | `docs/archive/README.md` |
| 8 | Thiếu versioning protocol + metrics | `GET /v1/meta`, header `x-wind-router-api` (426 khi lệch), `GET /metrics` | `router_contract` (2 test mới) |

Commit hardening: `654f026`.

## 3. Tái lập toàn bộ gate

```powershell
cargo test -p wind-router                 # 105 test (unit + 10 suite integration; live smoke ignored)
cargo test -p wind-cli --test router_cli_integration
cargo test -p wind-architecture-tests     # P01 guardrails
cargo clippy --workspace --all-targets -- -D warnings
```

Live smoke (không chạy trong CI):

```powershell
$env:OPENROUTER_API_KEY="…"   # model free, không dùng route paid
pwsh -File scripts/router-live-smoke.ps1
```

## 4. Ngoài phạm vi (không phải gate còn thiếu)

- Đa router instance + store dùng chung (SQLite single-writer).
- Fallback ngầm về gateway in-process (bị cấm: tách đôi quota state).
- Chấm điểm benchmark: router đúng được nghiệm thu bằng phục hồi/lỗi chính xác,
  không bằng điểm model.
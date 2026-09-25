# WA10 release evidence aggregation

Trạng thái: **draft**. Đây là dữ liệu tham chiếu cho gate phát hành; toàn bộ logic
thực thi nằm ở `evaluation/wind-evaluation/src/release/`:

- `evaluation/wind-evaluation/src/release/mod.rs` — `ScenarioId` S01–S16,
  `ScenarioStatus`, `Maturity`, `ReleaseManifest`, `aggregate_evidence`,
  `aggregate_release`, `ReleaseGateReport`.
- `evaluation/wind-evaluation/src/release/soak.rs` — `evaluate_soak`,
  `SoakReport`, `SoakSample`, `ResourceCeiling`.

Dữ liệu trong thư mục này:

- `scenarios.toml`: ánh xạ S01–S16 sang owner/gate và runner, dùng cho WA10-T06.
- `support-matrix.toml`: maturity theo capability và yêu cầu phần cứng/OS; chỉ
  `STABLE` là nhãn production (`Maturity::is_production`).

Quy tắc bất biến (được test ngay trong `evaluation/wind-evaluation/src/release/mod.rs`
và qua runner `soak_gates` → `tests/system/soak/gates.rs`):

1. `NOT_RUN`/`BLOCKED` không bao giờ counts-as-pass
   (`ScenarioStatus::counts_as_pass`); trong scope là critical unknown.
2. Capability thiếu/fail evidence bị downgrade (`Maturity::downgrade`); chạm
   `BLOCKED`/`DISABLED` thì vào `unsupported` và release notes phải nêu.
3. Release manifest chỉ hợp lệ khi revision/config/artifact digest là thật
   (`ReleaseManifest::is_complete` loại `TODO`/`PLACEHOLDER`/`sha256:` và digest
   rỗng).

Quyết định kiến trúc: `docs/adr/ADR-019-production-release-and-installer.md`;
baseline target-v1: `docs/adr/ADR-018-target-v1-baseline.md`. Runbook vận hành
nằm ở `docs/operations/installation.md`; thư mục runbook `target-v1` cũ đã bị
xoá khỏi repo, tài liệu này không link tới nó.

## Chạy test

```powershell
cargo test -p wind-evaluation --locked
cargo test -p wind-runtime --test soak_gates --locked
```

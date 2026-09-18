# WA10 release evidence aggregation (target-v1)

Trạng thái: **draft**. Đây là dữ liệu tham chiếu cho gate phát hành; logic thực thi nằm ở
`evaluation/wind-evaluation/src/release/` (`ReleaseGateReport`, `aggregate_release`,
`aggregate_evidence`, `evaluate_soak`).

- `scenarios.toml`: ánh xạ S01–S16 sang owner/gate và runner, dùng cho WA10-T06.
- `support-matrix.toml`: maturity theo capability và yêu cầu phần cứng/OS.

Quy tắc bất biến (được test trong `tests/system/soak/gates.rs`):

1. `NOT_RUN`/`BLOCKED` không bao giờ counts-as-pass; trong scope là critical unknown.
2. Capability thiếu/fail evidence bị downgrade (`Maturity::downgrade`); chạm
   `BLOCKED`/`DISABLED` thì vào `unsupported` và release notes phải nêu.
3. Release manifest chỉ hợp lệ khi revision/config/artifact digest là thật.

Runbook vận hành: `docs/operations/target-v1/`; quyết định kiến trúc: `docs/adr/ADR-019-production-release-and-installer.md`.

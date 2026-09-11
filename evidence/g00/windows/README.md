# Evidence — Windows Sandbox (G00-04)

- SP-01: `spikes/SP-01-sandbox/evidence/run.json` — canonical path/junction, ACL deny, AppContainer fs/network (6/6).
- SP-02: `spikes/SP-02-process-tree/evidence/run.json` — job object, tree terminate, timeout, no survivors (5/5).
- Báo cáo: [windows-sandbox-report.md](../../../docs/development/phase-01/g00/windows-sandbox-report.md).
- Chạy lại: `cd spikes; cargo run --offline -p sp01-sandbox --bin sp01-sandbox` (tương tự SP-02).

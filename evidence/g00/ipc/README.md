# Evidence — IPC Worker (G00-06)

- SP-05: `spikes/SP-05-ipc/evidence/run.json` — IPC-01..09 (handshake, version, noisy stdout, oversize, timeout/restart, crash/restart, env isolation, model mediation) — 9/9.
- Fixture: `fixtures/ipc/worker.py`, `fixtures/ipc/scenarios.md`.
- Báo cáo spike: [SP-05 Python IPC](../../../docs/architecture/spikes/SP-05-python-ipc.md); hợp đồng IPC: [docs/contracts/ipc-v1.md](../../../docs/contracts/ipc-v1.md).
- Chạy lại: `cd spikes; cargo run --offline -p sp05-ipc --bin sp05-ipc`.

# Evidence — Storage (G00-05)

- SP-03: `spikes/SP-03-sqlite/evidence/run.json` — transaction/crash/reopen/idempotency/sequence/sync (7/7).
- SP-04: `spikes/SP-04-artifact/evidence/run.json` — atomic write/rename/scanner/orphan (7/7).
- Báo cáo spike: [SP-03 SQLite](../../../docs/architecture/spikes/SP-03-sqlite-durability.md), [SP-04 artifact](../../../docs/architecture/spikes/SP-04-artifact-atomic-write.md); thiết kế: [docs/architecture/storage.md](../../../docs/architecture/storage.md).
- Chạy lại: `cd spikes; cargo run --offline -p sp03-sqlite --bin sp03-sqlite` (tương tự SP-04).

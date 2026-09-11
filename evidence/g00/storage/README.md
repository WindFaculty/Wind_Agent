# Evidence — Storage (G00-05)

- SP-03: `spikes/SP-03-sqlite/evidence/run.json` — transaction/crash/reopen/idempotency/sequence/sync (7/7).
- SP-04: `spikes/SP-04-artifact/evidence/run.json` — atomic write/rename/scanner/orphan (7/7).
- Báo cáo: [storage-durability-report.md](../../../docs/development/phase-01/g00/storage-durability-report.md).
- Chạy lại: `cd spikes; cargo run --offline -p sp03-sqlite --bin sp03-sqlite` (tương tự SP-04).

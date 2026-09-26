# Evidence G00 — Index

Thư mục này là index bằng chứng G00, không nhân bản file evidence gốc. Mỗi evidence gốc là JSON do test/spike tự ghi.

| Nhóm | Evidence gốc | Nội dung | Kết quả |
|---|---|---|---|
| contracts | `evidence/g00/contracts/run.json` | G00-03 T01–T06 (transition, idempotency, schema round-trip, version, error mapping, IPC malformed) | 6/6 PASS |
| windows | `spikes/SP-01-sandbox/evidence/run.json` | canonical/junction, ACL, AppContainer fs/network | 6/6 PASS |
| windows | `spikes/SP-02-process-tree/evidence/run.json` | job object, tree kill, timeout, survivors | 5/5 PASS |
| storage | `spikes/SP-03-sqlite/evidence/run.json` | commit/reopen, crash trước/sau commit, idempotency, sequence, sync profile | 7/7 PASS |
| storage | `spikes/SP-04-artifact/evidence/run.json` | atomic write, crash điểm, scanner, orphan ledger | 7/7 PASS |
| ipc | `spikes/SP-05-ipc/evidence/run.json` | handshake/version/noisy/oversize/timeout/crash/env/model mediation | 9/9 PASS |
| provider | `spikes/SP-06-provider/evidence/run.json` | catalog, text stream, tool call, reasoning, cancel, error, fixture (live) | 7/7 PASS |
| recording | `spikes/SP-07-recording/evidence/run.json` | hardware/encoder matrix; WGC + WASAPI + capture deferred | thăm dò thủ công — không phải bản chạy gate, không có trường `passed`/`checks` |

Báo cáo tổng hợp của từng nhóm nằm trong
[docs/architecture/spikes/](../../docs/architecture/spikes/) và
[docs/architecture/authority-boundaries.md](../../docs/architecture/authority-boundaries.md);
bảng invariant tương ứng: [invariant-traceability](../../docs/architecture/invariant-traceability.md).

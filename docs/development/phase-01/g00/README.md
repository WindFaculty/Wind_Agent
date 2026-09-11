# G00 — Deliverables theo g00.md

Trạng thái: **hoàn thành (READY_FOR_G01)**. Ngày: 2026-09-11. Đây là thư mục deliverable chuẩn hóa của G00 theo [g00.md](../../../g00.md); các tài liệu canonical vẫn nằm ở vị trí cũ và được liên kết ở đây, không tạo bản sao mâu thuẫn.

## 1. Bản đồ G00-01..G00-08 → artifact

| G00 ID | Deliverable g00.md | Artifact tại đây | Canonical/source |
|---|---|---|---|
| G00-01 | M1 scope, use cases, acceptance, reference env | `m1-scope.md`, `m1-use-cases.md`, `m1-acceptance-scenarios.md`, `reference-environment.md` | [mvp-acceptance](../../operations/mvp-acceptance.md), `fixtures/**` |
| G00-02 | Authority matrix + ADR + dependency rules | `authority-matrix.md` | [authority-boundaries](../../architecture/authority-boundaries.md), [docs/adr](../../adr/) (14 ADR) |
| G00-03 | State/command/event/IPC/schema contracts | [schemas/](../../../schemas/README.md), [docs/contracts/](../../contracts/) | [protocol-v1](../../architecture/protocol-v1.md), [lifecycle-contracts](../../architecture/lifecycle-contracts.md) |
| G00-04 | Windows sandbox + process control spike | `windows-sandbox-report.md` | [SP-01](../../architecture/spikes/SP-01-windows-sandbox.md), [SP-02](../../architecture/spikes/SP-02-process-tree.md) |
| G00-05 | SQLite + artifact durability spike | `storage-durability-report.md` | [SP-03](../../architecture/spikes/SP-03-sqlite-durability.md), [SP-04](../../architecture/spikes/SP-04-artifact-atomic-write.md) |
| G00-06 | Worker boundary + model mediation | `worker-boundary-report.md` | [SP-05](../../architecture/spikes/SP-05-python-ipc.md) |
| G00-07 | WGC/audio/encoder feasibility | `recording-feasibility-report.md` | [SP-07](../../architecture/spikes/SP-07-recording.md) |
| G00-08 | 100 invariant matrix | `invariant-matrix.md` | [invariant-traceability](../../architecture/invariant-traceability.md) |
| Gate | Test report + verdict | `g00-test-report.md`, `g00-final-verdict.md` | evidence JSON + review G01–G04 |

Ghi chú: G00-09 (provider baseline) và G00-10 (review/bàn giao) thuộc bộ kế hoạch nội bộ; xem [g00-delivery-report](../g00-delivery-report.md).

## 2. Ánh xạ artifact path của g00.md

| g00.md đề xuất | Vị trí thực tế | Lý do |
|---|---|---|
| `reports/g00/windows-sandbox-report.md` | `docs/development/phase-01/g00/windows-sandbox-report.md` | §15 (deliverables cuối) dùng đường dẫn này |
| `reports/g00/sqlite-durability.md`, `artifact-atomicity.md` | `storage-durability-report.md` | Gộp theo cặp SP-03/SP-04 |
| `spikes/windows-sandbox/`, `spikes/storage/`, `spikes/worker-ipc/`, `spikes/recording/` | `spikes/SP-01..SP-07/` | Đặt tên theo SP; đã có evidence JSON |
| `evidence/g00/{contracts,windows,storage,ipc,recording}/` | `evidence/g00/` (index) + `spikes/SP-*/evidence/run.json` | Không nhân bản evidence |
| `docs/adr/ADR-00x` theo chủ đề g00.md | `docs/adr/ADR-001..014` | Đã accepted; xem `authority-matrix.md` §4 để map chủ đề |
| `docs/architecture/authority-matrix.md` | `authority-matrix.md` + canonical [authority-boundaries](../../architecture/authority-boundaries.md) | Ownership matrix đã accepted; bảng g00.md §5.1 là view chuẩn hóa |
| `docs/architecture/dependency-rules.md` | [authority-boundaries](../../architecture/authority-boundaries.md) §4 + `authority-matrix.md` §3 | Một nguồn dependency rules; G01 CI enforce |

## 3. Chạy kiểm chứng

```powershell
# Contract (G00-03 T01-T06)
python -m pytest schemas/tests -q

# Spike Windows/storage/IPC
cd spikes
cargo run --offline -p sp01-sandbox --bin sp01-sandbox
cargo run --offline -p sp02-process-tree --bin sp02-process-tree
cargo run --offline -p sp03-sqlite --bin sp03-sqlite
cargo run --offline -p sp04-artifact --bin sp04-artifact
cargo run --offline -p sp05-ipc --bin sp05-ipc

# Provider live (cần OPENROUTER_API_KEY)
cargo run -p sp06-provider --bin sp06-provider
```

## 4. Kết luận

`READY_FOR_G01`. Không BLOCKER; recording capture để LIMITED (deferred G11/G12); power-loss durability là quyết định profile của G02.

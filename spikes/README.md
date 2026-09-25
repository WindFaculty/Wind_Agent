# Spikes G00

Mã kiểm chứng cho các mẫu SP-01..SP-06. Mục đích: chứng minh hoặc bác bỏ giả định
kỹ thuật trước G01. Đây KHÔNG phải code sản phẩm; không phụ thuộc nội bộ tương lai.

`spikes/` là **Cargo workspace riêng** (`spikes/Cargo.toml`, `members = ["SP-*"]`),
tách khỏi workspace chính của Wind.

## Chạy

```powershell
cd spikes
cargo build --offline
cargo run --offline -p sp01-sandbox
cargo run --offline -p sp02-process-tree
cargo run --offline -p sp03-sqlite
cargo run --offline -p sp04-artifact
cargo run --offline -p sp05-ipc
cargo run --offline -p sp06-provider
```

## Evidence

| Spike | Evidence gốc | Báo cáo |
|---|---|---|
| SP-01 sandbox | `spikes/SP-01-sandbox/evidence/run.json` | `docs/architecture/spikes/SP-01-windows-sandbox.md` |
| SP-02 process tree | `spikes/SP-02-process-tree/evidence/run.json` | `docs/architecture/spikes/SP-02-process-tree.md` |
| SP-03 SQLite durability | `spikes/SP-03-sqlite/evidence/run.json` | `docs/architecture/spikes/SP-03-sqlite-durability.md` |
| SP-04 artifact atomic write | `spikes/SP-04-artifact/evidence/run.json` | `docs/architecture/spikes/SP-04-artifact-atomic-write.md` |
| SP-05 Python IPC | `spikes/SP-05-ipc/evidence/run.json` | `docs/architecture/spikes/SP-05-python-ipc.md` |
| SP-06 provider | `spikes/SP-06-provider/evidence/run.json` | `docs/architecture/spikes/SP-06-provider.md` |
| SP-07 recording | `spikes/SP-07-recording/evidence/run.json` | `docs/architecture/spikes/SP-07-recording.md` |

SP-07 **không** nằm trong workspace spikes (`exclude = ["SP-07-recording"]`): capture
bị hoãn, chỉ còn evidence kết quả máy chuẩn. Index tổng hợp:
[evidence/g00/README.md](../evidence/g00/README.md). Evidence không chứa credential.

# Spikes G00

Mã kiểm chứng cho các mẫu SP-01..SP-06. Mục đích: chứng minh hoặc bác bỏ giả định
kỹ thuật trước G01. Đây KHÔNG phải code sản phẩm; không phụ thuộc nội bộ tương lai.

## Chạy

```powershell
cd spikes
cargo build --offline
cargo run --offline -p sp03-sqlite
cargo run --offline -p sp04-artifact
cargo run --offline -p sp02-process-tree
cargo run --offline -p sp05-ipc
cargo run --offline -p sp01-sandbox
cargo run --offline -p sp06-provider
```

Kết quả được ghi vào `docs/architecture/spikes/SP-*.md` (báo cáo) và JSON trong
`spikes/<spike>/evidence/`. Không chứa credential.

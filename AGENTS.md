# AGENTS.md

Repo này là **WindAgent** — agent runtime Rust, kiến trúc hexagonal: `core/` (kernel, protocol) ← `runtime/`, `agent/`, `services/` ← `features/`, `infrastructure/`, `apps/`.

File này là điểm vào cho Codex và các agent khác. Nó **không** lặp lại nội dung tài liệu — chỉ chỉ đường.

## Đọc gì trước

| Muốn biết | Đọc |
|---|---|
| Bản đồ capability | [docs/README.md](docs/README.md) |
| Cây thư mục | [cây_thư_mục.md](cây_thư_mục.md) |
| Nguyên tắc kiến trúc | [ARCHITECTURE.md](ARCHITECTURE.md) |
| Điều hướng tới đúng file | [docs/architecture/ai-navigation.md](docs/architecture/ai-navigation.md) |
| **Soi một capability tree** | [docs/audit/README.md](docs/audit/README.md) |

## Capability

Mỗi capability có `CAPABILITY.toml` khai `id`, `root`, `crates`, `dependencies`, `test_commands`. Có 20 manifest. Catalog sinh từ chúng:

```text
python scripts/generate-capability-catalog.py --check    # CI gate, phải xanh
```

Sửa `CAPABILITY.toml` mà không regenerate là CI đỏ. Capability có thể **lồng nhau** — `intelligence` nằm ở `features/coding`, là con của `features`. Đếm crate theo manifest mà bỏ qua capability lồng sẽ ra số thiếu.

## Build và test

```text
scripts\build.ps1                              # build
scripts\test.ps1                               # test + gate catalog
cargo test -p <crate> --locked -- --test-threads=1
```

**Luôn kèm `--test-threads=1`.** Nhiều test trong repo này đụng hệ thống (spawn tiến trình editor, registry, port). Chạy song song gây tranh và flake.

**Cạm bẫy: `-p` trần bỏ sót toàn bộ suite `system`.** Cả 30 `[[test]]` khai
tường minh trong `runtime/wind-runtime/Cargo.toml` đều mang
`required-features = ["system-gates"]` và đều trỏ `path` ra `tests/system/`.
Lệnh không có feature sẽ không dựng một binary nào trong số đó:

```text
cargo test -p wind-runtime --locked --features system-gates -- --test-threads=1
```

**Nhưng đừng kết luận ngược lại rằng lệnh trần không có test gì để chạy.**
Cây không khai `autotests = false`, nên cargo vẫn tự dò `tests/*.rs`: 18 file
tự phát hiện, **143** test, không gate. Đo trên `fd43bc0`:

```text
cargo test -p wind-runtime --locked -- --list | grep -c ": test$"   →  213
```

213 là tổng của integration tự động + unit test trong `src/`. Hệ quả thực tế:
`cargo test -p wind-runtime --locked` xanh **không phải** vì rỗng — nó im lặng
bỏ qua 30 suite `system`. Đừng đọc kết quả lệnh trần là "pass".
`scripts/test.ps1` dùng `--all-features` nên script chạy đủ.

Windows: pipe có bộ đệm 64 KiB. Tiến trình con ghi vượt ngưỡng sẽ kẹt nếu cha không đọc song song — đây là lỗi thật đã xảy ra, không phải giả định.

`os error 216` khi test spawn tiến trình là **flake build-lock** (nhiều `cargo build` song song, copy `.exe` vào temp bị chặn), không phải regression. Chạy lại 2–4 lần; nếu vẫn đỏ thì mới xem code.

## Quy ước

- Comment trong code bằng **tiếng Anh**. Tài liệu `.md` bằng **tiếng Việt**, thuật ngữ kỹ thuật giữ nguyên.
- Mọi capability core phải có `README.md` với bảng `## IF YOU NEED TO CHANGE` và một `ARCHITECTURE.md`. Có gate kiểm.
- Nguyên tắc: **trạng thái không chắc chắn thì điều tra lại, không phát lại mù**; fail-closed.
- Không đánh dấu đạt nếu chưa có evidence thật (`docs/architecture/invariant-traceability.md`).

## Trước khi kết luận điều gì đó

Mọi tuyên bố phải truy được về `file:line` **đã thực sự mở đọc**. Lần audit 2026-09-26 sai sáu tuyên bố, cả sáu do tin tóm tắt của sub-agent mà không kiểm lại. Xem [docs/audit/correction-log.md](docs/audit/correction-log.md).

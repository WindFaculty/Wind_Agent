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

**Cạm bẫy: `-p` không chạy system test.** Cả 30 `[[test]]` trong
`runtime/wind-runtime/Cargo.toml` đều mang `required-features = ["system-gates"]`,
nên `cargo test -p wind-runtime --locked` biên dịch **0** test — nó xanh ngay
lập tức vì không có gì để chạy. Muốn chạy phải thêm feature:

```text
cargo test -p wind-runtime --locked --features system-gates -- --test-threads=1
```

`scripts/test.ps1` dùng `--all-features` nên script đúng; lệnh `-p` ở trên thì
chỉ đúng với crate không có test gated.

Windows: pipe có bộ đệm 64 KiB. Tiến trình con ghi vượt ngưỡng sẽ kẹt nếu cha không đọc song song — đây là lỗi thật đã xảy ra, không phải giả định.

`os error 216` khi test spawn tiến trình là **flake build-lock** (nhiều `cargo build` song song, copy `.exe` vào temp bị chặn), không phải regression. Chạy lại 2–4 lần; nếu vẫn đỏ thì mới xem code.

## Quy ước

- Comment trong code bằng **tiếng Anh**. Tài liệu `.md` bằng **tiếng Việt**, thuật ngữ kỹ thuật giữ nguyên.
- Mọi capability core phải có `README.md` với bảng `## IF YOU NEED TO CHANGE` và một `ARCHITECTURE.md`. Có gate kiểm.
- Nguyên tắc: **trạng thái không chắc chắn thì điều tra lại, không phát lại mù**; fail-closed.
- Không đánh dấu đạt nếu chưa có evidence thật (`docs/architecture/invariant-traceability.md`).

## Trước khi kết luận điều gì đó

Mọi tuyên bố phải truy được về `file:line` **đã thực sự mở đọc**. Lần audit 2026-09-26 sai sáu tuyên bố, cả sáu do tin tóm tắt của sub-agent mà không kiểm lại. Xem [docs/audit/correction-log.md](docs/audit/correction-log.md).

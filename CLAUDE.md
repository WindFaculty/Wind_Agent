@AGENTS.md

## Môi trường cục bộ

Bun 1.4.5 và pnpm 12.26.0 nằm trong `.tools/` (bị Git bỏ qua) và đã được thêm vào User PATH trên máy dev. Nếu terminal mở từ trước khi đổi PATH hoặc máy khác chưa cấu hình, thêm cho phiên hiện tại:

```powershell
$env:Path = "$(Join-Path $PWD '.tools\node_modules\bun\bin');$(Join-Path $PWD '.tools\pnpm\node_modules\.bin');$env:Path"
```

## Lệnh thường dùng

Chạy từ thư mục gốc repo:

- `bun run bootstrap` — kiểm tra prerequisite, đồng bộ dependency từ `bun.lock` và `Cargo.lock`.
- `bun run check` — lockfile, TypeScript, oxlint, `cargo fmt --check`, Clippy `-D warnings`.
- `bun run test` — test frontend, `tests/security.test.ts`, `cargo test --workspace`.
- `bun run dev` / `bun run build` / `bun run smoke` — xem [README.html](README.html).

Tài liệu bắt đầu từ [docs/index.html](docs/index.html). Lệnh (chạy trong `tools/winddoc`):

- `pnpm install --frozen-lockfile`
- `pnpm run ci` — build package, typecheck, vitest.
- `pnpm run winddoc -- sync` — sinh lại danh mục, breadcrumb, metadata, mục lục, pager từ `docs/nav.json` (CI chạy `sync --check`).
- `pnpm run winddoc -- model export` — xuất mô hình kiến trúc (`docs/model/windagent.model.json`) sang LikeC4 vào `.winddoc/likec4/`.
- `pnpm run winddoc -- validate --format json`

## Quy ước

- Xóa tệp: liệt kê đường dẫn và xin xác nhận trước khi xóa.
- Gộp các thao tác đọc/sửa/tạo tệp độc lập vào một lượt.
- Chưa rõ yêu cầu thì hỏi lại, không tự đoán.

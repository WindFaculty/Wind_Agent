# ADR-021 — Giao diện desktop: React + TypeScript + Vite

- Trạng thái: **accepted**
- Owner: desktop/product
- Ngày: 2026-09-27
- Sửa đổi: [ADR-020](ADR-020-desktop-shell-tauri.md) §2.1, §3, §4
- Giai đoạn sử dụng: P04 (desktop coding alpha)

## 1. Vấn đề

ADR-020 chọn Tauri v2 với renderer tĩnh không bundler. Lý do ghi ở §2.1 và §3 là
renderer 1.088 dòng JS nằm ở `apps/desktop-app/ui/`, **không có `import`/`export`
nào**, 65 symbol top-level đềi là global, và `ui/index.html:216-221` nạp sáu thẻ
`<script>` theo thứ tự phụ thuộc — thứ tự đó là hợp đồng miệng, không ai kiểm.

Hai hệ quả đo được, không phải cảm nhận:

- **Không có gate nào cho JS.** `tests/architecture/file_size.rs` chỉ đếm
  `production_rs_files()` tức `.rs`; `.js` nằm ngoài đồ thị đó.
- **Ba danh sách chữ trôi nhau mà test nào cũng không bắt.** Tên lệnh Tauri: 26/30
  lệnh được gọi, 3 lệnh (`cancel_execution`, `get_task`, `run_snapshot`) không ai
  gọi, không test nào so hai chiều. Danh sách control có ba bản sao — match ở
  `apps/desktop-app/src/main.rs:288-293`, map `controls` ở `ui/app.js`, nút
  `data-control` ở `ui/index.html:160` — cộng thêm `TaskControl::ALL` ở
  `apps/desktop/src/shell.rs:31-36` là bản sao thứ tư mà **không nơi nào dùng**.

## 2. Quyết định

1. **Renderer = React 19 + TypeScript (strict) + Vite.** Không thư viện quản lý
   state; React state cộng một lớp hook mỏng.
2. **Giữ `app.withGlobalTauri: true`.** `window.__TAURI__.core.invoke` vẫn được
   inject, nên không cần package npm `@tauri-apps/api`.
3. **Type viết tay, không `ts-rs`.** Xem §4.
4. **`build.frontendDist` trỏ `dist`**, kèm `devUrl` + `beforeDevCommand` +
   `beforeBuildCommand`, và `devCsp` tách khỏi `csp` production.
5. **`npm ci` với `package-lock.json` đã commit**, Node ghim qua `.nvmrc`, theo
   [ADR-014](ADR-014-technology-and-capability-baseline.md) §5.

## 3. ADR-020 sửa ở đâu, và vì sao lập luận cũ không còn đúng

ADR-020 §3 bác bỏ "Tauri + Node/Vite" bằng hai lập luận. Cả hai cần nói thẳng là
gì:

- *"thêm toolchain ngoài workspace cho một UI tĩnh"* — **đúng về mặt hình thức
  nhưng sai về mặt nội dung**. UI không còn tĩnh, và lập luận này chính là thứ
  giữ một renderer không có type, không có module, không có gate. Toolchain ngoài
  workspace không phải lý do để giữ trạng thái đó; nó là cái giá của việc đổi.
- *"vi phạm yêu cầu build tái lập `cargo --locked`"* — **đúng khi còn bundler tự
  sinh**. Với `package-lock.json` đã commit và `npm ci`, cây phụ thuộc frontend
  được khoá chặt không kém gì `Cargo.lock`.

Điều kiện tái lập cần nói rõ hơn trước, vì nó **không còn là `cargo build` một
mình**:

- `generate_context!` giải `frontendDist` lúc biên dịch và `panic!` nếu thư mục
  không tồn tại (`tauri-codegen` `context.rs`). Vì `wind-desktop-app` là workspace
  member, mọi job `cargo build/test --workspace` đều đi qua đây. `build.rs` vì
  vậy tạo thư mục `dist` cùng một `index.html` placeholder **khi thiếu** — để
  `cargo build` vẫn chạy được trên máy không có Node, và để chỗ thiếu frontend
  lộ ra thành cửa sổ trắng chứ không phải panic khó đọc.
  **Lưu ý:** placeholder này chỉ hữu ích ở nhánh *có* nhúng. Với `devUrl` đã bật,
  nhánh mặc định là nhúng rỗng — xem §5.1.
- `beforeDevCommand` / `beforeBuildCommand` **không** được `generate_context!`
  đọc — codegen hardcode chúng thành `None`; chỉ CLI `tauri` ngoài mới tôn trọng.
  Nên `run.ps1` và `scripts/build.ps1`, vốn gọi thẳng `cargo build`, phải chạy
  `npm run build` trước.

ADR-020 §4 viết *"không có hot-reload frontend trong dev"*. Điều đó giờ sai, và nó
**từng gánh một quyết định test**: `docs/desktop-ui-plan.md:107-108` chọn "test rẻ,
không dựng Playwright" chính vì lập luận "UI là asset tĩnh, hot reload không tồn
tại". Với dev server, lựa chọn đó phải được xem lại — hiện dùng Vitest +
Testing Library, chưa dựng Playwright.

## 4. Vì sao không `ts-rs`

Chi phí thật lớn hơn nhiều so với giá trị thu được:

- Cả 30 lệnh đều trả `serde_json::Value`, nên derive ra `any` trừ khi viết lại
  **toàn bộ 30 chữ ký** trong `apps/desktop-app/src/main.rs`.
- Năm lệnh dựng payload bằng `json!` — không derive macro nào nhìn thấy bên
  trong. `app_status` (`main.rs:44-56`) là payload được đọc nhiều nhất:
  `ui/render.js:3-11` đọc 8/12 key và điều khiển toàn bộ header.
- Struct nằm ở **ba crate**, một trong đó là `wind-runtime` — kéo theo một
  proc-macro vào crate nhúng trong host, CLI và agent. `Cargo.lock` đổi nghĩa là
  11 job chạy `--locked` phải regen, cộng `ci-dependency` và `ci-architecture`.
- Bốn field vẫn `any` vĩnh viễn (`apps/desktop-app/src/core/views.rs:167-168,
  181-182`).

Loại lỗi mà `ts-rs` sinh ra để chống **đã hiện ra ngay** dưới dạng fallback:
`ui/app.js:203`, `ui/app.js:206`, `ui/commands.js:196`, `ui/panels.js:119-120`,
`ui/panels.js:172-177`. `src/bindings.ts` viết tay bắt được phần lớn giá trị với
diff nằm gọn trong renderer — thứ thực sự cần review.

`ts-rs` + viết lại `main.rs` là một ADR riêng, không phải kèm theo.

## 5. Dev server không phải là gì

Để không ai hiểu nhầm:

- **Không** phải nhánh renderer thứ hai. `devUrl` làm asset nhúng rỗng và **không**
  bơm nonce/hash vào CSP — lúc compile, Tauri duyệt asset để bơm CSP
  (`tauri-utils` `config.rs`). Dev và production là hai code path khác nhau về cấu
  trúc: xanh ở cái này không nói được gì về cái kia.
- **Không** phải bề mặt lệnh thứ hai — cùng 30 `#[tauri::command]`.
- **Không** phải cách chạy app không cần binary đóng gói.
- `tauri dev` phục vụ từ `http://localhost:5173`, posture yếu hơn custom protocol
  của bản đóng gói. Chấp nhận được cho dev cục bộ, không dùng để kết luận về bản
  ship.

Vì vậy CI có bước dựng shell và **kiểm tra binary thật**, chứ không dừng ở `vite
build` xanh: `cargo build --release -p wind-desktop-app --features custom-protocol`,
rồi đọc `dist/index.html` lấy tên asset có hash và kiểm tra chuỗi đó có nằm trong
`.exe` hay không. `vite build` xanh **không** chứng minh app có nhúng asset, có bơm
CSP, hay có cửa sổ load được.

### 5.1 `custom-protocol` — cửa sổ trắng mà mọi test vẫn xanh

Đo được 2026-09-27, và nó đáng vào ADR vì bản thân nó là một cái bẫy:

`tauri::generate_context!` quyết định có nhúng `frontendDist` không bằng
`dev: cfg!(not(feature = "custom-protocol"))` (`tauri-macros` `context.rs:155`), rồi
`tauri-codegen` `context.rs:177-180` rẽ nhánh:

```rust
} else if dev && config.build.dev_url.is_some() {
    let assets = EmbeddedAssets::default();   // rỗng
```

Hệ quả: **có `devUrl` thì `cargo build` thuần cho ra binary không nhúng gì cả** —
không phải nhúng `dist` cũ, mà rỗng hoàn toàn. Thư mục `dist` không bao giờ được đọc,
nên nội dung nó có đúng đến đâu cũng vô nghĩa. Đo trên máy:

| Lệnh | `index-CN7ymNWC` trong `.exe` |
|---|---|
| `cargo build --release -p wind-desktop-app` | **0 hit** |
| `cargo build --release -p wind-desktop-app --features custom-protocol` | 1 hit |

Trước ADR-021 điều này không nổi lên vì `tauri.conf.json` chưa có `devUrl`: nhánh
`dev && dev_url.is_some()` không khớp, nên codegen rơi xuống nhánh `frontendDist` và
nhúng bình thường. Việc thêm `devUrl` đã âm thầm làm hỏng đường build của repo.

`cargo tauri build` không dính vì CLI tự bật feature đó
(`tauri-cli` `interface/rust.rs:485`: `features.push("tauri/custom-protocol")`).
Script của repo gọi `cargo` thẳng nên không được nhận miễn phí. Vì vậy:

- `wind-desktop-app` khai feature `custom-protocol = ["tauri/custom-protocol"]`,
  đúng convention của Tauri. `tauri dev` tự lọc bỏ feature này
  (`interface/rust.rs:436-448` — nó loại mọi feature kéo theo `tauri/custom-protocol`),
  nên khai trong manifest là an toàn.
- `scripts/build.ps1` và `run.ps1` truyền `--features custom-protocol` khi build
  app. `build.ps1` build app **sau cùng**, vì đổi feature là rebuild — build workspace
  sau đó sẽ ghi đè đúng binary tốt bằng binary rỗng.
- Không thể đặt feature đó lên cả `--workspace`: 36 member còn lại không phụ thuộc
  `tauri`.

Hệ quả này cũng sửa một tuyên bố trong kế hoạch gốc: bước `cargo tauri build
--no-bundle` trong CI **không còn cần**, vì `cargo build` + `--features
custom-protocol` cho ra cùng một binary có nhúng asset, và đỡ phải cài `cargo-tauri`
(nguồn cargo, ~6–10 phút compile) trên mỗi lần chạy. Đổi lại, CI vẫn **không** build
NSIS bundle — phần đó thuộc P14B, xem `docs/desktop-ui-plan.md`.

### 5.2 Assertion phải bám đường dẫn, không bám nội dung

Tauri lưu asset **nén brotli** trong binary. Đo: `id="root"` → 0 hit, chuỗi nằm
trong JS (`windagent.active-run.v1`) → 0 hit; chỉ *đường dẫn* asset còn dạng chữ
rõ. Nên gate CI so tên file có hash content (`assets/index-CN7ymNWC.js`) lấy từ
`dist/index.html` — vừa gắn binary với đúng bản build này, vừa miễn nhiễm với việc
nén.

## 6. Hệ quả

- Script mới `scripts/build-frontend.ps1` chạy `npm ci` (khi thiếu `node_modules`)
  rồi `npm run build`. `scripts/build.ps1` gọi nó ở chế độ `-Optional` vì phần còn
  lại của workspace không cần Node; `run.ps1 -Target app` gọi ở chế độ bắt buộc,
  vì người dùng sắp nhìn vào cửa sổ đó. Thiếu Node thì build vẫn chạy được nhờ
  placeholder của `build.rs` — nhưng placeholder **chỉ có tác dụng ở nhánh có
  nhúng**, xem §5.1.
- `docs/operations/development-setup.md` cần ghi thêm Node vào prerequisites.
- `devCsp` phải khác `csp` production. Rẻ nhất để làm dev chạy là nới chính sách
  **production** — và điều đó lọt qua assertion "CSP khác `null`". Test
  `tauri_config_keeps_the_ui_frontend_and_a_real_csp` vì vậy phải chặn cả hai
  chiều: `unsafe-eval` và `localhost:5173` **không** được xuất hiện trong `csp`.
- `withGlobalTauri: true` cho renderer toàn bộ API không khoá phạm vi từng API.
  Đây là rủi ro **đã có sẵn, việc đổi bundler không xoá nó** — ghi nhận là chấp
  nhận, không phải việc mới do ADR này tạo ra.
- `node_modules/`, `apps/desktop-app/dist/`, `*.tsbuildinfo` vào `.gitignore`.
  Các quy tắc sẵn có đều neo repo root nên không phủ `apps/desktop-app/dist`.
- Không `dangerouslySetInnerHTML` khi port. `ui/render.js:78-84, 87-98, 106-111`,
  `ui/commands.js:199-201`, `ui/panels.js:177, 215` dựng chuỗi HTML; chúng an toàn
  hôm nay nhờ CSP + nonce của Tauri. Port máy móc sang `innerHTML` là **lùi**.
  `escapeHtml` (`ui/core.js:88-95`) bị xoá, không được port.

## 7. Invariants liên quan

1, 2, 8 (authority), 20–23 (IPC/process), 33 (secret), 86–87 (canonical schema) —
như ADR-020.

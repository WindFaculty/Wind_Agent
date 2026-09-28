# Desktop renderer: cái nào thật sự ship, cái nào là code chết

- Ngày xác minh: 2026-09-28
- Phạm vi: `apps/desktop` và `apps/desktop-app`
- Mục đích: chặn ảo giác "đọc `apps/desktop/src/features/…` thấy một panel, tưởng
  desktop có panel đó"

Tài liệu này trả lời một câu hỏi duy nhất: **trong hai thư mục `apps/desktop` và
`apps/desktop-app`, cái nào là renderer mà người dùng thật sự thấy?** Mọi tuyên bố
dưới đây kèm `path:line`; lệnh dùng để lấy bằng chứng nằm ở mục [Bằng chứng](#bằng-chứng).

## 1. Kết luận

| | `apps/desktop` (`wind-desktop`) | `apps/desktop-app` (`wind-desktop-app`) |
|---|---|---|
| Vai trò | crate thư viện + 1 CLI (`wind-desktop`), **không phải renderer** | binary Tauri v2 — **renderer thật sự ship** |
| Công nghệ giao diện | không có: chỉ có struct Rust | React 19 + TypeScript + Vite |
| Được đóng gói | không | có (`nsis`) |
| Có panel skills/memory/beta | có *struct*, không có *màn hình* | không hề có |

**`apps/desktop/src/features/` không phải UI.** Nó là các struct view không có
producer: không có dữ liệu nào đổ vào, không có màn hình nào đọc ra, và renderer
thật không hề tham chiếu tới.

## 2. Bằng chứng cho "desktop-app mới là cái ship"

1. **Pipeline build chỉ chạy cho `desktop-app`.** `scripts/build.ps1:43` gọi
   `build-frontend.ps1` (chạy `npm`), rồi `scripts/build.ps1:65` build
   `-p wind-desktop-app --features custom-protocol`. Không có lệnh npm nào trong
   repo trỏ vào `apps/desktop`.
2. **Tauri nạp `dist`, không phải code Rust.** `apps/desktop-app/tauri.conf.json:8-10`
   đặt `beforeBuildCommand: npm run build`, `devUrl`, `frontendDist: "dist"`.
   `apps/desktop-app/package.json` khai `react 19.3.0` + `vite 8.3.1`.
3. **CI chứng minh binary có nhúng renderer.** `.github/workflows/ci.yml:472`
   build `-p wind-desktop-app --features custom-protocol`; `ci.yml:481-497` đọc
   `apps\desktop-app\dist\index.html`, lấy tên file hash `/assets/index-*.js`, rồi
   đọc **bytes của `target\release\wind-desktop-app.exe`** và assert chuỗi đó có
   trong đó. Đây là bằng chứng mạnh nhất: renderer đi kèm binary.
4. **Packaging chỉ gom `desktop-app`.** `scripts/package-desktop.ps1` copy
   `wind-host` + `wind-router` làm sidecar rồi chạy
   `cargo tauri build --bundles nsis` trong `apps/desktop-app`. `wind-desktop` không
   nằm trong danh sách này.
5. **Binary `wind-desktop` là CLI.** `apps/desktop/src/main.rs:1-12` tự mô tả:
   `--probe` in onboarding view, chế độ mặc định nối host qua named pipe rồi in
   health + task list rồi thoát. Nó in text ra stdout, không vẽ cửa sổ.

## 3. Bằng chứng cho "`features/` là code chết"

`apps/desktop/src/features/` có bốn module: `skills`, `memory`, `recording`,
`beta_lab`. Cả bốn đều là struct view thuần, không có I/O.

Với `skills` và `memory`, chính file trong crate đã ghi rõ tình trạng — xem
`apps/desktop/src/features/skills/mod.rs:8-25` và
`apps/desktop/src/features/memory/mod.rs:9-18`. Với `beta_lab`, cùng kết luận
được xác minh lại và ghi vào `apps/desktop/src/features/beta_lab/mod.rs`.

Bằng chứng chung cho cả bốn:

- `ControlPlaneClient` (`apps/desktop/src/plane.rs:15-102`) khai **16 method** và
  không method nào về skill, lesson, candidate, release hay baseline. Không có
  wire shape để decode.
- Grep `SkillsView|MemoryView|BetaLabView|RecordingView|…` ngoài chính file định
  nghĩa chỉ ra **re-export** ở `apps/desktop/src/features/mod.rs:11-19` và
  `apps/desktop/src/lib.rs:33-38`. Không có production code nào construct chúng.
- `wind-desktop` **không phụ thuộc** `wind-memory`, `wind-skills`, `wind-evaluation`
  hay `wind-supervisor` (`apps/desktop/Cargo.toml:18-22`). Nên kể cả khi có
  control method, phía sau cũng chưa có gì.

Điểm cuối cùng đáng nhấn mạnh vì dễ hiểu ngược: **crate không cấm thêm view mới**.
Một struct view + test của nó là code chạy được và xanh. Nó chỉ trở thành ảo giác
khi tài liệu hoặc tên hàm gọi nó là "panel" hay "trang".

## 4. Renderer thật không có gì ở đây

Bề mặt command mà renderer thật dùng là `RENDERER_COMMANDS` ở
`apps/desktop-app/src/commands.ts:18-45` — 27 tên, từ `app_status` tới
`diagnostic_export`. Không tên nào là skills, memory, beta hay promotion. Danh
sách này bị test so hai chiều với `generate_handler!` ở
`apps/desktop-app/src/main.rs` (`tests/ui_contract.rs`), nên nó không trôi.

Renderer thật có 5 panel: `SetupPanel`, `MissionPanel`, `RunPanel`, `TasksPanel`,
`SettingsPanel` (`apps/desktop-app/src/panels/`). Đó là toàn bộ.

## 5. `apps/desktop` còn dùng để làm gì

Nó không chết. `apps/desktop-app` phụ thuộc nó
(`apps/desktop-app/Cargo.toml:15`, `wind-desktop.workspace = true`) và dùng những
phần **không phải feature**: `DeliverableView`, `DependencyReport`,
`IntegrationStatus`, `MissionDraft`, `PrivacyMode`, `RunTracker`, `TaskControl`,
`RecordingProfileChoice`. Xem `apps/desktop-app/src/core.rs:23-28`.

Nói cách khác: `wind-desktop` là **thư viện view model + CLI**, và phần view model
đó được dùng thật. Chỉ có thư mục `features/` là phần chưa ai dùng.

## 6. Câu hỏi kiểm tra nhanh

Khi gặp một struct trong `apps/desktop/src/features/`, hỏi:

1. Ai construct nó ngoài test? → grep toàn repo, kỳ vọng 0 hit ngoài re-export.
2. Control method nào trả dữ liệu cho nó? → `apps/desktop/src/plane.rs:15-102`.
3. Renderer thật có gọi tới không? → `apps/desktop-app/src/commands.ts:18-45`.

Ba câu đều trả lời "không" thì đó là hợp đồng, không phải tính năng. Nói vậy với
người đọc, đừng xoá struct: xoá đi là mất hình dạng mà một control method tương
lai sẽ điền vào.

## Bằng chứng

Các lệnh đã chạy (cwd = `D:\code_ca_nhan\WindAgent`), tất cả chỉ đọc:

```text
grep -n "memory_entries\|evidence_links\|skill_versions\|skill_installations\|schema_versions" ARCHITECTURE.md
grep -rn "memory_entries\|evidence_links\|skill_versions\|skill_installations" --include=*.rs --include=*.sql --include=*.toml .
grep -rhoi "CREATE TABLE[^(]*" migrations/sqlite/ | sed 's/...//' | tr -d ' ' | sort -u      # 36 tên
grep -rn "BetaLabView\|CandidateSummaryView\|AcceptanceIntent\|BetaAction" --include=*.rs . | grep -v "^./target" | grep -v "features/beta_lab/mod.rs"
sed -n '15,102p' apps/desktop/src/plane.rs | grep -c "^    fn "                            # 16
sed -n '430,500p' .github/workflows/ci.yml
sed -n '40,70p'  scripts/build.ps1
cat scripts/package-desktop.ps1
ls apps/desktop-app/ui                                                                  # không tồn tại
ls apps/desktop-app/src/panels
grep -n "RENDERER_COMMANDS" -A 30 apps/desktop-app/src/commands.ts
```

## Liên quan

- [desktop-runtime.md](desktop-runtime.md) — ranh giới sản phẩm desktop
- [beta-trust-boundaries.md](beta-trust-boundaries.md) — Beta zone và promotion authority
- [../adr/ADR-021-desktop-ui-react-vite.md](../adr/ADR-021-desktop-ui-react-vite.md) —
  quyết định chuyển renderer sang React + Vite
- [../desktop-ui-plan.md](../desktop-ui-plan.md) — kế hoạch 5 trang; mục "Không phải
  trang" liệt kê đúng bốn module `features/` nêu ở đây

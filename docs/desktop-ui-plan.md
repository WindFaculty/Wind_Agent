# Kế hoạch xây dựng giao diện desktop — WindAgent

- Ngày: 2026-09-26
- Phạm vi: `apps/desktop-app/src` — renderer (TS/TSX, xem ADR-021) + Tauri commands (`main.rs`). ~~`apps/desktop-app/ui`~~ đã bị xoá.
- Không đổi: `apps/desktop` (view model), `runtime/wind-runtime/src/control` (control API)
- Cổng chặn: `P04-A01..A06` trong `tests/system/p04_desktop_alpha.rs`
- Ràng buộc: ADR-020 §2 — renderer chỉ gọi Tauri command, không viết lại logic trình bày

> **Cần đọc cùng [ADR-021](adr/ADR-021-desktop-ui-react-vite.md) (2026-09-27).** Tài liệu
> này chốt stack cũ — renderer tĩnh trong `ui/`, không bundler. ADR-021 đã thay nó
> bằng React + TypeScript + Vite, nên các mục dưới đây còn đúng về **nghiệp vụ**
> (số trang, nhóm control method, poll engine, rủi ro) nhưng **lệch về công cụ**:
> đường dẫn `ui/*.js`, kết luận "không có bundler", và lựa chọn test dựa trên
> giả định UI là asset tĩnh. Hai tuyên bố đã sai sẵn trước khi ADR-021 ra đời được
> đánh dấu tại chỗ.

---

## 1. Số trang: 5

Số trang suy ra từ **26 control method** (`core/protocol/wind-protocol/src/control.rs:40-67`) — đây là nguồn dữ liệu duy
nhất của desktop. Mỗi trang = một nhóm method có lifecycle riêng.

| # | Trang | Control method | View model Rust | Command hiện có |
|---|---|---|---|---|
| 1 | Setup / Onboarding | `credential_put/status/delete` + dep probe | `onboarding.rs` `OnboardingView` | `onboarding`, `set_workspace`, `set_model`, `set_budget`, `save_credential` |
| 2 | Missions | `mission_submit`, `task_create/execute`, `execution_get/cancel` | `mission.rs` `MissionDraft` | `accept_mission`, `poll_operation`, `cancel_operation` |
| 3 | Tasks + Approvals | `task_list`, `grants_get` | `shell.rs`, `runs.rs` | `list_tasks` |
| 4 | Run detail | `task_get/snapshot/subscribe`, `task_start/pause/resume/complete/cancel`, `emergency_stop` | `runs.rs` `RunView`, `deliverable.rs`, `delegation.rs`, `reconnect.rs` | `open_run`, `poll_run`, `apply_control` |
| 5 | Settings | `settings_get`, `integration_status` | `settings.rs` `SettingsModel`, `integrations.rs` | `settings_snapshot`, `diagnostic_export` |

**Không phải trang** (không có control method → không có producer, chỉ là code chết):

| Mục | Lý do |
|---|---|
| `features/skills`, `features/memory`, `features/recording`, `features/beta_lab` | 16 type + 4 state machine đã viết và test, nhưng **không có producer nào dựng chúng** — không có control method nào về skill/lesson/candidate (`apps/desktop/src/plane.rs:15-102`, 16 method), và `apps/desktop` không phụ thuộc `wind-memory`/`wind-skills`/`wind-evaluation`/`wind-supervisor` (`apps/desktop/Cargo.toml:18-22`). `unavailable()` là UI trung thống, không phải trang. Chi tiết: [architecture/desktop-renderers.md](architecture/desktop-renderers.md) |
| Usage / cost | `settings.budget_usd` là input, không có method đọc spend |
| Artifacts / backup / restore | CLI-only (`apps/cli/src/commands/artifact.rs`, `backup.rs`) |
| Router admin | CLI-only (`router.rs`), và `AppCore` đã tự lo |
| Browser / Recording Mode / Course / Film / Scheduler / Unity | P05–P14B |

---

## 2. Phase 0 — Nền (chặn mọi trang)

Làm hết Phase 0 trước khi viết trang mới. Hiện tại mọi trang đang nói dối ở ít nhất một chỗ, nên thêm trang
lên trên nền này chỉ nhân số chỗ nói dối.

### 0.1 Tách `core.rs` — bắt buộc, gate sẽ đỏ

`apps/desktop-app/src/core.rs` = **983 LOC**. `tests/architecture/file_size.rs:62-67` fail mọi file
> 1000 LOC chưa ghi trong `architecture-debt.toml`. Thêm command đầu tiên là đỏ.

Chia theo đường cắt đã verify trong file:

| File mới | Chuyển sang (core.rs hiện tại) | Ước lượng |
|---|---|---|
| giữ `core.rs` | `AppError` (46), `DesktopSettings` (72), `HostStatus` (100), `RouterStatus` (111), `CredentialStatus` (120), `open`/`open_with_pipe` (236/243), `channel`→`next_key` (276→374), `config_revision` (779) | ~400 |
| `core/onboarding.rs` | `probe_dependencies` (381), `credential_status` (387), `configure_credential` (422), `write_provider_profile` (441), `onboarding` (489) | ~250 |
| `core/mission.rs` | `accept_mission` (542), `accept_mission_with_requirements` (553), `operation_view` (597), `poll_operation` (649), `cancel_operation` (661), `operation_for_task` (673) | ~200 |
| `core/runs.rs` | `list_tasks` (677), `open_run` (688), `poll_run` (700), `apply_control` (745), `emergency_stop` (765) | ~180 |
| `core/diagnostics.rs` (thay `settings_diagnostics.rs`) | `settings_snapshot` (803), `diagnostic_export` (848) | ~150 |

`production_rs_files()` thu `*/src/**/*.rs` nên file mới tự động được gate. **Không thêm entry debt** — debt
chỉ dành cho file đã vượt ngưỡng.

### 0.2 Dừng copy logic — 2 code path cho 1 semantics

`AppCore` không dùng `DesktopShell` (`shell.rs:91`) mà tự cài lại 4 thứ:

| AppCore tự làm | DesktopShell đã có |
|---|---|
| `RunPoll` (`core.rs:173`) — drop `worker_delegation`, `tool_usage`, `tool_history` | `RunView` (`runs.rs:34`) |
| `DesktopSettings` (`core.rs:72`) — không có `privacy_mode` | `SettingsModel` (`settings.rs:29`) |
| resync thủ công (`core.rs:700-742`) — gộp 3 nhánh thành 1 bool | `Reconnector` (`reconnect.rs:76`) |
| validate settings thủ công (`core.rs:313-353`) | `SettingsModel::validate()` (`settings.rs:57`) |

Quyết định: `AppCore` bọc `DesktopShell` thay vì sửa tay từng chỗ. `shell.rs` đã có test
(`tests/system/wp04_desktop_app.rs`), giữ nó là bớt viết hơn. Lưu ý `AppCore` có phần không có trong
shell (`write_provider_profile`, `open_with_pipe`) — giữ nguyên, chỉ đổi phần trùng.

Hệ quả: `core.rs` bỏ được `RunPoll`, `DesktopSettings` và ~60 dòng copy → 0.2 giải quyết luôn một phần
gate file-size.

### 0.3 Thay poll engine

`app.js:342-364`: một `setInterval` 1500 ms gọi `poll_operation` rồi `poll_run` tuần tự. Vấn đề:

| Lỗi | Chỗ |
|---|---|
| `state.openTaskId` không bao giờ clear → poll mãi, kể cả run đã `COMPLETED` | `app.js:15` |
| `settings_snapshot` gọi đúng 1 lần lúc init → Settings stale vĩnh viễn | `app.js:505` |
| host chết lúc idle thì header dot không bao giờ đổi — chỉ lấy health qua `poll_run` | `core/host.rs:52` không có command |
| không backoff; `poll_run` timeout 3 s (`core.rs:42`) làm trễ tick | `app.js:349` |
| lỗi chỉ `console.error` — user không thấy | `app.js:349,356` |

Thay bằng: một loop duy nhất, tick theo trang đang mở, backoff khi lỗi, lỗi render ra UI. Không thêm thư viện.

### 0.4 Test net cho UI

~~Hiện **0 test đọc `ui/`**~~ — **đã sai từ trước khi ADR-021 ra đời.** `tests/ui_contract.rs`
(thêm ở `df2958a`) đọc `ui/index.html` và toàn bộ `ui/*.js` rồi assert id và
`data-control` khớp; nó xanh. Phần còn đúng: **không** có test nào chạy renderer, nên đổi
tên element vẫn không bị bắt nếu `ui_contract.rs` không đọc tới chỗ đó.

Rẻ nhất đủ dùng: 1 test Rust trong `apps/desktop-app/tests/` assert mọi id mà `app.js` gọi tồn tại
trong `index.html`. ~40 dòng, chặn hồi quy sai id. ~~Không dựng Playwright/WebDriver — ADR-020 §4 nói
UI là asset tĩnh, sửa phải build lại, hot reload không tồn tại.~~

> **Lập luận này đã mất tiền đề, và ADR-020 §4 ghi rõ là vì sao.** Có dev server
> (Vite) thì "UI là asset tĩnh" không còn đúng, nên quyết định "không dựng
> Playwright" phải được xem lại chứ không phải coi là đã chốt. ADR-021 giữ lựa chọn
> rẻ — Vitest + Testing Library — nhưng ghi rõ đó là lựa chọn lại, không phải kế
> thừa lập luận cũ. ~~`ui_contract.rs` sẽ bị thay bằng exhaustiveness typing khi
> cây `ui/` bị xoá; xem ADR-021 §6.~~ **Đã xong:** hai test parse `ui/index.html` bị
> xoá, và chỗ chúng chốt trước đây giờ do kiểu bắt — `Record<TabName, ...>` ở
> `src/App.tsx` cho tab, `Record<RowControl, ...>` ở `src/panels/RunPanel.tsx` cho
> control. `ui_contract.rs` giữ lại phần *còn thật sự hở*: bề mặt command, vì tên
> command và tên key argument chỉ là chuỗi trên wire, không kiểu nào nối được chúng
> với `main.rs`.

### 0.5 CSP

~~`tauri.conf.json:22` đang `"csp": null`.~~ — **đã sai sẵn.** Ở commit trước đó
`tauri.conf.json:22` đã là chính sách thật:
`default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost`.
P0 của audit này đã được đóng bằng commit khác, không phải bằng mục này.

> **Còn việc thật, và ADR-021 mở rộng nó:** có `devUrl` thì cần `devCsp` riêng.
> Nới chính sách **production** để cho dev chạy là cách rẻ nhất và lọt qua mọi
> assertion "CSP khác null". `ci-desktop-ui`/`ui_contract.rs` nay chặn cả hai
> chiều — `unsafe-eval` và `localhost:5173` chỉ được xuất hiện dưới `devCsp`.

### 0.6 `escapeHtml` thiếu escape dấu nháy

~~`app.js:146-151` chỉ escape `& < >`. Hiện chưa lộ vì không có giá trị nào rơi vào attribute, nhưng 5 trang
mới chắc chắn sẽ có (`title=`, `data-=`). Sửa **trước** khi viết trang mới, không phải sau.~~

> **Hết hiệu lực, theo cách khác với hai mục trên: đây không phải tuyên bố sai, mà là
> một vấn đề đã bị xoá cùng với thứ gây ra nó.** `escapeHtml` tồn tại để dựng chuỗi
> HTML; React nội suy vào text node và không bao giờ parse, nên không còn gì để escape.
> ADR-021 §6 cấm rõ `dangerouslySetInnerHTML` khi port và ghi `escapeHtml` là **xoá,
> không được port**. Lỗi "thiếu escape dấu nháy" vì vậy không thể tái diễn: muốn lỗi
> này phải cố tình quay lại `innerHTML`.

---

## 3. Phase 1 — 5 trang

Thứ tự: 3 → 4 → 1 → 2 → 5. Lý do: trang 3+4 là nơi P04 gate đo, làm trước để có feedback sớm; trang 1
cần `readiness` từ trang 5; trang 2 đơn giản nhất.

### Trang 3 — Tasks + Approvals

Command có: `list_tasks`.
Command cần thêm: `grants` (`shell.rs:258` đã có call, `app.js` không render — `core.rs:197` đã trả về
nhưng `app.js:319-332` bỏ qua).

**Chặn:** `ControlPlaneClient` (`plane.rs:15-102`) **không có method decide**. `grants_get` chỉ đọc.
Nên "Approve / Deny" **không phải việc UI** — cần thêm `GrantDecision` vào control protocol trước.
Không được vẽ nút approve rồi gửi `grants_get`.

Gate A02/A05 không cần approve, nên P04 vẫn pass được. Ghi nhận là debt, đưa vào Phase 4.

### Trang 4 — Run detail

Command có: `open_run`, `poll_run`, `apply_control`.
Command cần thêm (client đã có, chưa có command):

| Command | Client | Vì sao |
|---|---|---|
| `get_task` | `client.rs:225` | refresh 1 run không cần mở lại từ list |
| `complete_task` | `client.rs:344` | `TaskControl` thiếu `Complete`; CLI có, desktop không |
| `cancel_execution` | `client.rs:268` | cancel ở **turn** granularity, không phải task |
| `run_snapshot` | `client.rs:375` | A04 cần resnapshot tường minh |

Sửa cần thiết:

- dùng `RunView` (`runs.rs:34`) thay `RunPoll` — trả về `worker_delegation` + `tool_usage` +
  `tool_history` thay vì drop. `app.js:184-216` hiện dựng tree giả từ `turn_rows`/`agent_rows`.
- **Tách `emergency_stop` khỏi `apply_control`.** `main.rs:199-211` bắt buộc `task_id`, còn
  `AppCore::emergency_stop` (`core.rs:765`) thì không. `app.js:464` `return` sớm khi chưa mở run →
  **không có run nào mở thì không stop được**, đúng lúc cần nhất.
- hiện `tool_history` trong `DeliverableView` tới nơi nhưng `app.js:132-144` không render.

### Trang 1 — Setup / Onboarding

Command có: `onboarding`, `set_workspace`, `set_model`, `set_budget`, `save_credential`,
`write_provider_profile`.
Command cần thêm:

| Command | Nguồn | Vì sao |
|---|---|---|
| `set_recording_profile` | `core.rs:350` đã có fn, chưa có command | giá trị hiện read-only trong Settings |
| `probe_dependencies` | `core.rs:381` | mới cài git/rust phải probe lại được, không phải restart |
| `delete_credential` | `client.rs:429` | UI có nút "Remove" trong mockup, chưa có đường gọi |

Dùng `OnboardingView::ready` (`onboarding.rs:444`) làm gate thay vì `OnboardingSnapshot` tự tính
(`core.rs:502-521` tính lại từ input khác, state vocabulary khác: `EMPTY/OFFLINE/ERROR/READY` vs
`ready: bool` + `note`). `p04_desktop_alpha.rs:318-344` đang assert bộ 4 state kia — giữ nguyên bộ 4
state, chỉ đổi nơi tính.

### Trang 2 — Missions

Command có đủ. Bổ sung: validation inline từ `MissionError` (`mission.rs:176`, 4 biến thể) thay vì
đợi `MissionCreateError` từ host — `MissionDraft::validate()` (`mission.rs:83`) chạy local được.

Sửa: `core.rs:573` ghi đè `draft.goal` bằng `mission_prompt(&draft)`, nên constraints/criteria bị
nén thành chuỗi. Host contract không có field riêng. Chấp nhận, nhưng UI phải hiển thị lại đúng những
gì đã gửi — không hiện "constraints" rồi âm thầm đổi thành goal.

### Trang 5 — Settings

Command có: `settings_snapshot`, `diagnostic_export`.
Command cần thêm: `integration_status` (`client.rs:456`, **0 consumer** trong toàn repo) → panel
Integrations. `IntegrationsView` (`integrations.rs:74`) là contract được khai trong
`apps/desktop/CAPABILITY.toml:6` mà không ai dùng.

Sửa: `settings_snapshot` trả `tool_policy` + `grants` thành `serde_json::Value` thô (`core.rs:195-196`) —
typed hoặc bỏ `grants` khỏi Settings (đã ở trang 3). Thêm `privacy_mode` (hiện không tồn tại trong app).

`diagnostic_export` hiện UI chỉ in `redactions` + `host_log_tail.length` (`app.js:480-484`) — thiếu
doctor/dependencies/settings mà ADR-020 §2.6 yêu cầu.

---

## 4. Phase 2 — Ba khoảng trống làm đỏ P04

| # | Lỗ hổng | Bằng chứng | Sửa |
|---|---|---|---|
| 1 | **Restore run** | `operation_for_task` (`core.rs:673`) có command (`main.rs:177`) nhưng `app.js` không gọi; `state.openTaskId` không clear | `app.js` lưu `task_id` vào `localStorage`, khi mở app gọi `operation_for_task` → `poll_operation` |
| 2 | **Integrations** | `client.rs:456` có, 0 command, 0 consumer | xem trang 5 |
| 3 | **Approvals** | `grants_get` có, không có decide | xem trang 3 — cần protocol |

Lỗ hổng 1 là nguyên nhân trực tiếp khiến `A03` không thể pass. Ưu tiên cao nhất.

---

## 5. Phase 3 — States trung thực

Plan v3 yêu cầu (`:242`) *no fake buttons* và (`:452`) *loading/error/empty/reconnect/needs_permission
đầy đủ*. Ma trận tối thiểu:

| State | 1 Setup | 2 Missions | 3 Tasks | 4 Run | 5 Settings |
|---|---|---|---|---|---|
| loading | probe đang chạy | — | đang list | đang poll | đang snapshot |
| error | probe fail | validation | host unreachable | poll fail | host unreachable |
| empty | chưa cấu hình | — | chưa có task | run chưa có event | chưa cấu hình |
| reconnect | — | — | — | **bắt buộc** | dot đỏ |
| needs_permission | — | — | **bắt buộc** | **bắt buộc** | — |

Riêng `reconnect`: `ResyncReason` (`reconnect.rs:36`) có 3 biến thể — `HostGenerationChanged`,
`CursorExpired`, `TaskMismatch` — nhưng `core.rs:700-742` gộp cả 3 thành `resnapshot_required: bool` +
free-text `note`. Mỗi nhánh cần một thông điệp khác nhau cho người dùng. `runs.rs:142-143` còn map
`TaskMismatch` và mọi lỗi projection khác vào cùng `ResnapshotRequired`.

`ToolUsageView` (`runs.rs:25`) phải hiện `unknown` — không được suy ra số từ event log.

---

## 6. Phase 4 — Evidence cho A01..A06

| Gate | Test | Cần gì từ UI |
|---|---|---|
| A01 | `p04_desktop_alpha.rs:312` | trang 1 render đúng trạng thái, key vào OS store |
| A02 | `:680` `#[ignore]` | cần `OPENROUTER_API_KEY`; trang 2 + 4 |
| A03 | `:355` | **restore** — Phase 2 #1 |
| A04 | `:435` | `ResyncReason` hiện ra — Phase 3 |
| A05 | `:494` | `DelegationView.wait_reasons` hiện ra — trang 4 |
| A06 | `:614` | phân biệt offline / credential / verify fail — trang 4 |

~~Tất cả test trên gọi `AppCore` trực tiếp, **không đụng `main.rs`, `tauri.conf.json`, `ui/`**. Nghĩa là UI
có sai mà test vẫn xanh.~~ — **đã sai.** `apps/desktop-app/tests/ui_contract.rs` nay đọc `main.rs`,
`tauri.conf.json`, `src/bindings.ts` và `src/commands.ts` rồi assert chúng khớp nhau; `ci-desktop-ui`
(build, nhúng asset, bơm CSP) phủ phần còn lại. Phần **còn đúng**: chưa có ảnh chụp màn hình nào —
`evidence/` vẫn chỉ có text/JSON.

~~`scripts/package-desktop.ps1:13-15` hard-fail nếu thiếu `cargo-tauri`, và CI không có → NSIS bundle
chưa từng build. Cần cài `cargo-tauri` hoặc chấp nhận gate A01 fail.~~ — **đã sai theo nghĩa khác.**
ADR-021 §5.1 ghi rõ bước `cargo tauri build --no-bundle` trong kế hoạch gốc **không còn
cần**, vì `cargo tauri build` không chạy asset pipeline tương đương `generate_context!`; CI
dùng `cargo build --features custom-protocol` rồi assert binary có nhúng `dist/assets/index-*.js`.
**CI vẫn không build NSIS bundle** — phần đó thuộc P14B, và nó là khoản nợ còn mở, không phải
việc đã xong.

---

## 7. Không làm trong kế hoạch này

| Mục | Lý do |
|---|---|
| 4 trang Skills/Memory/Recording/Beta Lab | 0 control method, và không producer nào dựng chúng. Làm trang = trang toàn `unavailable()`. Xem [architecture/desktop-renderers.md](architecture/desktop-renderers.md). |
| Usage / cost | 0 control method đọc spend |
| Artifacts / backup | CLI-only |
| Browser / Recording Mode / Course / Film / Scheduler / Unity | P05–P14B |

`Plan_v1.md` có 2 danh sách nav mâu thuẫn nhau (`:36-40` vs `:869-891`) và tự ghi *"proposal, không phải
spec"* (`:3-8`). Không dùng làm căn cứ số trang.

---

## 8. Ước lượng

| Hạng mục | Số |
|---|---|
| File Rust mới | 4 (`core/{onboarding,mission,runs,diagnostics}.rs`) |
| Command Tauri mới | 8 (`grants`, `get_task`, `complete_task`, `cancel_execution`, `run_snapshot`, `emergency_stop`, `set_recording_profile`, `probe_dependencies`, `delete_credential`, `integration_status` — 10) |
| Trang mới | 1 (`Run detail` tách route); 4 trang còn lại nâng cấp |
| Số dòng JS | ~600 thêm vào `app.js` |
| Cổng | `core.rs` phải < 1000 LOC **trước** khi thêm command đầu tiên |

Rủi ro chính:

- `AppState` là một `Mutex<AppCore>` toàn cục (`main.rs:15-27`) — lệnh chậm chặn **mọi** trang.
  `poll_run` timeout 3 s ⇒ tab khác đứng đựng. Thêm trang không làm nặng thêm nhưng có trần.
- ~~`app.js` sẽ vượt 1000 dòng mà **không có gate nào** cho JS (`production_rs_files()` chỉ thu `.rs`).~~
  **Đã đóng theo cách khác:** không còn `app.js`. `tsc --noEmit` với `strict` +
  `noUnusedLocals` + `noUnusedParameters` là gate cho toàn bộ renderer, và nó chạy trong
  `ci-desktop-ui`. `production_rs_files()` vẫn chỉ thu `.rs` — điều đó vẫn đúng, chỉ là
  nó không còn là khoảng trống nữa.
- ~~Chia `app.js` thành module ES cần `import()` qua custom protocol của Tauri — chưa thử ở đâu.~~
  **Đã thử, và Vite giải quyết nó:** `vite build` xuất `dist/assets/index-*.js` và
  `tauri-codegen` nhúng thẳng ra. `ci-desktop-ui` assert đúng tên file asset đó xuất hiện
  trong `wind-desktop-app.exe` — dùng **đường dẫn** chứ không nội dung, vì Tauri nén brotli
  nên so byte trong binary sẽ không bao giờ khớp (ADR-021 §5.2).

---

## 9. Thứ tự thực thi

```
0.1 tách core.rs          ← gate file-size, làm trước mọi thứ
0.2 AppCore bọc DesktopShell
0.5 csp                   ← 1 dòng
0.6 escapeHtml
0.3 poll engine
0.4 test id
── gate: cargo test -p wind-desktop-app + wind-architecture-tests xanh ──
P2 #1 restore             ← A03
Trang 3 Tasks + grants
Trang 4 Run detail        ← A04 A05 A06
Trang 1 Setup
Trang 2 Missions         ← A02
Trang 5 Settings
P3 states + ResyncReason
── gate: A01..A06 ──
P4 evidence ảnh chụp + NSIS
```

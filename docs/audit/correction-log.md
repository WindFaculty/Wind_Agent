# Sổ đính chính — kỷ luật khi một tuyên bố sai

Trạng thái: quy tắc cho mọi audit. Mục 1 của mỗi báo cáo audit là bản sao rút gọn của sổ này cho đúng ngày đó.

Sáu tuyên bố sai trong bản audit `features` ngày 2026-09-26 đều có chung một nguyên nhân: chúng được **chuyển tiếp từ một sub-agent mà không mở file kiểm lại**. Không tuyên bố nào trong sáu đó sai vì đọc code kém — chúng sai vì tin một tóm tắt.

## Quy tắc

1. **Mỗi tuyên bố phải truy được về `file:line` đã thực sự mở đọc.** Không phải `file:line` mà sub-agent đưa cho bạn.
2. **Rút lại tường minh, không xoá.** Tuyên bố cũ nằm lại trong báo cáo, kèm lý do sai. Người đọc báo cáo cũ phải thấy nó bị rút lại chứ không tưởng nó chưa từng có.
3. **Phân biệt "sai" với "quá mạnh".** "Không crate nào được nối vào production" và "3/9 crate tới được binary ship" là hai tuyên bố khác nhau, không phải một tuyên bố và một phiên bản nhẹ hơn của nó.
4. **Tuyên bố đúng phải ghi lý do.** "Sai vì `features/CAPABILITY.toml:40` khai `dependencies` chứa `intelligence`" — như vậy người sau không "sửa" ngược lại.

## Sáu lần rút lại, 2026-09-26

| # | Tuyên bố sai | Thực tế |
|---|---|---|
| 1 | `wind-code-intelligence` không khai báo trong `CAPABILITY.toml` | Có: `features/coding/CAPABILITY.toml:3`, `id = "intelligence"`. Phân lớp **cố ý** — `features/CAPABILITY.toml:40` khai `dependencies = [..., "intelligence", ...]`, nên gộp vào sẽ đảo chiều phụ thuộc. Cưỡng chế tại `tests/architecture/ai_navigation.rs:405-434` |
| 2 | Bẫy WGC màn tĩnh nằm trong `wind-integration-desktop` | Crate đó không có Win32 FFI nào, không có `unsafe`, `Cargo.toml` không khai `windows`/`uiautomation`. `fixture.rs:327` chỉ là `let _ = (x, y);` rồi `self.coordinate_clicks += 1;`. WGC là **khoảng trống mức contract** trong `wind-capture`: `Frame` chỉ có 3 scalar tại `video/mod.rs:16-20`, không giữ pixel nào |
| 3 | Các crate không có test | Sai hoàn toàn: capture 42, blender 28, unreal 23, research 23, code-intelligence 21, browser 20, meshy 19, desktop 18, vscode 10 |
| 4 | `EngineVersion` so tuple nên 5.10 nhỏ hơn 5.9 | Sai. `parsed()` tách chuỗi thành `(u32,u32)` rồi `at_least`/`supports` so hai **tuple số**, nên `(5,10) >= (5,9)` là đúng. Không có `impl Ord`, không có so sánh chuỗi ở đâu cả — `unreal/src/version.rs:45-54,137-150`. Điều đáng nê là khác: `parsed()` dùng `unwrap_or(0)`, nên version không parse được bị coi là `(0,0)`, `supports()` trả false, tức chẩn đoán nhầm thành "engine quá cũ" thay vì "không đọc được version" |
| 5 | Không crate nào được nối vào production | Quá mạnh. 3/9 crate tới được binary ship, và blender được nối theo cách khác hẳn |
| 6 | Không có validator nào cho `CAPABILITY.toml` | Có `scripts/generate-capability-catalog.py --check` và `scripts/test.ps1:52-58` chặn. Vấn đề thật là **validator không được CI gọi** |

Hai trong sáu lỗi được chính sub-agent tự phát hiện và sửa trước khi chuyển. Bốn lỗi còn lại lọt tới báo cáo. Đó là lý do `file:line` là bắt buộc: nó biến việc đọc thành việc kiểm chứng được.

## Bài học đã tái diễn, và đã bị bắt

Sổ này không chỉ để đọc. Ngày 2026-09-26, khi viết `inventory.py`, tôi lặp lại **đúng lỗi số 1**: thấy `wind-code-intelligence` không có trong `crates` của `features/CAPABILITY.toml` thì kết luận nó không có chủ sở hữu. Sai. Nó thuộc capability lồng `intelligence` ở `features/coding/`.

Lần này bắt được vì script báo `unit_tests` 249 trong khi đếm tay ra 269 — chênh đúng 20, bằng số test của crate bị bỏ sót. Số lệch là triệu chứng, giống hệt cách catalog stale bị phát hiện.

Cách sửa trong script: audit một capability phải phủ **cả cây con**, ghi rõ crate nào do capability nào khai, và báo tách `direct_crates` với `nested_capabilities`. Một số đếm theo capability mà âm thầm bỏ qua capability lồng thì tệ hơn không có số — vì nó trông có vẻ đã kiểm.

**Bài học rút ra:** khi một số lệch với đo tay, nghi vấn công thức đếm trước, nghi vấn phạm vi trước. Đừng vội sửa số cho khớp.

## Một lần nữa, 2026-09-27: grep âm tính không chứng minh được gì

Workflow phân tích kiến trúc (352 agent, 79 claim sống / 34 bị bác) kết luận rằng
`wind-supervisor`, `wind-host`, `wind-desktop`, `wind-evaluation` **không bị job CI
nào thực thi**, và dẫn bằng chứng là: *grep `wind-supervisor|wind-host|wind-desktop|
wind-evaluation|tauri|spikes|benchmark` trong `ci.yml` → 0 hit*.

Sai. Cả bốn đều là workspace member, và `ci.yml:79` chạy
`cargo test --workspace --locked --all-features` — bao trùm mọi member. Đếm
`[workspace].members` ra 37, trong đó có đủ bốn.

Lỗi nằm ở **loại bằng chứng**, không phải ở kết luận: grep tên crate trong file CI
chỉ bắt được job gọi tường minh, không bắt được `--workspace`. Một phép grep âm
tính trả về 0 hit thì "không có job nào gọi trực tiếp" — đó là điều có thể kết
luận được. "CI không chạy crate này" thì không, vì phải biết trước lệnh CI có
dùng `--workspace` hay không.

| Tuyên bố | Thực tế | Nguồn |
|---|---|---|
| "4 crate này không bị job CI nào thực thi (grep = 0 hit)" | Sai. Cả 4 là workspace member; `ci.yml:79` chạy `--all-features` toàn workspace nên đều được chạy. Bằng chứng grep không đủ để kết luận | `Cargo.toml:3-40`, `.github/workflows/ci.yml:79` |
| "`ARCHITECTURE.md:156-180` mô tả evolution như đang chạy" | Đúng. 5/5 symbol (`LessonExtraction`, `SkillCandidate`, `RollbackManager`, `IndependentEvaluator`, `generate_skill_candidate`) có 0 hit ngoài chính module và `tests/`. Mà `evolution/mod.rs:3` tự viết *"This module is the production call site"* | `runtime/wind-runtime/src/evolution/mod.rs:3` |
| "`services/router/CAPABILITY.toml:7` khai sai `owned_tables`" | Đúng. Ba bảng khai ra đều do `migrations/sqlite/0003_model_gateway.sql:6,38,69` tạo trong DB chính, không phải `router.db`. `router.db` (`.wind/router.db`) chứa họ bảng khác: `router_requests`, `router_attempts`, `router_events`, `router_ownership`, `router_request_policy`, `router_quota_windows` | `services/router/CAPABILITY.toml:7`, `services/router/wind-router/src/persistence/schema.rs:14,57,72,81,87,113` |
| "`storage.md:3` tự mâu thuẫn với §5" | Đúng. Dòng 3 ghi `migration 0001–0002` trong khi dòng 54 mô tả `0003–0010`; thư mục có đúng 10 file | `docs/architecture/storage.md:3,54`, `migrations/sqlite/` |
| "`AGENTS.md:32` hướng dẫn lệnh làm 30 system test biến mất" | Đúng. Cả 30 `[[test]]` trong `runtime/wind-runtime/Cargo.toml` mang `required-features = ["system-gates"]`, nên `cargo test -p wind-runtime --locked` biên dịch 0 test | `runtime/wind-runtime/Cargo.toml`, `AGENTS.md:32`, `scripts/test.ps1:27` |

**Bài học về quy trình.** Bốn dòng đúng phía trên lọt qua cả verify 3-phiếu lẫn
critic. Cái sai thì lọt được vì nó *nghe* có vẻ kiểm chứng được — "grep 0 hit" là
một câu có dạng bằng chứng. Trước khi chấp nhận một phép grep âm tính, hỏi: grep
cái gì, và cái gì khác nữa có thể tạo ra kết quả đó không. Ở đây câu trả lời là
`--workspace`, và nó đủ để lật ngược kết luận.

## Cùng lỗi đó, một lần nữa: crate không có `use` nghĩa là crate chết

Ngày 2026-09-27, dùng chính tiêu chuẩn "mỗi tuyên bố phải mở file đọc" để hỏi
câu hỏi mà `AGENTS.md` chưa trả lời được: **với một mục không thấy code gọi tới,
flow có đi qua nó không, hay code vẫn được dùng theo đường khác?**

Câu trả lời không nằm ở grep từng symbol — nó nằm ở đồ thị phụ thuộc. Script
`docs/audit/crate-reach.py` đo cạnh `use <crate>` giữa các file trong `src/`
(loại `mod tests` / `#[cfg(test)]`), rồi BFS từ 13 `[[bin]]`. Kết quả: 34/43 crate
tới được binary, 9 không. Bảy trong số chín là integration crate.

Điều đáng nói là **cách tiếp cận đầu tiên của chính tôi sai y như các lần trước**,
và sai theo đúng kiểu cũ: tôi chạy script, nó báo `wind-runtime` unreachable —
trong khi `apps/desktop-app/Cargo.toml:16` phụ thuộc nó. Nguyên nhân là so sánh
tên package (`wind-runtime`, dấu gạch ngang) với tên crate trong mã
(`use wind_runtime::`, gạch dưới). Không cạnh nào khớp, nên đồ thị rỗng và báo
sai 30/43 crate. Đã sửa bằng `norm()`; con số đúng là 34/43. **Script đo cái gì
đó cũng cần kiểm bằng một ví dụ biết đúng trước khi tin.**

Sau khi còn 7 crate "không ai `use`", tôi vẫn chưa kết luận chúng chết — vì
chính bài học `--workspace` vừa học nói rằng phải loại trừ đường động. Và có
đường:

| Crate | Không có `use` nào trong `src/` | Nhưng thực tế |
|---|---|---|
| `wind-integration-blender` | có (là dependency của chính nó, không ai gọi nó) | **Có `[[bin]]` `wind-blender-plugin`**. `composition/integrations.rs:103-118` khi thiếu `config/integrations.toml` tự trỏ tới `wind-blender-plugin.exe` cạnh host và spawn như **tiến trình riêng** |
| browser, desktop, mcp, research, unity, unreal, vscode | không ai `use` | Không có `[[bin]]`; chỉ được gọi từ `tests/system/integration_gate/` và các gate test. Đây là **fixture adapter** — module doc của chính chúng nói vậy |

Nên kết luận đúng không phải nhị phân "chết / sống" mà là: production dispatch
đi qua **process boundary** (`wind_integration_host` + `wind_integration_sdk`),
nên crate không bao giờ xuất hiện trong đồ thị `use` của host — dù nó có chạy
thật. Đây là giới hạn của phép đo, không phải của code, và script ghi rõ nó ở
docstring.

Hai mục khác, cùng ngày:

| Tuyên bố | Thực tế | Nguồn |
|---|---|---|
| "`evolution` không có production call site" | **Quá mạnh.** `SecretRedactor` có: `facade/executions.rs:467` (qua `safe_excerpt`) ← `verification_evidence_json:311` ← `control/execution.rs:266`. Còn 5 symbol kia (`LessonExtraction`, `SkillCandidate`, `RollbackManager`, `IndependentEvaluator`, `generate_skill_candidate`) thì đúng là chỉ có test | `runtime/wind-runtime/src/evolution/` |
| "`ARCHITECTURE.md:156-180` mô tả evolution đang chạy" | Đúng, nhưng vì **lý do khác** và đáng nói hơn: `wind-evolution`/`wind-evaluation`/`wind-supervisor` mà doc nhắc tới là ba crate **khác** với `wind-runtime/src/evolution`. `promote` và `rehearse` không có call site production nào (`promotion.rs:147`, `rollback.rs:80` chỉ có test gọi); `wind_evaluation` chỉ được dùng bởi chính `evolution/*` | `apps/supervisor/src/`, `evaluation/wind-evaluation/` |

Điểm chung: module doc `evolution/mod.rs:3` tự viết *"This module is the production
call site"* — câu đó sai cho 4/5 symbol trong chính module đó. Doc trong code
cũng cần được kiểm bằng tiêu chuẩn như doc ngoài repo.

## Mẫu ghi

```text
## Đính chính

N khẳng định ban đầu sai, phát hiện trong lúc phân tích và đã sửa công khai.
Giữ lại vì bản đồ của khu vực này đã từng bị dẫn hướng sai bởi chính những điều đó.

| Tuyên bố | Thực tế | Nguồn |
|---|---|---|
| "..." | Sai. ... | `path:line` |
| "..." | Quá mạnh. ... | `path:line` |

Bài học về quy trình. ...
```

Cột `Nguồn` là bắt buộc. Dòng "Bài học về quy trình" là bắt buộc — nó chỉ ra mẫu hình chung, để người đọc không phải tự tìm xem sáu lỗi này có liên quan gì nhau không.

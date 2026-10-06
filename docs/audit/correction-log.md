# Sổ đính chính — kỷ luật khi một tuyên bố sai

Trạng thái: quy tắc cho mọi audit. Mục 1 của mỗi báo cáo audit là bản sao rút gọn của sổ này cho đúng ngày đó.

Các trích dẫn theo ngày dưới đây là hồ sơ lịch sử, không phải mô tả bản checkout
hiện tại. Báo cáo và kế hoạch cũ đã được gỡ khi chuẩn bị xây lại; file từng commit
có thể xem trong Git history. Cần kiểm lại code và chạy test trước khi dùng các
kết luận cũ cho thay đổi mới.

Sáu tuyên bố sai trong bản audit `features` ngày 2026-09-26 đều có chung một nguyên nhân: chúng được **chuyển tiếp từ một sub-agent mà không mở file kiểm lại**. Không tuyên bố nào trong sáu đó sai vì đọc code kém — chúng sai vì tin một tóm tắt.

## Đính chính P1.5, 2026-10-05

Rút lại answer key thứ tư của Compaction trong `source-qa-v1`:
`ContextLimits::available_input_tokens` là budget toàn request, không phải
accessor giới hạn phần history mà câu hỏi yêu cầu. Đây là lỗi answer key do
Codex đặt, không phải bằng chứng model trả lời sai.

`evaluation/tasks/compaction/task.toml:38` đã khai `history_ceiling =
"PackBudget::history_cap"`. `agent/context/wind-context/src/context_builder.rs:138`
tính ceiling history riêng; nhánh DropOldestHistory truyền ceiling này vào
`drop_oldest_units` ở `:159`; hàm `history_ceiling` đọc `pack.budget().history_cap()`
ở `:249`. Accessor thực ở `agent/context/wind-context/src/pack/budget.rs:130`.
Trong khi đó `budget/token_budget.rs:25` tính room toàn input.

Lượt remediation `20261005T144241158260Z` ghi model trả lời đúng accessor
`PackBudget::history_cap` nhưng bị key cũ chấm FAIL. Giữ artifact thô nguyên
trạng; chỉ tạo bản đối chiếu offline riêng. Contract mới `source-qa-v2` sửa
một key này, giữ nguyên prompt, các đáp án khác và population; bổ sung probe
`context_pack::history_never_exceeds_its_declared_share` kiểm history không vượt
share thực, cùng guard so key với `inputs.history_ceiling`. Không dùng đổi
contract để promote baseline cũ.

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
| 4 | `EngineVersion` so tuple nên 5.10 nhỏ hơn 5.9 | Sai. `parsed()` tách chuỗi thành `(u32,u32)` rồi `at_least`/`supports` so hai **tuple số**, nên `(5,10) >= (5,9)` là đúng. Không có `impl Ord`, không có so sánh chuỗi ở đâu cả — `features/film/unreal/wind-integration-unreal/src/version.rs:45-54,137-150`. Điều đáng nê là khác: `parsed()` dùng `unwrap_or(0)`, nên version không parse được bị coi là `(0,0)`, `supports()` trả false, tức chẩn đoán nhầm thành "engine quá cũ" thay vì "không đọc được version" |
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

## Đính chính 2026-09-27 (lần 4): tôi tin refuter cũng là một dạng tin tóm tắt

Workflow soi 59 file doc (74 agent) trả về 31 claim `drifted` + 8 claim
`no-code`, đồng thời tự refute 28 claim của chính nó. Tôi kiểm chứng tay từng
mục — và phát hiện mình đã **lặp lại đúng lỗi số 1 của sổ này**: tin lời giải
thích "lens sai, doc đúng" mà không mở file.

**Sai lệch lớn nhất: nguyên nhân tôi nêu ban đầu hoàn toàn bịa.** Claim lớn
nhất trong 31 drifted là "`architecture-debt.toml` phải rỗng nhưng có 6 entry".
Tôi ghi vào đây rằng nguyên nhân là "sub-agent đọc bản sao cũ trong `artifacts/`".
Sai. `find` không tìm thấy `architecture-debt.toml` nào dưới `artifacts/`. Sự
thật: `cây_thư_mục.md:15` **trước đây** ghi `allowlist — phải RỖNG (debt = 0)`,
và tôi đã sửa nó ở commit `8fc6136` — ngay trong phiên làm việc này. Claim lấy từ
cây doc trước khi sửa. Bằng chứng: `git show 8fc6136^:cây_thư_mục.md` cho dòng
cũ; 6 `[[file_size_debt]]` đã nằm ở `architecture-debt.toml:58-92` từ `df2958a`.

Lớp bản sao cũ vẫn có thật, chỉ không phải ở claim đó.
`artifacts/benchmarks/kira-wind-agent/workspace/core/kernel/ARCHITECTURE.md` là
bản sao cũ thật của `core/kernel/ARCHITECTURE.md` — `diff` cho thấy nó còn mô tả
"compatibility bridge" và `wind-domain` là shim, trong khi bản thật đã ghi
"P13 final" và bridge đã bị xoá. Nhưng `artifacts/` **không đồng nhất**:
`.gitignore:25` chỉ loại `/artifacts/benchmarks/`, còn 678 file dưới `artifacts/`
**có được track** — kể cả `artifacts/current-state-audit/20260923-1525/architecture.md`,
vốn là tài liệu riêng "Architecture evidence map", không phải bản sao. Phải loại
khi grep, nhưng lý do phải nói đúng từng phần.

Sửa: `docs/audit/doc-paths.py:40-57` loại `artifacts`, `benchmark_runs`, `.wind`,
`.tasks`, `.worker` khỏi chỉ mục, kèm comment giải thích vì sao.

**Ba lỗi tự phát hiện trong lúc kiểm chứng, cùng một dạng:**

| Lỗi của tôi | Nguyên nhân | Nguồn lỗi |
|---|---|---|
| Kết luận ADR-018 không có evidence vì `git ls-files` trả rỗng | Truyền đường dẫn có `\` cho `git ls-files`; Git trên Windows cần `/`. Đổi sang `/` ra 175 file tracked | `docs/adr/ADR-018-target-v1-baseline.md` (tồn tại, 13.3K) |
| Ghi trong sổ rằng `WIND_SCHEMA_WRITE` bị bỏ sót vì grep giới hạn `core,runtime,apps` | Sai ở tầng "kết luận lẫn bằng chứng": file thật là `services/router/wind-model/tests/model_schema_drift.rs:29` — **có** nằm trong `services/`, tôi đã loại nó. Lỗi là tôi tự dựng một đường dẫn (`src/application/…`) không tồn tại rồi dùng nó làm bằng chứng | `find` trả 0 kết quả cho `model_schema_drift.rs` dưới `src/` |
| Báo `tests/acceptance/README.md` có đường dẫn trùng | Sai — `git ls-files` chỉ trả **một** kết quả. Tôi đoán nguyên nhân (`artifacts/` chứa bản sao) mà không chạy phép đo | `doc-paths.py:43-48` vẫn loại `artifacts` — vẫn đúng, nhưng vì lý do khác |

Cả ba đều là **phạm vi phép đo hẹp hơn hoặc rộng hơn thực tế**, không phải đọc
code kém. Không cái nào được bắt bằng việc đọc kỹ hơn — chúng lọt vì kết luận nghe
có vẻ chắc.

Lỗi thứ hai đáng ghi vì nó lộ ra một lớp tệ hơn: **tôi viết ra một `file:line` rồi
dùng chính nó làm bằng chứng cho kết luận về nó.** Đường dẫn đó không cần tồn tại
để câu chữ nghe chắc. Sổ này bắt buộc `file:line` chính là để chặn đúng cái đó —
nên `file:line` phải được mở ra trước khi nó được viết ra, không phải sau.

### Kiểm chứng 8 claim `no-code`

Cả 8 đã mở file kiểm. **Ba claim sai, năm claim đúng** — và trong năm claim đúng,
cả năm đều đúng vì doc **tự nói trước** nó là hợp đồng, chứ không phải vì có code:

| Claim của lens | Thực tế |
|---|---|
| `docs/05-event-model.md` `*.state`/`*.mode` không có producer | **Claim sai.** Cả sáu đều có producer: `session.state` 3 hit, `task.state` 2, `agent.state` 2, `turn.state` / `verification.state` / `session.mode` 1 hit mỗi loại (loại `/tests/`). `05-event-model.md:6-7` tự ghi catalog là loại `kind` code **thực sự phát** |
| `docs/07-model-gateway.md` `ModelRecommendation` không có code | Claim đúng, doc vẫn đúng: `07-model-gateway.md:38` ghi "Python **may** provide" — ngữ pháp cho phép, không phải khẳng định hiện thực |
| `docs/14` invariant 57 (git worktree) không có code | Claim đúng, doc vẫn đúng: không có `worktree add` (chỉ chữ "worktree" trong doc comment, `wind-evolution/src/candidates.rs:138`). Traceability đánh dấu `planned`; `14-production-invariants.md:8-11` tự nói "does not claim they are all verified" |
| `docs/14` invariant 70/71 (desktop/recording policy) không có policy | Claim đúng, doc vẫn đúng: `DesktopActionPolicy` không tồn tại. Traceability đã đánh dấu cả hai `review-required` — tức đã nói trước là chưa có |
| `docs/contracts/ipc-v1.md` worker không có `model.request` | Claim đúng, doc vẫn đúng: `worker.py:40-46` chỉ cài `handshake`/`health`/`create_plan`, nhưng `worker.py:1-5` tự viết "This is a **fixture**, not the production intelligence worker". Doc là spec wire-format đã đóng băng |
| `docs/contracts/commands.md` `task.retry`/`approval.decide` không có code | Claim đúng, doc vẫn đúng: có enum + serde (`core/protocol/wind-protocol/src/command.rs:34,36,68,69`) nhưng **không handler nào dispatch tới**. `commands.md:27` liệt kê "Command kinds v1" của contract |

Hai claim `drifted` khác cũng bị refute vì đọc nhầm vùng: `cây_thư_mục.md:382-384`
nói đúng ("mục **module boundary** rỗng" — và `architecture-debt.toml:94-98`
xác nhận section đó không có entry), `SUPPORT_MATRIX.md` đúng (các crate đó nằm
trong `[dev-dependencies]`, không phải `[dependencies]`).

**Đừng "sửa" 4 cảnh báo của `doc-paths.py` trên `cây_thư_mục.md`.** Script báo
thiếu `builtin/repo-tour/1.0.0` (L128), `src/lib.rs` (L228), `contracts/README.md`
(L236), `evidence/run.json` (L389) — nhưng cả bốn đều **tồn tại**:
`agent/skills/builtin/repo-tour/`, `agent/skills/wind-skills/src/`,
`spikes/SP-07-recording/evidence/run.json`. Nguyên nhân là giới hạn của script:
`resolves()` chỉ thử repo-root, tương đối so với thư mục doc, và khớp dưới
(`doc-paths.py:60-92`) — nó không hiểu path lồng trong sơ đồ ASCII. Đây là **false
positive của công cụ**, và `correction-log.md` này tồn tại chính để ghi những
trường hợp đó lại.

**Bài học về quy trình.** Ba điều, xếp theo mức nguy hiểm:

1. **Refuter cũng là một sub-agent.** Tôi mặc định "nếu workflow tự refute thì nó
   đã kiểm rồi" — và 3/8 mục tôi ghi là "đã kiểm chứng là đúng" hoá ra sai, vì tôi
   chép kết luận của refuter thay vì mở file. Quy tắc cũ "mỗi tuyên bố phải mở
   file" áp dụng **cho mọi lời giải thích**, kể cả lời giải thích bảo tôi đừng
   sửa. Đặc biệt nguy hiểm khi refuter nghe có vẻ thành thật ("docs đúng").
2. **Một lý do giải thích không cần tồn tại để nghe chắc.** Tôi dựng ra "sub-agent
   đọc bản sao cũ trong `artifacts/`" và dùng nó làm tiêu đề cho cả mục đính
   chính. Nó hợp lý, nó khớp một sự thật (bản sao cũ *thật sự* tồn tại), và nó
   sai cho claim cụ thể. Kiểm `find` mất ba lệnh; tin nó tốn cả một đoạn tài liệu
   sai.
3. **Kiểm tra thứ tự thời gian trước khi kiểm tra nội dung.** `git log -- <path>`
   và `git show <rev>^:<path>` trả lời "claim này có lấy từ trước khi tôi sửa
   không" trong một lệnh. Claim sai theo thứ tự thời gian rất dễ bị xử lại thành
   một lỗi doc mới.

Nói ngắn: lần này workflow sai, refuter của workflow sai, và tôi sai khi chép
lại refuter. Ba tầng, một mẫu.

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


## Đính chính 2026-09-27 (lần 5): một hàm dựng sẵn không tồn tại, và nó đã được ghi
vào báo cáo audit như sự thật

Phát hiện trong lúc kiểm chứng G2.4 (tách `is_meaningful_event` của `wind-router`).
Đây không phải tài liệu lỗi thời vì code đã đổi — tuyên bố này **chưa bao giờ đúng**,
kể cả vào ngày bản audit 2026-09-26 được viết.

| Tuyên bố | Thực tế | Nguồn |
|---|---|---|
| "`TimeoutProfile` có preset `reasoning()` cho model suy nghĩ lâu" | **Sai, và chưa bao giờ có.** Không có hàm dựng sẵn nào cả. `grep -rn "TimeoutProfile::reasoning\|profile.reasoning()" --include=*.rs` → **0 hit toàn repo**. `git show HEAD:.../timeout.rs \| grep "fn reasoning"` chỉ ra hai hàm trùng tên, và **cả hai đều nằm trong `mod tests`**: một hàm dựng event reasoning, một tên test. Muốn siết timeout cho model suy luận phải tự dựng `TimeoutProfile` rồi truyền qua `with_timeout_profile` | `docs/audit/2026-09-26/02-runtime-services.html:815`; `services/router/wind-router/src/timeout.rs:586,684` (helper trong test); `services/router/wind-router/src/router.rs:249` (`with_timeout_profile`) |

**Bài học về quy trình.** Đây là lần thứ năm cùng một mẫu, và lần này mẫu nằm ở
**tên hàm quá tròn tròn**. `reasoning()` nghe như một preset hợp lý, nên khi đọc lại
`timeout.rs` — file có phần lớn thân là test — thấy đúng hai symbol trùng tên và ghép
chúng thành một preset. Không một lần nào hỏi *hàm này nằm trong `mod tests` không*.
Bản audit ghi nó như sự thật về API công khai, và vì nó nghe hợp lý nên nó lọt qua.

Cách chặn: khi một tài liệu khẳng định *"có hàm X()"*, phải trả lời được **X nằm ở đâu
và ai gọi nó** — không chỉ *"có symbol trùng tên"*. `grep` trả về tên hàm mà không
phân biệt `mod tests` với API công khai, và trong `timeout.rs` ranh giới đó nằm
ngay giữa những gì người đọc tưởng là cùng một loại.


## Đính chính 2026-09-28 (lần 6): probe hỏng bị đọc như bằng chứng, và một bản sửa
"đã xong" được kiểm chứng bằng nhầm binary cũ

Phát hiện trong lúc điều tra gốc rễ vì Terminal-Bench 2.1 chạy `write_file` 70 lần
và bị `hard.deny.outside_workspace` chặn, `read_file` 3 lần. Ba lỗi dưới đây đều
là **bằng chứng giả do chính tôi dựng ra**, không phải do hệ thống. Chúng cùng một
mẫu: tôi tin một tín hiệu thu được vì nó *trông như* kết quả, trước khi kiểm
xem tín hiệu đó có được tạo ra như tôi tưởng không.

| Tuyên bố | Thực tế | Nguồn |
|---|---|---|
| "Provider từ chối vì `tool` message thiếu `tool_call_id`, cả ba biến thể đều lỗi" | **Probe của tôi hỏng, không phải bằng chứng gì về request thật.** Tôi dựng lại message `tool` mà quên `tool_call_id`, nên cả ba lỗi đều là lỗi của chính probe. Đã rút lại tường minh ngay khi nhận ra | `infrastructure/adapters/wind-adapters/src/providers/openrouter_body.rs:187-209` (bản wire đúng, luôn kèm `tool_call_id`) |
| "0 request nào parse được — có thể adapter gửi body rỗng" | **Lỗi JSON của tôi.** Tôi gọi `dec.raw_decode(s, strict=False)`, nhưng `raw_decode` không nhận tham số `strict`; mọi request rơi vào nhánh `except` và bị đếm là unparsed. Phải dựng `json.JSONDecoder(strict=False).raw_decode(s)` thì mới parse được | không phải lỗi code sản phẩm; lỗi ở script phân tích cục bộ, đã sửa và đo lại (79 request, 4 message rỗng) |
| "Bản vá rỗng-message không có tác dụng" | **Chạy nhầm binary cũ.** Build #2 dùng `CARGO_TARGET_DIR=/tgt` **kèm** `--target x86_64-unknown-linux-musl`, nên artifact nằm ở `/tgt/x86_64-unknown-linux-musl/release/wind`; tôi lại copy `/tgt/release/wind` — binary của build #1, không có bản vá. Message rỗng vẫn còn và suýt thành bằng chứng ngược lại | `agent/context/wind-context/src/history/unit.rs:259-265` (bản vá thật); bẫy đường artifact: volume `wind-musl-target` chứa **cả** `release/` lẫn `x86_64-unknown-linux-musl/release/` |
| "Chuẩn hóa path cho policy là đủ" | **Sai, và suýt biến một lỗi thành hai.** `execute_authorized` chạy trên `operation.arguments`, tức **arguments gốc**. Chuẩn hóa chỉ ở policy input sẽ khiến policy ALLOW rồi executor nổ ngay trên chính path vừa được duyệt | `infrastructure/adapters/wind-adapters/src/tools/pipeline/mod.rs:228` (đặt trước `arguments_hash` và trước khi dựng operation); `infrastructure/adapters/wind-adapters/src/tools/pipeline/mod.rs:352` (`execute_authorized(&operation, ...)`) |
| "Bản vá đầu tiên cho lỗi #1 giữ lại turn reasoning-only" | **Bản vá sai, và test của tôi hợp thức hoá sai lầm.** Vế `\|\| !calls.is_empty()` là do tôi thêm: tool call đi riêng qua `pending` → `ToolExchange`, nên giữ turn reasoning-only là thừa. Test `a_turn_with_a_tool_call_is_kept_alongside_its_reasoning` khoá chính hành vi sai đó, và phải bị thay bằng `a_turn_with_a_tool_call_keeps_the_exchange_and_drops_the_reasoning` | `agent/context/wind-context/src/history/unit.rs:259-265` |
| "Lỗi message rỗng đến từ nhánh `legacy_history`" | **Sai chỗ, đúng triệu chứng.** Nhánh đó map 1 message → 1 wire message, nên `[Reasoning, ToolCall]` ra `content: null` + `tool_calls`, hợp lệ với provider. Nó không phải nguồn | `agent/context/wind-context/src/context_builder.rs:259-268` (đường này đúng, giữ nguyên); nguồn thật là `unit.rs:259-265` |

**Bài học về quy trình.** Đây là lần thứ sáu, và lần này mẫu chưa từng được ghi là
**probe của tôi tạo ra tín hiệu, rồi tôi dùng chính tín hiệu đó để kết luận về
hệ thống**. Ba trong sáu lỗi nằm ở đây. Khác với lần trước (đọc `mod tests` như
API công khai), ở đây tôi **có** mở file, chỉ là mở file của chính mình: đọc script
phân tích rồi tin nó, đọc log build rồi copy nhầm đường, đọc lại test mình vừa viết
rồi tưởng nó là bằng chứng.

Cách chặn cụ thể cho loại lỗi này: **trước khi dùng một tín hiệu làm bằng chứng,
hỏi tín hiệu đó được tạo ra bởi ai.** Cụ thể ở đây:

1. Với script phân tích: in ra **một** mẫu thô trước khi đếm. Một bộ đếm về 0 mà
   kèm `except` là dấu hiệu của chính người viết, không phải của dữ liệu.
2. Với build: đọc **timestamp và kích thước** artifact trước khi copy, và so với
   file đích. Build có nhiều đường artifact thì đường đúng phải được xác nhận, không
   phải đoán.
3. Với test do chính mình viết: một test mới **hợp thức hoá hành vi** thì phải hỏi
   hành vi đó có đúng không, trước khi hỏi nó có đúng với lỗi không. Ở đây test
   khoá hành vi sai trước khi tôi kịp hiểu vì sao nó sai.
4. Khi một sửa đổi kết luận, kiểm lại **đường đi của dữ liệu sau điểm sửa** chứ
   đừng chỉ kiểm điểm sửa. Sửa ở `policy_input` mà không sửa ở `operation.arguments`
   là loại lỗi mà test "deny không tới executor" hiện có không bắt được.


## Đính chính 2026-09-28 (lần 7): một comment tôi viết bị bằng chứng phủ nhận, và năm
`description` bị bỏ sót

Phát hiện trong lúc kiểm chứng bản vá lỗi #3 trên task `regex-log` của
Terminal-Bench 2.1 (job `p43-abs-path`). Lần này **hệ thống đúng, tài liệu của tôi sai**
— chiều ngược với sáu lần trước.

| Tuyên bố | Thực tế | Nguồn |
|---|---|---|
| "`.` là cách viết mà *mọi* tool nhận path đã hiểu là workspace root" | **Sai — chỉ đúng với các tool nhận *thư mục*.** `read::resolve_root` là helper **cục bộ của `search_files`**, tự special-case `.`; nó không nằm trong `wind-workspace` và không phải resolver. `write_file` với `path="."` bị **DENY** thật trong run kiểm chứng. Đã sửa comment để nói đúng phạm vi | `infrastructure/adapters/wind-adapters/src/tools/concrete/read.rs:298-310` (helper cục bộ); `infrastructure/adapters/wind-adapters/src/tools/paths.rs:62-69` (comment đã sửa) |
| "Phần B đã phủ `description` cho mọi tham số path trong input schema" | **Thiếu 5 chỗ.** `symbols.rs` có 6 tool nhận `path` nhưng chỉ 2 có `description`; `search_files` có `root` trong input schema mà không có. Tôi đếm theo *số tool* (`symbols.rs ×6`) thay vì theo *vị trí thực tế trong file*, nên tự tin ghi "×6" cho cả nhóm | `infrastructure/adapters/wind-adapters/src/tools/concrete/symbols.rs:301,377,442,611`; `infrastructure/adapters/wind-adapters/src/tools/concrete/read.rs:202` |

**Bằng chứng xác nhận lỗi #3 đã sửa.** Trước khi vá: **70 lần `write_file` bị DENY**,
3 lần `read_file` bị DENY, agent không ghi được byte nào, kết thúc bằng
`no verification plan was provided`. Sau khi vá (cùng task, cùng model
`north-mini-code:free`; số đếm lấy từ `tool_operations` **lúc phút 12** của run, không
phải số cuối — container đã bị xoá nên không đọc lại được): `write_file` **ALLOW 24 /
DENY 1**, `read_file` ALLOW 10 / **DENY 0**, `edit_file` ALLOW 5, và trong container có
thật `/app/regex.txt` 246 byte cùng `/app/test_log.txt`. `arguments_json` của các lần
ghi thành công chứa đường dẫn **tương đối** (`"path":"regex.txt"`), đúng như thiết kế.

**Trial vẫn đỏ: reward 0,0** (23m46s). Verifier đọc `/app/regex.txt` và
`re.findall` ra `[]`, cần 9 ngày. File chỉ được ghi **đúng một lần** rồi đóng băng —
22 lần tinh chỉnh sau đó đều chết ở `PRECONDITION_MISMATCH`, nên test đọc phải **bản
nháp đầu tiên**. Đây là lý do đỏ, **không** phải hồi quy của lỗi path. Chi tiết ở
`docs/bench-remediation-plan.md` §3.10–3.11.

Hai loại thất bại còn lại không phải hồi quy của lỗi path: `PRECONDITION_MISMATCH` là
hành vi **đúng** của chốt chặn ghi đè, và lần `DENY` duy nhất là `path="."` — ghi vào
chính thư mục gốc, cũng đúng.

**Bài học về quy trình.** Đây là lần thứ bảy, và lần này mẫu là **con số trong ghi
chú của chính mình được viết từ trí nhớ thay vì từ grep**. Bảng tổng kết cuối phiên
trước ghi "`symbols.rs` ×6" về `description`; con số 6 là số `relativize_paths` impl
(chặt chẽ, đã kiểm bằng `grep -c`), và tôi đã mang nhầm nó sang cột `description`
mà không đếm lại. Bằng chứng đáng lẽ phải bắt được sai sót này sớm hơn — nhưng nó
chỉ xuất hiện *sau* khi chạy thật, vì tôi đã ghi "phủ hết" vào bảng tổng kết rồi
tin bảng đó.

Cách chặn: **một bảng tổng kết cuối phiên là một tuyên bố chờ kiểm chứng, không
phải bằng chứng.** Mỗi ô đếm số trong đó phải trả lời được *"bằng lệnh nào"*. Ở
đây lệnh là `grep -nE '"(path|root|cwd|paths|files|edits)": *\{ *"type": *"..." *\}'`
trên toàn bộ `src/tools/concrete/`, rồi đọc từng kết quả để phân biệt **input**
với **output** schema — phân biệt này không làm được bằng mắt, vì output schema
cũng có `path` và `root` và phải **cố ý** không ghi `description` (giá trị trả về
không phải tham số mà model điền).

## Đính chính 2026-09-28 (lần 8): bốn bảng không tồn tại, và "renderer" chỉ có một chỗ

Hai ảo giác cùng một họ, và cùng đáng lo vì chúng đọc rất tự tin.

| Tuyên bố sai | Thực tế | Nguồn |
|---|---|---|
| `wind-memory` sở hữu `memory_entries`, `evidence_links` | **Hai bảng này không tồn tại.** Không có câu `CREATE TABLE` nào trong `migrations/sqlite/*.sql` tạo ra chúng — 36 tên bảng phân biệt, không có bốn tên đã nêu. Cả hai manifest tự nói `owned_tables = []` | `agent/memory/CAPABILITY.toml:9`; `agent/skills/CAPABILITY.toml` (`owned_tables = []`); `grep -rhoi "CREATE TABLE[^(]*" migrations/sqlite/` → 36 tên |
| `wind-skills` sở hữu `skill_versions`, `skill_installations` | Như trên. Cả hai state machine sống trong RAM, không adapter nào persist | như trên |
| `ARCHITECTURE.md:195-196` liệt kê hai capability đó trong cột "Owns (schema)" | Sửa thành "(không; state machine in-memory, `owned_tables = []`)" kèm mục giải thích vì sao, thay vì xoá im lặng | `ARCHITECTURE.md:195-196` (đã sửa), giải thích ở `ARCHITECTURE.md:217-224` |
| `ARCHITECTURE.md:173` "UI: `wind-desktop::features::beta_lab` renders the exact artifact" | **Quá mạnh — không có gì render cả.** Struct view có, producer thì không | xem dưới |

**Về `beta_lab`.** Đây là ảo giác thứ tư trong cùng một thư mục, sau
`features/skills`, `features/memory` và `features/recording`. Grep
`BetaLabView|CandidateSummaryView|AcceptanceIntent|BetaAction` ngoài chính file định
nghĩa ra **đúng hai hit, đều là re-export**: `features/mod.rs:12` và `lib.rs:34`.
Không production code nào construct chúng. `ControlPlaneClient`
(`apps/desktop/src/plane.rs:15-102`) khai 16 method, không cái nào về candidate,
release hay baseline — nên không có wire shape để decode. Ba file kia đã tự ghi
tình trạng này trong doc comment từ trước; `beta_lab` thì không, và `ARCHITECTURE.md:173`
lại mô tả nó như đang chạy. Đã sửa cả hai.

Điểm cần phân biệt, vì dễ đọc ngược: **bảo đảm mà `beta_lab` nêu là thật.** "UI
không thể promote giả" không nằm ở renderer mà nằm ở
`wind-supervisor::promotion::promote` (`apps/supervisor/src/promotion.rs:147-177` kiểm
`actor.is_user()`, khớp identity, và khớp cả hai digest). Cái không có là *màn
hình* để gọi tới nó. Sửa sai theo hướng kia — xoá luôn phần bảo đảm — cũng là xoá
sự thật.

**Về "renderer".** Ba owner trước đều soi `apps/desktop/src/features/` và kết
luận sai vì giả định đó là UI. Không phải. Bằng chứng:

- `scripts/build.ps1:43` gọi `build-frontend.ps1` (chạy npm) rồi `build.ps1:65` build
  `-p wind-desktop-app --features custom-protocol`. Không có lệnh npm nào trỏ vào
  `apps/desktop`.
- `apps/desktop-app/tauri.conf.json:8-10` đặt `frontendDist: "dist"`,
  `beforeBuildCommand: npm run build`; `package.json` khai `react 19.3.0`.
- `.github/workflows/ci.yml:472` build `wind-desktop-app`; `ci.yml:481-497` đọc bytes
  của `target\release\wind-desktop-app.exe` và assert nó chứa đúng tên file hash
  `/assets/index-*.js` lấy từ `dist/index.html`. Đây là bằng chứng mạnh nhất:
  renderer đi kèm binary.
- `scripts/package-desktop.ps1` chỉ gom sidecar `wind-host` + `wind-router` rồi
  `cargo tauri build --bundles nsis` trong `apps/desktop-app`. `wind-desktop` không
  có trong danh sách.
- `apps/desktop/src/main.rs:1-12` tự mô tả là CLI: `--probe` in view ra stdout, không
  vẽ cửa sổ.

`wind-desktop` **không chết** và phần view model của nó **được dùng thật** —
`apps/desktop-app/src/core.rs:23-28` import `DeliverableView`, `MissionDraft`,
`RunTracker`, `TaskControl`… Chỉ có thư mục `features/` là phần chưa ai dùng. Đã viết
kết luận vào `docs/architecture/desktop-renderers.md` và nối từ `docs/README.md`;
`cây_thư_mục.md` cũng còn liệt kê `apps/desktop-app/ui/` (đã bị xoá ở ADR-021) nên
đã sửa luôn.

**Bài học về quy trình.** Lần này mẫu là **suy ra từ tên thư mục**. `features/` trông
như tên của một tầng UI nên cả ba owner đọc nó như UI và đếm `Beta Lab` là panel thứ
tư, mà không mở `tauri.conf.json` để xem cửa sổ thật được dựng từ đâu. Tên thư mục
không phải bằng chứng cấu trúc.

Cách chặn: trước khi kết luận "cái này là UI", trả lời **cửa sổ người dùng mở ra
được dựng từ đâu** — bằng cách tìm `frontendDist`, entry point, và lệnh build có
tham chiếu tới nó. Ở đây câu trả lời dẫn thẳng ra `apps/desktop-app` và loại trừ
`apps/desktop` ngay. Điều này cũng là lý do phần [68](#cùng-lỗi-đó-một-lần-nữa-crate-không-có-use-nghĩa-là-crate-chết)
nói "không có `use` nghĩa là chưa ai gọi" **chưa đủ**: `skills`, `memory`, `recording`
đều không có `use` mà vẫn bị gọi gián tiếp qua barrel `mod.rs`. Ở đây chúng *không*
bị gọi, nhưng phải kiểm tới tận renderer mới biết — và kiểm tới đó thì ra
`apps/desktop-app`.

## Ba lan rut lai, 2026-09-28 (audit features/recording)

| # | Tuyen ban sai | Thuc te |
|---|---|---|
| 1 | `docs/audit/inventory.py` bao `segment_ledger` khong co trong ma nguon, nen `features/CAPABILITY.toml:36` khai ten state machine bia | Sai. `SegmentLedger` co that tai `features/recording/wind-capture/src/segments/mod.rs:252`, dung production tai `src/worker/recording.rs:43,84`, va `features/ARCHITECTURE.md:68` da map dung. Nguyen nhan `found_in_capability_source: false` la script lam substring search ten snake_case trong text file `.rs` (`docs/audit/inventory.py:293-295`) — ma `segment_ledger` khong xuat hien trong file `.rs` nao. Day la **false negative cua script**, khong phai manifest stale |
| 2 | `features/ARCHITECTURE.md` va `features/README.md` mo ta mot capability khong ton tai, ca hai sai | Sai mot nua. `features/README.md:41-46` dien dat can thac va **dung**: "The Windows Graphics Capture, WASAPI and hardware encoder backends are behind the worker's ports". `compatibility.md:3-5` con trung thuc hon — tu danh dau `NOT_RUN` cho dung nhung thu chua chay (dong 14, 19, 21). Chi `features/ARCHITECTURE.md:102-103` (claim "capture chay o tien trinh rieng") va `:107` (claim "FFmpeg khoa major 8") la claim sai |
| 3 | `tests/system/recording/gates.rs` va `wp06_recording.rs` la bang chung end-to-end | Sai. 5 test trong `recording/gates.rs` can **khong gi** — store in-memory (`:35`), frame tu `fixture::frame_stream` (`:48`), `container::decode` la parser Rust thuan. 5 test trong `wp06_recording.rs` can FFmpeg that va dia that, nhung chung encode `testsrc2` (`features/recording/wind-capture/src/media/mod.rs:134-149`). Ca 10 deu la contract proof. Da chay ca hai: 10/10 xanh tren may nay voi FFmpeg 8.1.2 |

### Bai hoc cua lan nay: khai bao phu dinh phai mo doi tuong phan

Ca ba lan rut lai deu di theo **huong nghiem khac hoi thuc te** — danh gia thap chat luong tai lieu, danh gia cao muc do end-to-end cua test. Khong con so sai do doc kem, ma do khong mo doc **co che sinh ra su kien** truoc khi viet ra.

Cu the, ba duong phu dinh deu bo qua mot tang:

- `segment_ledger` "khong ton tai" → bo qua rang `inventory.py` dang substring snake_case nen khong resolve `segment_ledger` → `SegmentLedger`.
- "doc sai ca hai" → bo qua `compatibility.md`, thu tai lieu trung thuc nhat trong capability, va bo qua `README.md:41-46` noi dung backend tu xuyen sau port.
- "bang chung end-to-end" → bo qua `media/mod.rs:134-149` noi nguon hinh anh la `testsrc2`.

**Quy tac them** vao quy tac 1 o tren: khi mot ket luan la **phu dinh** ("khong co", "khong ton tai", "khong phai end-to-end"), `file:line` la bat buoc **va** phai mo them co che sinh ra ket luan do. Doc `file:line` cua ket luan chi chung minh ket luan do dung mot lan, khong chung minh ket luan do dung **lan nua**.

**Cau hoi chuan** truoc khi gui bao cao: *neu phu dinh nay sai, thi tang nao to ra?* Neu khong tra loi duoc bang `file:line`, do la phu dinh chua du chung minh — ghi la `CHUA XAC MINH` nhu quy trinh yeu cau.

## Đính chính 2026-09-28 (lần 9): một phép cộng đúng dẫn tới một kết luận quá mạnh

| # | Tuyên bố cũ | Thực tế |
|---|---|---|
| 1 | "**Tách file không giúp**, vì vấn đề là khối lượng fixture chứ không phải vị trí" (`docs/bench-remediation-plan.md:1256`) | Phép cộng 1212 > 969 **đúng**; kết luận **quá mạnh**. Nó chỉ tính cho *một* cách tách: giữ cả hai file test trong nav set và để 244 dòng fixture nằm trong một trong hai file — tức là fixture bị đếm lần thứ hai. Chưa ai thử đưa fixture ra `tests/support/mod.rs` (cargo chỉ coi `tests/*.rs` **ở cấp đầu** là test target, nên `support/mod.rs` không sinh target mới) rồi không đưa nó vào nav set. Làm vậy: `stream_invariants.rs` 969 → 596, context của case 2444 → **1675 < 2000**, cổng xanh 5/5, `wind-model` 205/0 |

Đây là **quá mạnh, không phải sai** — đúng theo quy tắc 3 ở trên. Người đọc nên giữ
nguyên phép cộng và bỏ kết luận.

### Bài học: một con số đúng không tự mang theo phạm vi

`1212 > 969` là một mệnh đề về *một cách sắp xếp file cụ thể*, được viết ra như
một mệnh đề về *không gian sắp xếp nào*. Muốn nói "cách này không đủ" thì phải
kiểm đủ các cách, hoặc phải nói rõ là "cách tôi thử không đủ". Câu hỏi chuẩn ở
đây khác câu hỏi chuẩn của phủ định ở mục trên: *con số này đang đo phạm vi nào,
và có phạm vi nào nó không đo không?*

### Cùng ngày, một lần nữa: đọc `tail` của một lệnh nhiều test binary

`cargo test -p wind-architecture-tests` chạy **7 binary riêng** và dừng ở binary
đỏ đầu tiên; `... | tail` chỉ thấy binary cuối. Tôi đã kết luận "cổng dependency
đang pass" rồi mới phát hiện nó **có** fail — phải chạy riêng
`--test dependency_direction` mới thấy. Đây là lần thứ hai trong dự án này một
lần đọc ở vị trí sai dẫn tới kết luận ngược hẳn.

**Quy tắc thêm**: với lệnh sinh nhiều test binary, không kết luận từ `tail`/`head`.
Chạy `--no-fail-fast` rồi lọc theo **tên test**, hoặc chạy từng `--test <name>`
riêng. Đây là dạng thứ hai của "tin tóm tắt": `tail` là một bản tóm tắt không tự
nói mình đã cắt mất gì.



## Đính chính 2026-10-05 (lần 10): một gate tự so với hằng số của nó, và in rằng nó khớp với tài liệu

**Tuyên bố cũ.** Hàng P0.3 trong `docs/roadmap/WIND_AGENT_V2.md` gắn nhãn
**IMPLEMENTED + GATED**, với evidence: "`scripts/check-schema-counts.py` (6 check,
EXIT=0) ... Mutation-verified 3 chiều: đổi EXPECTED → FAIL; thêm 1 index hợp lệ →
FAIL; migration hỏng → FAIL nêu đích danh file".

**Thực tế.** `scripts/check-schema-counts.py` **không bao giờ mở
`docs/roadmap/BASELINE.json`**. Trong toàn bộ file, `BASELINE.json` chỉ xuất hiện
ở một chú thích (`:6`), một chú thích (`:51`), một thông báo lỗi (`:197`), và một
f-string thành công (`:199`):

    print(f"ok: {len(tables)} domain tables, {len(indexes)} indexes -- matches docs/roadmap/BASELINE.json")

Dòng đó in **vô điều kiện**. Phép so thật là với hai hằng số `EXPECTED_TABLES = 38`
và `EXPECTED_INDEXES = 44` ở `:52-53`. Sửa `BASELINE.json` thành bất kỳ số nào
khác, gate vẫn xanh và log vẫn nói tài liệu khớp.

Nghĩa là: gate chứng minh "14 migration sinh ra 38 bảng và 44 index" — một mệnh
đề đúng. Nó **không** chứng minh "tài liệu ghi 38 và 44", dù tên hàm, thông báo
lỗi và thông báo thành công đều viết bằng giọng của mệnh đề thứ hai.

Và "mutation-verified 3 chiều" đã che đúng chỗ hỏng: một trong ba hướng là **đổi
hằng số của chính gate**. Đó là hướng mà một guard tự so với tham số của nó phải
đỏ. Hướng duy nhất có ý nghĩa — **sửa tài liệu** — thì chưa từng được thử.

**Đã sửa.** Gate nay gọi `baseline_persistence()` và đọc `persistence.domain_tables`
/ `.indexes` từ chính `BASELINE.json`; không còn bản sao. Mutation-verified lại
cả hướng tài liệu:

| mutation | kết quả |
|---|---|
| `persistence.indexes` → 48 | `[FAIL] index count is 48, as docs/roadmap/BASELINE.json records it -- got 44`, EXIT=1 |
| `persistence.domain_tables` → 39 | `[FAIL] domain table count is 39, ... -- got 38`, EXIT=1 |
| trả lại | EXIT=0 |

**Bài học (lần thứ hai trong dự án này, cùng một lớp).** Trước đây sổ này ghi
`hardcoded is_model_measurement: True` — một guard tự khẳng định điều nó không
đo. Lần này là hình thức tinh vi hơn của cùng thứ: guard **có** chạy, **có** tính
đúng số đo, và chỉ dùng sai số đó để trả lời một câu hỏi khác. Ba bài học:

1. Mutation phải biến thiên **thứ mệnh đề nói tới**, không phải tham số của
   guard. Đổi hằng số của guard là tự kiểm; sửa tài liệu là kiểm.
2. Một thông báo thành công **không được khẳng định phép so sánh chưa từng chạy**.
   Ở đây dòng in nói "matches BASELINE.json" trong khi không có dòng nào đọc file
   đó — thông báo đã tự nâng mình thành bằng chứng.
3. Nhãn `+ GATED` trong roadmap là một **mệnh đề riêng**, không phải hậu tố của
   "có viết guard". Guard chỉ gác được thứ nó thật sự so.

## Đính chính 2026-10-05 (lần 11): hai guard chưa từng chạy trên CI, và con số
`181 checked / 54 skipped` che đúng chỗ đó

**Điều đã ghi.** `evaluation/bench/runner/check_citations.py` là một gate thật,
được CI gọi tại `.github/workflows/ci.yml:309`. Nó in ra `citations checked :
181` và `skipped : 54`. Hai con số đó trông như đã đo phạm vi kiểm chứng của tài
liệu, và ai đọc roadmap cũng hợp lý kết luận rằng phần lớn trích dẫn đã được
kiểm máy.

**Thực tế, và lỗi thuộc về chính gate.** `resolve()` thử đúng một đường dẫn
repo-relative rồi tra theo **phân đoạn cuối cùng**. Docstring ở `:37-40` biện
minh cho việc bỏ qua **bare filename** (`mod.rs:21`, mười mấy crate cùng mang
tên) bằng lý do "resolving them by searching would trade a real check for an
imaginary one". Lập luận đó đúng — nhưng nó chỉ biện minh cho bare filename, còn
code thì bỏ qua một tập **rộng hơn**. `tools/pipeline/execution.rs`,
`grants/contract.rs`, `wind-evaluation/src/tasks/mod.rs`, `scheduler/lease.rs`
đều mang sẵn ngữ cảnh thư mục và chỉ trỏ tới đúng một file, song vẫn bị bỏ qua
vì khóa tra cứu chỉ nhìn tên file.

**Đo.** 21 citation bị bỏ theo kiểu này; tất cả đều giải được duy nhất; tất cả
do đó **không** được kiểm. Sau khi thêm khớp hậu tố đường dẫn: 205/33. Sau khi
chấm định thêm 13 citation mơ hồ trong roadmap: **225/20**.

**Lỗi thứ hai, nghiêm trọng hơn, và nó làm lỗi thứ nhất vô hình.** Gate chỉ in
**con số**, không in citation nào bị bỏ. Một người đọc "33 skipped" không biết
`state.rs` kia trỏ tới file nào trong bốn file cùng tên, nên cũng không thể biết
rằng cách sửa là chấm định đường dẫn. Cột số không dùng được thì không phải bằng
chứng, nó là tiếng ồn trang trí.

**Đã sửa.** `resolve_with_reason()` tra hậu tố đường dẫn trước basename, và mỗi
citation bị bỏ giờ được in kèm lý do cùng số file tranh đoạn tên đó:
`state.rs (4 files carry this bare filename)` là một chỉ dẫn, không phải một cái
nhún vai.

**Bài học.** Một số đo về *mức phủ* của chính guard là một mệnh đề cần kiểm, và
thường là mệnh đề dễ sai nhất trong tất cả mệnh đề mà guard đó nói tới.

### Phụ lục: bản thân script mutation cũng hỏng theo cách của nó

`scripts/mutation-check-citations.py` viết kỳ vọng dạng **số literal**
(`205/33`). Cả hai đúng lúc viết và cả hai vỡ ngay khi 13 citation được chấm
định hợp lệ — số đi theo là `225/20` — nên script báo **3 mutation hỏng** trong
khi guard không hỏng gì cả.

Một mutation check hỏng mỗi khi tài liệu thay đổi hợp lệ là hỏng **đúng hướng
sai**: trong một repo mà công việc chính là sửa tài liệu, đó là chuyện xảy ra
thường xuyên. Nay mọi kỳ vọng là quan hệ giữa hai lần chạy (C phải làm số
`checked` **giảm**; E phải bằng A từng byte), và dòng trỏ ra ngoài EOF cùng số
dòng mà guard phải trích dẫn đều **tính lúc chạy** từ file đích, không viết cứng.

## Đính chính 2026-10-05 (lần 12): tôi đảo ngược kết luận về `Cargo.lock`

**Điều tôi đã nói.** `git diff -- Cargo.lock` cho thấy mất mục
`[[package]] name = "wind-integration-resolve"`. Tôi gọi đó là *"a stale
regeneration, not a real change"* và thử `git checkout -- Cargo.lock` để khôi
phục. Lệnh bị chặn; tôi bỏ việc đó lại và ghi nhận là cần người dùng quyết.

**Thực tế ngược lại.** `cargo metadata --locked` **thành công** trên cây làm
việc, và báo `37` workspace member với `wind-integration-resolve` vắng mặt ở
cả `packages` lẫn `workspace_members`. Nghĩa là `Cargo.lock` trong working tree
**chính là** thứ cargo sinh ra cho các manifest hiện tại.

Và việc xoá ấy **có chủ đích**: commit `8de9241` ngày 2026-10-04 gỡ crate khỏi
`[workspace].members`, và lý do được ghi ở `architecture-debt.toml:123-134` — đó
là adapter duy nhất trong tám cái **không có caller theo bất kỳ hướng nào**, không
caller production và cũng không có `use` nào trong `tests/system/`. Nửa còn lại
ghi ở `apps/cli/src/deps.rs:503-508`: dependency gate duyệt theo workspace
member, nên mục policy cũ trở thành cấu hình không tới được.

`Cargo.lock` ở HEAD vẫn còn entry cho một package không còn thuộc workspace —
nghĩa là commit đó **chưa regenerate lock**, và diff trong working tree chính là
nửa việc còn dở, không phải rác.

**Vì sao đáng ghi.** Tôi đã suy ra kết luận từ hình dạng của diff (13 dòng bị
xoá, trông như mất mát) thay vì chạy một lệnh quyết định có sẵn. `cargo metadata
--locked` trả lời câu hỏi này trong vài giây. Đây là lần thứ ba trong dự án này
một kết luận đảo ngược sau khi mở file thật: mẫu là **tin hình dạng, đo hành vi**.

**Đã sửa.** Commit `fdb0b3a`, ghi rõ khôi phục block đó là đặt entry cho một
crate workspace không chứa — tức là đúng cái mà commit kia nhằm loại bỏ.

## Đính chính 2026-10-05 (lần 13): `ModelProfileTracker` không có call site
production nào, nên P3.3 và P3.5 chưa từng đo được gì

**Các hàng.** `docs/roadmap/WIND_AGENT_V2.md:321` (P3.3) ghi `PARTIAL —
IMPLEMENTED EMA`; `:323` (P3.5) ghi `PARTIAL — IMPLEMENTED counters`.

**Trích dẫn thì đúng.** Đây là điểm cần nói trước, vì nó làm lỗi khó phát hiện
hơn. Tôi đã mở `services/router/wind-model/src/routing/model_profile.rs` đúng
những dải mà hai hàng trỏ tới: `:335-385` là `pub fn record(...)` với
`ProfileRecord::new` và cập nhật EMA; `:105-116` và `:140-145` là `ModelOutcome`
và hai bộ đếm mẫu; `:370-374` là nhánh `Success` tăng `tool_call_samples`. Trích
dẫn không sai dòng nào. Nếu chỉ kiểm tra trích dẫn, hai hàng này sẽ đứng vững.

**Hỏng nằm ở chỗ khác: không ai nạp số liệu vào.**

    git grep -n "ProfileRecord" -- '*.rs'
      → 14 hit, TẤT CẢ nằm trong model_profile.rs hoặc test của chính nó
        (services/router/wind-model/tests/model_profile.rs)

    git grep -n "ModelProfile" -- '*.rs'   (ngoài file đó)
      → chỉ apps/desktop/src/settings.rs, và đó là một chuỗi TÊN model, không
        phải tracker

    git grep -n "impl ProfileStore" -- '*.rs'
      → đúng MỘT kết quả: model_profile.rs:237, InMemoryProfileStore
    git grep -n "SqliteProfileStore" -- '*.rs'
      → 0 hit

Nên `ModelProfileTracker` có **không call site production nào**. Một EMA chưa
từng nhận `record()` không phải là một metric đã hiện thực; nó là một metric
chưa có mẫu số. Cùng lớp đó với P2.3, mà `ci.yml:244` gắn nhãn validator là
WA02.P4 — một hàng có trước P2.3 — nên catalog có sẵn là **trạng thái đầu**, không
phải tiến độ.

**Chưa sửa ở đây.** P3.1 đang được triển khai, và nó là nơi đúng để nối dây:
làm tracker đọc từ raw event bền vững thì P3.3/P3.5 mới có thứ đứng sau. Ghi vào
sổ này trước để khi P3.3/P3.5 được chấm, việc nâng trạng thái phải trả lời câu
hỏi này chứ không phải câu hỏi "code còn đó không".

### Lần 14 — 2026-10-05: hai gate trong repo phụ thuộc vào việc có agent đang chạy hay không

**Sai:** số citation đã kiểm tra là 243. Tôi vừa đo được nó và sắp ghi vào đây.

**Đúng:** 154. 243 là số đúng khi **không có** workflow agent nào chạy.

Hai worktree của một workflow (`.claude/worktrees/wf_e4b126ad-c22-5/-6/`) là bản
checkout đầy đủ của chính repo này, nằm **bên trong** repo mà cả hai gate đang
quét. Mỗi file nguồn vì thế xuất hiện 3 lần:

  citations checked      243 -> 154   (mọi citation từng không mơ hồ trở thành
                                       "3 files carry this suffix")
  capability catalog     đỏ: "duplicate capability id 'agent'"

Điều đáng sợ không phải số tụt. Đáng sợ là **cả hai vẫn in ra một con số với vẻ
chắc chắn**: gate citation exit 0 và báo 154 như thể đó là sự thật; gate catalog
báo một xung đột manifest trông rất thật. Một gate mà kết quả phụ thuộc vào tải
việc hiện tại của máy thì không đang đo thứ gì cả.

Đã vá: `.claude` vào `PRUNE` của `check_citations.py` và vào `SKIP_DIRS` của
`generate-capability-catalog.py`, kèm phép đo trong comment; `.gitignore` ăn
`.claude/worktrees/`.

**Vì sao suýt không phát hiện:** tôi đã chạy gate này hàng chục lần trong phiên và
nó xanh mọi lần — vì suốt thời gian đó không có agent nào chạy ngang. Tín hiệu duy
nhất là con số nhảy từ 246 lên 154 giữa hai lần gọi liên tiếp mà không có lý do.
Cùng một file này đã ghi lần trước rằng `find` cho kết quả 0 rỗng vì *Permission
denied*; lần này cùng cây đó cho kết quả 3 rỗng vì *bản sao*. Cả hai đều là
traversal không ổn định, và cả hai đều ghi ra một con số trông đáng tin.

Bài học dùng chung: **một số đo phải cho cùng kết quả bất kể môi trường**. Số 243
không sai theo nghĩa nào — nó chỉ là câu trả lời cho một câu hỏi không được ghi ra,
là "lúc này có bao nhiêu agent chạy". `mutation-check-citations.py` giờ có thêm
hai mutation (F, G) tự cài bản sao rồi đòi số không được đổi, rồi tắt prune và
đòi số phải giảm — để lần sau nó tự bắt được thay vì phải nhớ.

# Features — audit sâu, bảy hạng mục sửa, và bộ quy trình audit

Trạng thái: **đã xong**. Bản chạy trên capability `features` tại commit `f6a19bd`, toàn bộ thay đổi **còn nằm trong working tree, chưa commit**. Báo cáo: [`07-features-audit.html`](07-features-audit.html) — sinh từ `docs/audit/report-template.html`, không phải HTML viết tay.

## 1. Phạm vi và cách hiểu "bỏ Unity"

Yêu cầu là "bỏ unity còn lại thực hiện hết tất cả các mục". "Bỏ Unity" có ba cách hiểu: bỏ khỏi báo cáo, bỏ khỏi phạm vi sửa, hoặc xoá crate. Không có câu hỏi nào được trả lời, nên chọn cách **không phá huỷ** và nói rõ:

- `wind-integration-unity` bị loại khỏi HTML và khỏi mọi việc sửa.
- **`features/film/unity/` trong repo nguyên vẹn** — `git status --porcelain -- features/film/unity/` trả về 0 file.
- Xoá crate cần xác nhận riêng. Không tự xoá.

Báo cáo sau khi loại Unity: **9 crate, 25.054 dòng Rust, 204 test, 34 dòng sổ rủi ro** (trước là 10 / 29.017 / 237 / 36). Số liệu trừ 3.963 LOC và 33 test của Unity.

> **Đã đảo quyết định này ở lần chạy thứ hai (2026-09-27).** Báo cáo hiện tại
> ([`07-features-audit.html`](07-features-audit.html)) **đủ 10 crate, có cả Unity**.
> Lý do: một báo cáo audit bỏ sót crate thì số liệu của nó sai, mà số sai thì mất
> hết giá trị — 9 thay vì 10 là sai về mặt sự thật chứ không phải về cách trình bày.
> `wind-integration-unity` vẫn chưa có call site production (chip `dead`) nhưng nó có
> 3.963 dòng và 33 test, và bỏ nó đi chỉ che mất một đối tượng rủi ro. Phần "loại
> Unity" ở trên giữ lại làm record của quyết định cũ, không phải trạng thái hiện tại.

Lưu ý: các số trên là **ảnh chụp tại thời điểm audit, trước khi sửa**. Sau đợt sửa, `wind-capture` tăng từ 5.514 lên 5.730 LOC. Xem mục 7 về vì sao báo cáo phải đóng dấu commit.

## 2. Bảy hạng mục mục 8 — đã thực hiện

Bảy sub-agent chạy song song, chia **theo file owner** chứ không theo crate. Tám agent tổng cộng, 0 lỗi, 389 tool call, 679k subagent token, ~23 phút.

| Hạng mục | File | Test trước → sau |
|---|---|---|
| `verify()` no-op | `desktop`, `unreal`, `capture`, `research` — `adapter.rs` | — (thêm test mới) |
| Pipe-drain 64 KiB | `blender/scripting.rs`, `unreal/discovery.rs`, `blender-plugin.rs` | blender 28 → 32 |
| Detector | `blender/pipeline.rs` | (chung blender) |
| Provenance research | `research/{report,source,fixture}.rs` | research 23 → 31 |
| Metadata | `unreal/adapter.rs`, `capture/adapter.rs` | unreal 23 → 32, capture 42 → 47 |
| Docs | `CAPABILITY.toml`, `features/README.md` (mới), `features/ARCHITECTURE.md` (mới), 3 file docs, `ai_navigation.rs`, `module_boundaries.rs` | kiến trúc 17/17 |
| CI + catalog | `ci.yml`, `capability-catalog.json` | — |

**20 file sửa: +1.835 / −160**, cộng 2 file mới.

`PipeDrain` trong `blender/scripting.rs:274-356` đã đọc tay để kiểm, không tin báo cáo agent: drain khởi động ngay lúc spawn, chỉ `join` **sau khi** child đã được reap (write end đóng), và các nhánh abort cố ý `drop` chứ không `join` — kèm comment giải thích một tiến trình cháu sống sót giữ pipe handle sẽ biến abort có thời hạn thành treo.

## 3. Hai regression do chính công việc này gây ra — đã sửa

Không agent nào được giao phạm vi sửa hai chỗ này.

**a. `tests/system/engine_recovery/gates.rs` không compile.** Agent research đổi `ReportVerifier::verify` từ 1 tham số thành 2 (`research/report.rs:188`), nhưng không được chạm `gates.rs`. Hai agent độc lập báo `error[E0061]` tại dòng 224 và 276. Đã thêm helper `captured()` và sửa cả hai call site → 6/6 pass.

**b. CI sẽ đỏ ngay lần chạy đầu.** `capability-catalog.json` nhúng nguyên văn `test_commands`, nên sửa `CAPABILITY.toml` làm nó cũ; `--check` trả về "is stale". Đã regenerate, xác nhận diff **đúng 3 dòng `test_commands`**, không gì khác.

## 4. Bằng chứng kiểm chứng

- Cả **5/5** `test_commands` trong `CAPABILITY.toml` chạy được và pass. Trước đây không cái nào chạy được vì thiếu `--features system-gates`.
- `wind-architecture-tests`: **17/17 pass**.
- Unity: **0 file** thay đổi.
- `os error 216` ở 2 test unreal là **flake build-lock** (nhiều `cargo build` song song, copy `.exe` vào temp bị chặn). Chạy lại 4 lần, 6/6 pass. Không sửa code theo một lần fail.

## 5. Việc còn treu — nằm ngoài phạm vi bảy hạng mục

Các agent báo cáo nhưng không sửa, vì ngoài danh sách file được giao.

- **`wind-capture/src/adapter.rs:251-265` — `capture_outcome()` bị đảo.** `applied == true` trả `NoEffect`, replay (`applied == false`) trả `Completed`. Cần sửa cả `capture_outcome` lẫn payload cùng lúc.
- **Không có call site production nào gọi `IntegrationAdapter::verify`.** Host gate không dùng kết quả, nên logic `verify()` mới **chưa thay đổi hành vi runtime** cho đến khi host nối vào. Đây là điểm quan trọng nhất còn treu.
- `verify()` no-op còn ở `wind-integration-vscode/src/adapter.rs`, `wind-integration-research/src/adapter.rs`, `wind-integration-host/src/process_plugin.rs:285`, `wind-integration-mcp/src/adapter.rs:84`.
- `owned_state_machines` còn tên bịa. Sửa nó kéo theo phải regenerate catalog.
- `tests/architecture/README.md:42,44` vẫn ghi "13 capability root" / "8 acceptance case" — thực tế `CAPABILITY_DOCS` là 14, `ROUTING_DOCS` là 16, `ACCEPTANCE_CASES` là 9.
- `ci.yml` dòng 8-11 chỉ liệt kê 11/26 job; không job nào có `timeout-minutes` hay `concurrency`.
- `research/src/error.rs` — code `snapshot_mismatch` mới là chuỗi trần, chưa phải biến thể `ResearchError` có kiểu.
- `SourceLedger::add` vẫn ghi đè im lặng; `SourceRef.revision` vẫn là field chết.
- Clippy có sẵn: `wind-capture/src/segments/disk.rs:422` `useless_vec`; `wind-router/src/persistence/schema.rs:308` `ts_order_key` dead code.
- Unity có **cùng bug pipe-drain, hai chỗ** (`discovery.rs:~171-197` và `~610-635`), nặng hơn vì cả hai đều không `wait()` sau `kill()`.

## 6. Một tuyên bố sai đã được rút lại

Sub-agent khẳng định `unreal/src/version.rs:52-54,148` so sánh tuple nên "5.10 < 5.9". Grep `impl Ord` / `fn cmp` trong cả hai file `version.rs` — không có match nào. Đọc `unreal/src/version.rs:25-84`: `at_least` và `supports` so `(u32,u32)` **một cách số học**, nên `(5,10) >= (5,9)` là đúng. Tuyên bố sai và bị rút lại thành correction thứ sáu trong báo cáo.

Vấn đề thật nằm chỗ khác: `parsed()` dùng `unwrap_or(0)`, nên version không parse được thành `(0,0)`, `supports()` trả false, tức chẩn đoán nhầm thành "engine quá cũ" thay vì "không đọc được version".

Toàn bộ sáu correction nằm ở [`docs/audit/correction-log.md`](../correction-log.md).

## 7. Bộ quy trình audit

Vì số liệu trôi ngay sau khi sửa, định nghĩa "test" mơ hồ, và sáu tuyên bố sai, lần audit này được đóng gói thành bộ dùng lại được cho **cả 20 capability**, không riêng `features`. Xem [`docs/audit/README.md`](../README.md).

| File | Vai trò |
|---|---|
| `checklist.md` | 9 mục, dạng câu hỏi kèm cách lấy bằng chứng và tiêu chí đủ |
| `correction-log.md` | Kỷ luật rút lại tuyên bố sai + sáu lần rút lại thật |
| `report-template.html` | Mẫu báo cáo; mọi số từ một khối JSON duy nhất |
| `inventory.py` | Script suy ra số liệu |
| `template-check.js` | Kiểm template bằng DOM tối thiểu |

Số liệu cây `features` theo cách đếm của script: **10 crate** (9 trực tiếp + `intelligence` lồng ở `features/coding`), **30.516 LOC**, **269 unit test**, **16 gate test**. Con số 10 crate thay vì 9 là do capability lồng — báo cáo HTML cũ đếm 9 và không tính `wind-code-intelligence`.

Script xác nhận **5/7 state machine khai trong manifest không tồn tại trong code** (`capture_session`, `research_provenance`, `segment_ledger`, `unity_bridge_recovery`, `unreal_bridge_recovery`); chỉ `encoder_selection` và `interaction_lease` có thật.

Kiểm chứng: template render 10/10 kiểm tra; `inventory.py` chạy được trên nhiều capability với đường lỗi đúng; catalog up to date; test kiến trúc 17/17.

### Ba chỗ sai trong lúc làm bộ quy trình

1. **`docs/audit/` không rỗng.** `ls` không đệ quy nên kết luận nhầm là trống. Thực tế đã có `2026-09-26/` với 7 file — đúng quy ước định đặt ra như mới.
2. **Lặp lại đúng correction số 1.** Thấy `wind-code-intelligence` không có trong `crates` của `features/CAPABILITY.toml`, kết luận nó không có chủ sở hữu. Sai — nó thuộc capability lồng `intelligence` ở `features/coding`, phân lớp cố ý để không đảo chiều phụ thuộc. Script bản đầu báo 249 unit test, đo tay ra 269; chênh đúng 20, bằng số test của crate bị bỏ sót.
3. **Handler bộ lọc trong template dựa vào `this`**, chỉ đúng khi trình duyệt tự bind. Đã đóng gói rõ element thay vì dựa vào `this`.

### Hai quyết định tự chốt

Không câu hỏi nào được trả lời. Hai quyết định này dễ gỡ:

- **Không tạo builtin skill Rust** tại `agent/skills/builtin/audit/`. Đó là bề mặt sản phẩm có test gate; yêu cầu đã chọn là bộ tài liệu. Ghi thành bước kế tiếp trong README.
- **Có thêm script** thay vì đếm tay. Lý do cụ thể: `capability-catalog.json` stale vừa xảy ra đúng vì không có gì tính lại.

## 8. Chưa làm

Cập nhật 2026-09-27, sau khi báo cáo được sinh lại.

- Chưa nối `--check` của `inventory.py` vào CI — chưa biết commit inventory cho capability nào.
- **Còn tồn đọng thật:** trong `07-features-audit.html`, tám crate trên mười có chip
  `dead` — nằm trong `[dev-dependencies]` của `wind-runtime`, không có call site
  production nào. Bản thân báo cáo không sửa được việc này; nó chỉ ghi tên đúng
  những crate đó.
- Báo cáo không sinh lại được từ một checkout sạch: `render-report.py` cần
  `audit-raw.json`, mà file đó chỉ tồn tại trong journal của workflow audit. Payload
  đã nằm sẵn trong HTML nên bản đã commit vẫn đúng; chỉ là quy trình *sinh lại* thì
  phải chạy lại workflow.

### Đã xử lý

- ~~Báo cáo `features-audit-2026-09-26.html` ở gốc repo~~ → đã xoá (file chưa được
  git track, nên không mất lịch sử) và thay bằng `docs/audit/2026-09-26/07-features-audit.html`.
- ~~`index.html` có `<!DOCTYPE html>`/`<head>` lặp hai lần~~ → đã sửa, kiểm cả 7 file
  HTML trong thư mục đều có đúng một `<!DOCTYPE html>`, một `<head>`, một `</html>`.
- ~~`core-optimization-proposals.md` chưa git track~~ → đã đưa vào commit.
- ~~Chưa commit gì~~ → đã tách hai commit: code trước, doc sync sau.

# Audit capability — quy trình

Trạng thái: bộ quy trình dùng lại được cho **bất kỳ capability tree nào** trong repo. Bản mẫu đầu tiên chạy trên `features` ngày 2026-09-26.

Bộ quy trình này trả lời câu hỏi: soi một nhánh cây thì làm gì, theo thứ tự nào, và bằng chứng nào thì coi là xong. Nó **không** thuộc capability nào và không tự sinh phát hiện — phần đó là việc của người hoặc agent audit.

Repo có 20 capability manifest. Quy trình này chạy được trên tất cả, không riêng `features`.

## Sáu bước

| # | Bước | Xem |
|---|---|---|
| 1 | Chắc catalog không stale | `python scripts/generate-capability-catalog.py --check` |
| 2 | Lấy số liệu nền | `python docs/audit/inventory.py --capability <id>` |
| 3 | Đi tuần tự 9 mục | [checklist.md](checklist.md) |
| 4 | Ghi đính chính ngay khi sai | [correction-log.md](correction-log.md) |
| 5 | Điền dữ liệu vào template, xuất bản | [report-template.html](report-template.html) |
| 6 | Chạy checklist cuối trước khi chốt | mục *Kiểm trước khi xuất bản* trong checklist |

Bước 1 đi trước vì mọi số suy ra từ catalog đều đúng hơn khi catalog đúng.

## File

| File | Vai trò |
|---|---|
| [checklist.md](checklist.md) | 9 mục, dạng câu hỏi kèm cách lấy bằng chứng và tiêu chí đủ |
| [correction-log.md](correction-log.md) | Kỷ luật rút lại tuyên bố sai, kèm sáu lần rút lại thật của lần audit `features` |
| [report-template.html](report-template.html) | Mẫu báo cáo; mọi số đến từ một khối JSON duy nhất |
| [inventory.py](inventory.py) | Script suy ra số liệu: crate, LOC, test, state machine, `test_commands` |
| [template-check.js](template-check.js) | Kiểm template render đúng bằng DOM tối thiểu, không cần trình duyệt |

## Dùng ở công cụ nào

Quy trình viết trung tính về công cụ: toàn bộ nằm trong các file Markdown và script, không có phụ thuộc vào một agent harness nào.

| Công cụ | Cách gọi |
|---|---|
| Claude Code | Skill `capability-audit` — `/capability-audit features` |
| Codex | Đọc `AGENTS.md` ở gốc repo, rồi làm theo checklist |
| WindAgent | Đọc `docs/audit/README.md` như một tài liệu bình thường; nó không cần skill runtime |
| Người | Mở `checklist.md` và làm tuần tự |

Skill `repo-tour` ở `agent/skills/builtin/` là **skill runtime** của WindAgent — có `manifest.toml`, `provenance.json`, schema và fixture, và bị test gate kiểm tra. Quy trình audit không phải thứ đó: nó không gọi tool qua grant, không sinh executable, và chưa có runtime nào nối tới. Xem *Bước kế tiếp* bên dưới.

## Số liệu

`inventory.py` bám đúng quy ước của `scripts/generate-capability-catalog.py`: exception riêng, `error:` ra stderr kèm exit 1, `[audit]` ra stdout, và cờ `--check`.

```text
python docs/audit/inventory.py --capability features
python docs/audit/inventory.py --capability features --out inventory.json
python docs/audit/inventory.py --capability features --check --out inventory.json
```

Bốn quy tắc đếm được ghi rõ trong docstring, vì "LOC" và "số test" nếu không định nghĩa thì hai lần audit ra hai con số khác nhau mà cả hai đều trông đúng:

- `loc` — dòng vật lý của `**/*.rs`, tính cả trống và chú thích
- `code` — `loc` trừ dòng trống và dòng chỉ có `//`
- `unit_tests` — `#[test]` / `#[tokio::test]` **bên trong** crate
- `gate_tests` — `#[test]` trong file mà `test_commands` chỉ tới qua `--test <name>`

`gate_tests` tách riêng vì chúng nằm ở crate khác (`wind-runtime` cho system gate), không cộng vào `unit_tests`. Ở `features`: 269 unit test trong crate, 16 gate test ở ngoài. Gộp lại thành 285 sẽ vừa khớp grep thô vừa sai nghĩa.

### Capability lồng

Một `root` có thể chứa capability khác. `features` giữ trực tiếp 9 crate và chứa thêm `intelligence` ở `features/coding` với 1 crate — tổng 10. Script phủ cả cây con và báo tách `direct_crates` với `nested_capabilities`.

Số đếm theo capability mà bỏ qua capability lồng thì **tệ hơn không có số**, vì nó trông có vẻ đã kiểm. Trường hợp này đã xảy ra: bản đầu tiên của script báo 249 unit test, đo tay ra 269. Chênh đúng 20, bằng số test của crate bị bỏ sót.

### `--check` trong CI

Script có `--check` nhưng **chưa** được nối vào CI. Nối thì thêm một job cạnh `ci-catalog`, và chỉ có nghĩa nếu có file inventory đã commit cho từng capability. Chưa làm vì chưa biết bạn muốn commit inventory cho capability nào.

## Bước kế tiếp

1. **Đóng gói thành builtin skill WindAgent** tại `agent/skills/builtin/audit/1.0.0/` theo format `repo-tour`. Cần `manifest.toml` khai `required_tools` và `schemas/`, `provenance.json`, `tests/fixture.json`, và phải pass `wind-skills` manifest gate. Đây là quyết định sản phẩm, chưa tự làm.
2. **Nối `--check` vào CI** sau khi chốt capability nào có inventory commit.
3. **Bắt doc link.** Repo không có link checker cho `docs/`; chỉ `ai_navigation.rs` kiểm 16 tài liệu routing. `docs/README.md` và cross-link ADR hiện không được canh gì cả.

## Vì sao có bộ này

Lần audit `features` hôm 2026-09-26 sai sáu tuyên bố, cả sáu đều do chuyển tiếp từ sub-agent mà không mở file kiểm lại. Chi tiết và bài học ở [correction-log.md](correction-log.md). Bộ quy trình này tồn tại để lần sau không lặp lại: bắt buộc `file:line`, bắt buộc đóng dấu commit, bắt buộc số liệu đến từ một nguồn.

Quy ước đặt báo cáo audit theo thư mục ngày: `docs/audit/YYYY-MM-DD/NN-slug.html` cộng một `index.html`. Các báo cáo cũ đã được gỡ; xem lịch sử Git khi cần đối chiếu.

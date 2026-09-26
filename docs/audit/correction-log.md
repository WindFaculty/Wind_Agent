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

# Audit capability — checklist

Trạng thái: bộ quy trình dùng được cho **bất kỳ** capability tree nào trong repo. Bản mẫu đầu tiên chạy trên `features` (2026-09-26). Quy trình không thuộc capability nào; nó đọc `docs/architecture/capability-catalog.json`.

Checklist này viết cho một người hoặc một agent đang soi một nhánh cây. Nó mô tả **câu hỏi cần trả lời** và **cách lấy bằng chứng**, không mô tả kết quả — kết quả thuộc về báo cáo của ngày cụ thể.

Mỗi mục có ba phần: **Hỏi** (câu hỏi), **Bằng chứng** (lệnh lấy số), **Đủ** (tiêu chí chấp nhận). Mục nào không đạt "Đủ" thì ghi vào mục 6 (sổ rủi ro), không ghi vào mục 4.

## Trước khi bắt đầu

```text
python scripts/generate-capability-catalog.py --check      # catalog phải up to date
python docs/audit/inventory.py --capability <id> --out <file>.json
```

Nếu catalog stale thì mọi số suy ra từ nó đều stale. Chạy generator trước, không phải sau.

## 1. Đính chính

**Hỏi.** Trong lúc audit, có tuyên bố nào phải rút lại không? Tuyên bố đúng lúc nào, sai ở đâu, và vì sao?

**Bằng chứng.** Mỗi lần đọc code để kiểm một tuyên bố, ghi lại `file:line` đã đọc. Khi phát hiện sai, không xoá tuyên bố cũ — thêm một mục đính chính nói rõ cái cũ sai ở đâu.

**Đủ.** Mỗi tuyên bố trong báo cáo truy được về ít nhất một `file:line` đã thực sự mở đọc. Mỗi lần rút lại có lý do, không chỉ có "sửa lại". Xem [correction-log.md](correction-log.md).

Bằng chứng mẫu: một sub-agent khẳng định `unreal/src/version.rs` so sánh phiên bản dạng tuple nên "5.10 < 5.9". Đọc file cho thấy `at_least` so sánh `(u32, u32)` một cách số học, nên `(5,10) >= (5,9)` là đúng — tuyên bố sai. Vấn đề thật nằm chỗ khác: `unwrap_or(0)` biến một phiên bản không parse được thành `(0,0)`, khiến lỗi bị chẩn đoán nhầm thành "engine quá cũ" thay vì "không đọc được phiên bản".

## 2. Cây capability

**Hỏi.** Nhánh này gồm những capability nào, lồng nhau ra sao, và dependency chạy theo hướng nào?

**Bằng chứng.**

```text
python -c "import json;d=json.load(open('docs/architecture/capability-catalog.json'));[print(c['id'],'->',c['root'],len(c['crates']),'crates') for c in d['capabilities'] if c['root'].startswith('<root>')]"
```

**Đủ.** Vẽ được cây mà **mọi crate trong `root` đều xuất hiện đúng một lần**. Cần chú ý capability lồng: `features` giữ 9 crate trực tiếp, cộng `intelligence` lồng ở `features/coding` với 1 crate nữa. Đếm riêng hai phần thì dễ ra số thiếu — xem `totals.direct_crates` và `totals.nested_capabilities` trong inventory.

Nếu một crate dưới `root` xuất hiện ở **không** capability nào, đó là phát hiện mức cao: crate không có chủ sở hữu.

## 3. Bản đồ crate và tình trạng nối

**Hỏi.** Mỗi crate làm gì, và nó có thực sự chạy trong sản phẩm không?

**Bằng chứng.** `crates[]` trong inventory cho `loc`, `code`, `unit_tests`. Tình trạng nối phải tra tay, không có script nào đo được:

| Chip | Nghĩa | Kiểm bằng |
|---|---|---|
| `live` | Đã nối vào runtime đóng gói | Có mục trong registry composition của app, không phải chỉ import |
| `wired` | Chỉ nối bằng đường dẫn file | Chuỗi đường dẫn hoặc config trỏ tới, không có registration |
| `dead` | Chỉ có test | Không có call site production nào |

**Đủ.** Mỗi crate có đúng một chip, và chip đó kèm `file:line` của bằng chứng. Từ vựng này có tải trọng thật — đừng dùng chip để mô tả "có vẻ ổn".

Với `verify()` và các trait SDK: kiểm có **call site production nào gọi tới không**. Adapter có `verify()` trả `Completed` mà host gate không bao giờ đọc kết quả thì logic đó chưa thay đổi hành vi runtime cho dù test của nó xanh.

## 4. Phát hiện theo crate

**Hỏi.** Trong từng crate, điều gì đáng giữ và điều gì đáng sửa?

**Bằng chứng.** Một card mỗi crate: đường dẫn, chip, số liệu, tóm tắt một đoạn, rồi các phát hiện. Mỗi phát hiện có mức (`crit` / `high` / `good`) và `file:line`.

**Đủ.** Mọi crate trong mục 2 đều có card. Không có crate nào bị bỏ sót — kể cả crate nhìn có vẻ không liên quan.

## 5. Chủ đề xuyên vùng

**Hỏi.** Có mẫu nào lặp lại ở nhiều crate không? Một lỗi lặp ở ba chỗ là một lỗi, không phải ba.

**Bằng chứng.** Soi các điểm dễ lặp:

- tiến trình con: pipe có được đọc song song không (xem mục dưới);
- so sánh phiên bản: có `impl Ord` thật hay chỉ so chuỗi/tuple thủ công;
- giá trị mặc định: `unwrap_or(0)` có biến lỗi parse thành giá trị hợp lệ không;
- `owned_state_machines` khai trong manifest có tồn tại thật trong code không.

**Bằng chứng mẫu — deadlock 64 KiB.** Pipe trên Windows có bộ đệm hữu hạn. Một tiến trình con ghi vượt ngưỡng sẽ kẹt trong `write` và không bao giờ thoát; vòng lặp poll `try_wait` mà không ai đọc pipe thì treo đúng một tiến trình đã xong việc. Dấu hiệu trong code: `Stdio::piped()` cộng `try_wait()` mà không có thread đọc. `blender/scripting.rs` đã vá bằng `PipeDrain`; kiểm các crate khác cùng mẫu.

Một state machine khai mà không tìm thấy trong code là ứng viên tên bịa. Script báo việc này:

```text
python docs/audit/inventory.py --capability <id> | python -c "import json,sys;[print(m['owner'],m['name']) for m in json.load(sys.stdin)['owned_state_machines'] if not m['found_in_capability_source']]"
```

## 6. Sổ rủi ro

**Hỏi.** Những gì còn treu, xếp theo mức, mỗi mục truy được về đâu?

**Bằng chứng.** Bảng, mỗi dòng: số thứ tự, mức, vấn đề, `file:line`. Mức:

| Mức | Nghĩa |
|---|---|
| `crit` | Sai hành vi hoặc mất dữ liệu; sửa trước mọi thứ khác |
| `high` | Đúng hôm nay, dễ hỏng ngay khi ai đó chạm vào |
| `med` | Lệch quy ước, chi phí thấp khi sửa |
| `good` | Điểm mạnh cần giữ, ghi để ngăn người sau xoá nhầm |

**Đủ.** Mọi mục không đạt "Đủ" ở mục 1–5 đều có trong đây. Số "rủi ro cao" **suy ra từ bảng**, không gõ tay.

## 7. Điểm mạnh cần giữ

**Hỏi.** Cái gì đang đúng và dễ bị người sau phá vỡ vì tưởng là thừa?

**Bằng chứng.** Mỗi điểm mạnh có `file:line` và một câu giải thích vì sao nó quan trọng.

**Đủ.** Có ít nhất một. Mục này không phải phần khoe — nó là chốt chặn để người sau không dọn nhầm.

## 8. Thứ tự đề xuất

**Hỏi.** Nếu chỉ làm được một việc, làm việc nào?

**Bằng chứng.** Danh sách đánh số, mỗi mục là một thay đổi cụ thể đủ để giao cho người khác làm, kèm file cần sửa.

**Đủ.** Mỗi mục gọi được tên file và kiểu việc. Mục nào chỉ nói "cải thiện X" thì chưa đủ.

Thứ tự ưu tiên: lỗi sai hành vi → lỗi dễ hỏng → nợ tài liệu → tuỳ chọn.

## 9. Phương pháp

**Hỏi.** Ai đã soi, bằng gì, và giới hạn ở đâu?

**Bằng chứng.** Số sub-agent, số tool call, các lệnh đã chạy. Nêu rõ **không** soi gì.

**Đủ.** Có mục "Giới hạn" liệt kê cái bị bỏ qua. Một audit không nói giới hạn của nó thì đang phóng đại.

Bắt buộc đóng dấu **commit SHA** trên báo cáo. Số liệu đổi ngay khi có sửa — báo cáo ghi `wind-capture` 5.514 LOC thì sau một đợt sửa adapter là 5.730. Không có SHA thì đọc giả không biết con số nào còn đúng.

## Kiểm trước khi xuất bản

```text
python scripts/generate-capability-catalog.py --check
python docs/audit/inventory.py --capability <id>
git rev-parse --short=12 HEAD
```

- Số trong báo cáo khớp inventory. Lệch thì một trong hai sai.
- Không mục nào trong mục 4 thiếu crate so với mục 2.
- Mọi dòng sổ rủi ro có `file:line`.
- Mọi tuyên bố đã rút lại có mục đính chính tương ứng.
- Báo cáo mở được, đọc được ở cả nền sáng và nền tối.

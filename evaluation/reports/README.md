# `evaluation/reports/` — báo cáo đọc được

Thư mục này là **báo cáo dành cho người đọc**. Số gốc và identity nằm ở
[`../baselines/`](../baselines/); ở đây chỉ có phần diễn giải kèm con số.

Roadmap V2 đặt convention này ở `docs/roadmap/WIND_AGENT_V2.md:236-237`.

## Quy tắc viết

Mỗi báo cáo phải trả lời được, không cần đọc file JSON:

1. **Instrument nào**, và nó trả lời câu hỏi gì. (Hai instrument không gộp.)
2. **Coverage bao nhiêu trên tổng nào** — `30/33`, và *ba fixture nào bị loại vì
   sao*. Coverage 100% là một tuyên bố; 30/33 là một tuyên bố khác.
3. **Raw numerator/denominator**, không chỉ rate. `4/30` và `13.3%` là cùng một
   sự kiện, nhưng chỉ một trong hai chịu được nối tiếp với một lần đo khác.
4. **Khoảng tin**, và nó có tách được hai số đang bị so không.
5. **Task nào đỏ**, theo id. Task đỏ là thứ đáng đọc nhất trong cả báo cáo.
6. **Những gì số này không nói.** Model nào, provider nào, cấu hình nào, và những
   caveat mà pass rate không thể hiện (xem `config/providers.kira-mimo.toml`).

## Không được viết

- Số không có `identity.json` đi kèm.
- Số của `runtime` đặt cạnh số của `agent` như hai dòng của cùng một bảng so
  sánh.
- Từ `đạt` (pass) diễn giải thành `giỏi`. Một pass rate trên 30 task nhị phân là
  một ước lượng, và `summary.json` luôn kèm khoảng Wilson 95% để nhắc rằng nó
  là ước lượng.
- `đã chạy gate` khi gate chỉ được *bỏ qua* vì thiếu cờ. Run bị từ chối ở bước
  preflight là **không có số**, không phải số 0.

## Danh sách

| file | instrument | model | trạng thái |
|---|---|---|---|
| _(chưa có)_ | — | — | P1.5 đang chờ bước đo; xem roadmap |

Báo cáo chỉ được tạo sau khi có `*-summary.json` tương ứng trong
`evaluation/baselines/p15/`. Một báo cáo không có số đo đi cùng là một tuyên bố
không có bằng chứng — đúng thứ mà `docs/audit/correction-log.md` ghi lại đã xảy
ra sáu lần.
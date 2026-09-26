---
name: capability-audit
description: Soi một capability tree (features, core, runtime, agent, services…) và viết báo cáo audit có bằng chứng. Dùng khi người dùng yêu cầu audit, đánh giá kiến trúc, rà soát chất lượng, hoặc lập sổ rủi ro cho một nhánh cây. Không dùng cho một câu hỏi về file cụ thể.
---

# Audit capability

Soi một capability tree trong WindAgent và xuất báo cáo có bằng chứng truy được về từng dòng.

Quy trình đầy đủ nằm trong repo. Skill này chỉ nói cách khởi động, không lặp lại nội dung — nếu bạn bỏ qua `docs/audit/` thì sẽ làm lại đúng những lỗi mà nó sinh ra để chặn.

## Khi nào dùng

- "Audit phần `features`", "đánh giá kiến trúc crate này", "soi xem chỗ nào yếu".
- Lập sổ rủi ro cho một nhánh cây.
- Chuẩn bị đợt refactor lớn và cần biết chỗ nào đang yếu.

## Khi nào không dùng

- Người dùng hỏi về một file hay một hàm cụ thể — đọc file và trả lời.
- Người dùng muốn sửa một lỗi đã biết — sửa luôn, không cần audit.
- Cây chưa từng được soi và người dùng chỉ muốn phần tổng quan — `repo-tour` skill hợp hơn.

## Trình tự

1. **Đọc `docs/audit/README.md`** trước. Nó nêu sáu bước và chỗ của từng file.
2. **Đọc `docs/audit/checklist.md`**. Đây là kịch bản soi, theo đúng thứ tự 1→9.
3. **Chạy `python scripts/generate-capability-catalog.py --check`.** Catalog stale thì mọi số suy ra từ nó đều sai.
4. **Chạy `python docs/audit/inventory.py --capability <id>`** để có số nền. Không tự đếm tay — xem mục *Số liệu* trong README vì sao "LOC" và "số test" mơ hồ sẽ ra hai con số khác nhau.
5. **Đi tuần tự 9 mục trong checklist.** Mỗi mục có sẵn câu hỏi, cách lấy bằng chứng, tiêu chí đủ.
6. **Fan-out nếu cây lớn.** Xem mục *Fan-out* bên dưới.
7. **Ghi đính chính ngay khi phát hiện sai** — theo `docs/audit/correction-log.md`. Không đợi tới cuối.
8. **Điền dữ liệu thật vào `docs/audit/report-template.html`**, đổi `<title>`, lưu vào `docs/audit/YYYY-MM-DD/NN-slug.html` cùng một `index.html`.
9. **Chạy mục *Kiểm trước khi xuất bản*** trong checklist. Không bỏ.

## Fan-out

Khi capability có nhiều crate, chạy nhiều sub-agent song song. Ba quy tắc bắt buộc:

- **Chia owner theo file, không chia theo crate.** Hai agent cùng một crate nhưng khác file vẫn an toàn; hai agent cùng file thì hỏng.
- **Cấm `git add` / `commit` / `push` / `checkout` / `stash`.** Working tree thường có hàng trăm file sửa sẵn, `stash` rất dễ hỏng. Chỉ sửa file được giao.
- **Cho agent quyền báo cáo thay vì sửa file ngoài danh sách.** Đổi public signature lan sang file đã có thì phải nêu ra, không tự sửa lặng lẽ.

Sau khi xong, **tự chạy lại** các lệnh gate thay vì tin báo cáo của agent.

## Về sub-agent

Đây là nơi dễ sai nhất. Sáu tuyên bố sai trong audit `features` ngày 2026-09-26 đều do tin tóm tắt của sub-agent mà không mở file kiểm lại.

- Mọi `file:line` do sub-agent đưa phải được **mở đọc lại** trước khi vào báo cáo.
- Tuyên bố "không có X" cần bằng chứng phủ định: grep phải trả về rỗng, không phải "tôi không thấy".
- Đếm khác kỳ vọng thì **nghi vấn công thức đếm trước, nghi vấn phạm vi trước** — đừng vội sửa số cho khớp. Số lệch là triệu chứng.

## Giới hạn

- Không suy ra "an toàn" từ "chưa thấy lỗi". Thiếu bằng chứng phải ghi là thiếu bằng chứng.
- Mục 9 phải nêu rõ **không** soi gì. Audit không nói giới hạn của nó thì đang phóng đại.
- Báo cáo phải đóng dấu **commit SHA**. Số liệu đổi ngay khi có sửa — không có SHA thì đọc giả không biết con số nào còn đúng.

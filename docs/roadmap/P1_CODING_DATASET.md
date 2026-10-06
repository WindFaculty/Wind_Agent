# Dataset sửa hàm Python cho P1

Phiên bản `python-function-repair-v1`, oracle `coding-repair-v1`. Cây dữ liệu thực là
`evaluation/tasks-coding/`; receipt và digest từng file nằm ở
`evaluation/bench/tasks-coding.manifest.json`.

Có **30 task**, mỗi task có một `solution.py` bị bug và **6 case host**, tổng 180 case.
Task bao phủ biên số học, khoảng và interval, chuẩn hóa chuỗi, parsing, aggregate,
thứ tự list, cửa sổ, dictionary lồng nhau và state transition. Đây là benchmark
**sửa hàm Python thuần qua file**, chưa đại diện sửa repository Rust, refactor nhiều
file, chạy build/test trong agent hoặc editor acceptance.

| Split | Số task | Quy tắc |
|---|---:|---|
| DEVELOPMENT | 24 | `sha256(task_id)[:8] % 100 < 60` |
| REGRESSION | 4 | bucket từ 60 đến 84 |
| HOLDOUT | 2 | bucket từ 85 đến 99 |

Đây là số thực từ ID đã pin, không phải tỷ lệ mục tiêu 60/25/15. Holdout nhỏ nên
uncertainty lớn; không đổi ID/split sau khi thấy kết quả hoặc tuning theo holdout.

Expected cases được khai tường minh trong generator, không tính từ reference.
Preflight chạy seed và reference độc lập trong process riêng: seed phải FAIL,
reference phải PASS trên mọi task. Oracle không dùng văn bản trả lời của model
làm điểm; model phải sửa file thực qua Wind runtime. Grader host đọc file cuối
turn, trả boolean và số check đã thực hiện. Thiếu telemetry, lỗi provision/grader
và provider outage không được đổi thành agent FAIL hoặc score 0.

Workspace của agent chỉ nhận seed và cấu hình runtime. Không copy oracle,
reference, cases hoặc source repository. Agent `coder` được giới hạn `fs.read`,
`fs.write`; process/network tool không được cấp. Policy benchmark được ghi trong
identity; hard deny vẫn giữ. Root của oracle bị xóa khỏi môi trường Wind child.

Grader chỉ nhận tập con Python theo AST allowlist, không phải sandbox cho Python
tùy ý. Không import, I/O, reflection, class, decorator, annotation, while hay gọi
hàm đệ quy. Child chạy isolated `-I -S`, không có API key trong môi trường, timeout
4 giây và memory cap 256 MiB. Windows dùng Job Object trước khi gửi source vào
stdin; không gắn được job là host error. Linux dùng rlimit. Cạn tài nguyên do
candidate là FAIL; không khởi chạy được grader là lỗi instrument.

Các guard cục bộ và receipt nằm ở `evidence/v2_execution/checks/`:
`p1-coding-oracle`, `p1-coding-harness`, `p1-coding-runtime`,
`p1-coding-admission`, `p1-kira-coding-preflight`. Guard runtime dùng mock, không
chứng minh năng lực model. Một nhánh symlink thật chưa được kiểm trên Windows
vì thiếu quyền tạo symlink; các nhánh traversal khác đã chạy.

Lệnh tái kiểm:

```text
rtk proxy python -X utf8 scripts/generate-p1-coding-fixtures.py --check
rtk proxy python -X utf8 evaluation/bench/runner/check_coding_repair.py
rtk proxy python -X utf8 scripts/run-p1-kira-baseline.py --instrument coding --dry-run
rtk proxy python -X utf8 scripts/run-p1-kira-baseline.py --instrument coding --workers 2
```

Hosted CI đã được người dùng miễn. Không gộp campaign KiraAI với Ling/OpenRouter,
không coi dry-run hoặc oracle 30/30 là score agent. Baseline chỉ được nhận khi đủ
ba repeat cùng identity, coverage 100%, request vật lý thật trên từng task, raw
artifact/process receipt hợp lệ và uncertainty được báo theo từng repeat.

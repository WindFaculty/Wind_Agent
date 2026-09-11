# SP-02 — Process tree, job ownership và cleanup

Trạng thái: **hoàn thành, 5/5 case pass**. Owner: kỹ sư Windows/process. Ngày chạy: 2026-09-11.

- Mã: `spikes/SP-02-process-tree/` (`cargo run --offline -p sp02-process-tree --bin sp02-process-tree`).
- Evidence: `spikes/SP-02-process-tree/evidence/run.json`.
- Máy: Windows 11 25H2, non-admin.

## 1. Câu hỏi cần trả lời

1. Làm sao biết và dừng **toàn bộ process tree** do một run sở hữu, kể cả cháu/chắt?
2. Khi host/runtime chết đột ngột, process con có bị bỏ mồ côi không?
3. Hai run song song có thể hủy độc lập không?
4. Timeout kill có đáp ứng SLA cleanup?

## 2. Cách kiểm chứng

Mỗi run dùng một **Job Object** với `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; process
gốc được tạo `CREATE_SUSPENDED`, gán vào job, rồi `ResumeThread` để loại bỏ race
"con sinh cháu trước khi vào job". Cây được tạo 4 tầng (`sp02-tree-child` tự spawn
đệ quy, tầng cuối sleep 1 giờ). Danh sách PID lấy từ Toolhelp snapshot theo chuỗi
parent→child.

| Case | Thao tác | Kết quả đo |
|---|---|---|
| T1 | `TerminateJobObject` cây 4 tầng | tree_size=4, tất cả chết, cleanup trong ≤30 ms (poll) |
| T2 | `CloseHandle(job)` mô phỏng host crash | tree_size=5, tất cả chết ngay khi handle cuối đóng |
| T3 | 2 run, 2 job; kill job A | cây A chết, cây B còn nguyên 4 process; sau đó kill B sạch |
| T4 | chờ timeout 1.5 s rồi kill | 4 process còn sống trước kill, chết toàn bộ, kill trong ≤30 ms |
| T5 | quét toàn hệ thống sau các case | 0 `sp02-tree-child.exe` sống sót |

## 3. Kết luận

1. **Job Object là cơ chế đúng cho process ownership trên Windows**: con/cháu sinh sau khi vào job tự động thuộc job; kill theo job dừng cả cây.
2. **KILL_ON_JOB_CLOSE bảo vệ trường hợp host crash**: khi runtime chết, handle job đóng, toàn bộ cây bị dừng — không cần cleanup code chạy kịp.
3. **Hủy run độc lập** đạt yêu cầu UC-06 và invariant 72/93: một run một job, hủy run A không ảnh hưởng run B.
4. **Thứ tự bắt buộc**: tạo suspended → assign job → resume; nếu assign sau resume có cửa sổ race để cháu thoát job.
5. Cleanup thực tế dưới ngưỡng đo (≤30 ms), thỏa SLA 5 s trong `mvp-acceptance.md`.

## 4. Giới hạn và việc còn lại

- Chưa test process cố tình `CREATE_BREAKAWAY_FROM_JOB` (cần cấu hình `JOB_OBJECT_LIMIT_BREAKAWAY_OK` mới thoát được); sandbox phải cấm breakaway và test ở G04.
- Chưa test process chạy dưới user/token khác, elevated, hoặc service session.
- Chưa test job nested (job lồng job) và giới hạn memory/CPU của job.
- Job accounting (`QueryInformationJobObject` ActiveProcesses) chưa dùng để đối chiếu; nên dùng khi triển khai.
- Pid reuse khi enumerate bằng snapshot cần kèm thời điểm tạo process nếu dùng làm audit.

## 5. Ảnh hưởng ADR

- ADR-010 (Windows process/sandbox): chốt Job Object per run, `KILL_ON_JOB_CLOSE`, tạo suspended + assign + resume; cấm breakaway.
- ADR-007 (tool execution/side effect): attempt ledger liên kết run → job; cancel/timeout gọi `TerminateJobObject`; effect status CANCELLED lưu kèm.
- ADR-013 không bị ảnh hưởng.

## 6. Cách chạy lại

```powershell
cd spikes
cargo run --offline -p sp02-process-tree --bin sp02-process-tree
```

# TASK ASSIGNMENT: Phase 7 — Kiểm thử tích hợp toàn diện, 12 kịch bản khắt khe và nghiệm thu chuyển đổi

## Bối cảnh
Theo `wind_agnet_v2.md` và `docs/adr/ADR-017`, các Phase 0–6 đã hoàn thiện từ kiến trúc, SQLite persistence, Credential Pool, Wait-based dispatch, Granular timeouts cho tới tích hợp Runtime & CLI. Phase 7 là **Phase nghiệm thu và chuyển đổi cuối cùng**: thực hiện kiểm thử tích hợp 3 lớp (Deterministic tests, Multi-process integration, và 12 kịch bản lỗi khắt khe), cùng với việc hoàn thiện tài liệu cấu hình, vận hành và rollback.

Bạn là **Worker (OpenCode)** thực hiện Phase 7 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

---

## Mục tiêu Phase 7
Xây dựng bộ kiểm thử tích hợp 12 tình huống bắt buộc theo `wind_agnet_v2.md`, kiểm tra đa tiến trình (multi-process Wind client + standalone router process), hoàn thiện tài liệu vận hành/migration/rollback, và xác nhận hoàn tất 100% toàn bộ kế hoạch chuyển đổi.

---

## Chi tiết công việc bắt buộc

### 1. Bộ Kiểm thử 12 Tình huống Bắt buộc (`tests/router_phase7_integration.rs` hoặc tương đương)
Xây dựng test suite bao phủ toàn diện 12 kịch bản khắt khe:
1. **429 với `Retry-After`**: Cooldown được tuân thủ chính xác theo header, không thử sớm.
2. **Hai key độc lập vs hai key chung quota group**: Cooldown nhóm chỉ áp dụng cho key cùng quota group; key độc lập được dùng ngay.
3. **Tất cả key cooldown**: Toàn bộ key cooldown $\rightarrow$ request chuyển `WaitingRetry`, tự động tiếp tục khi hết cooldown.
4. **Credential auth lỗi**: Key bị 401 bị cách ly (quarantine); key hợp lệ khác được chọn, provider không sập.
5. **Provider lỗi trước và sau commitment**: Trước commitment cho phép fallback/retry; sau commitment là terminal `Interrupted`, không retry hay ghép response.
6. **Tool-call stream bị cắt**: Stream bị gián đoạn giữa chừng khi đang phát tool-call fragments $\rightarrow$ terminal `Interrupted`, tuyệt đối không stitch response từ attempt khác.
7. **Router chết tại các thời điểm**:
   - Khi đang chờ quota: restart tiếp tục chờ đến `next_eligible_at`.
   - Khi đang streaming (đã commit): restart đánh dấu attempt `UnknownOutcome`, request `Failed(Interrupted)`.
   - Sau khi đã lưu kết quả: restart trả ngay kết quả cũ.
8. **Client mất kết nối trước khi nhận submit response**: Request đã được router persist và xử lý ngầm; client kết nối lại với cùng `idempotency_key` lấy được đúng kết quả cuối cùng.
9. **Cancel đua với Completion (Race condition)**: Cancel gửi cùng lúc với completion đến $\rightarrow$ đảm bảo kết quả terminal duy nhất, nhất quán, không mâu thuẫn.
10. **Paid route chưa được phép**: Trong chế độ `FreeOnly` hoặc khi chưa có explicit authorization $\rightarrow$ paid route không nhận bất kỳ physical dispatch nào (fail-closed).
11. **Database lỗi / không ghi được**: Nếu database không ghi thành công $\rightarrow$ service không xác nhận tiếp nhận bền vững.
12. **Transport không chịu dừng**: Worker transport bị treo không dừng $\rightarrow$ sau khi hết `cleanup_grace_ms`, slot concurrency vẫn được thu hồi an toàn, không làm vượt trần concurrency.

### 2. Kiểm thử Đa tiến trình (Multi-Process Integration)
- Khởi chạy tiến trình router độc lập (`wind-router.exe` hoặc test server).
- Chạy đồng thời nhiều tiến trình Wind client kết nối tới router service:
  - Kiểm tra tính ổn định, concurrency và session fairness giữa các client.
  - Kill và restart tiến trình router trong lúc các client đang gửi request, xác nhận khả năng phục hồi và reconnect trơn tru.

### 3. Tài liệu Cấu hình, Vận hành và Rollback
Viết đầy đủ tài liệu tại thư mục `docs/operations/`:
- `docs/operations/router_configuration.md`: Hướng dẫn cấu hình environment variables (`WIND_ROUTER_ADDR`, `WIND_ROUTER_TOKEN`, `WIND_ROUTER_DB`), cấu hình pool key và quota group (Google, KiraAI, OpenRouter).
- `docs/operations/router_migration_and_rollback.md`: Quy trình chuyển đổi từ in-process sang router service, chiến lược zero-downtime, hướng dẫn vận hành, giám sát (health checks), và quy trình rollback an toàn về in-process gateway nếu cần.

### 4. Báo cáo Tổng kết Hoàn thành Toàn bộ Kế hoạch
Đối chiếu toàn bộ tiêu chí hoàn thành tại Mục 10 của `wind_agnet_v2.md`:
- [x] Wind dùng router service riêng qua request logic có thể theo dõi lại.
- [x] Router tự đổi key độc lập, chờ cooldown và retry trong ngân sách.
- [x] Quota Google được quản lý theo nhóm khai báo.
- [x] Restart giữ được request đang chờ và xử lý minh bạch attempt chưa rõ kết quả.
- [x] Không trộn stream, không tự thực thi tool, không vượt quyền paid.
- [x] Deadline bao phủ cả queue/chờ/retry và phân loại timeout rõ ràng.
- [x] CLI hỗ trợ trạng thái, reconnect và cancel.
- [x] Test đa process và kiểm thử lỗi đạt.
- [x] Tài liệu cấu hình, migration, vận hành và rollback đầy đủ.

---

## Tiêu chí nghiệm thu Phase 7
1. Toàn bộ 12 kịch bản tích hợp và test đa tiến trình PASS 100%.
2. Tất cả test của các Phase trước (Phase 1 $\rightarrow$ Phase 6) tiếp tục PASS.
3. `cargo test --workspace` toàn bộ workspace PASS.
4. `cargo clippy --workspace --all-targets -- -D warnings` sạch 0 cảnh báo.
5. Tài liệu cấu hình, vận hành và rollback được biên soạn đầy đủ, chuẩn xác.
6. Báo cáo tổng kết hoàn thành dự án theo đúng Tiêu chí hoàn thành (Section 10).

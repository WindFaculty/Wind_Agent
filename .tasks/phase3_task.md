# TASK ASSIGNMENT: Phase 3 — Credential pool và điều phối quota

## Bối cảnh
Theo `wind_agnet_v2.md` và `docs/adr/ADR-017`, Phase 2 đã hoàn thành tầng lưu trữ SQLite bền vững và phục hồi qua restart. Phase 3 xây dựng **Credential Pool** và **Bộ điều phối Quota tập trung** trong `wind-router`, quản lý nhiều API key như tài nguyên dùng chung, phân nhóm quota độc lập vs dùng chung (đặc biệt cho Google / KiraAI / OpenRouter), và kiểm soát giới hạn đồng thời (concurrency limit).

Bạn là **Worker (OpenCode)** thực hiện Phase 3 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

---

## Mục tiêu Phase 3
Xây dựng module Credential Pool, thuật toán chọn key thông minh theo quota group và priority, cơ chế lease cho half-open probe, và bộ test bắt buộc cho điều phối quota.

---

## Chi tiết công việc bắt buộc

### 1. Cấu trúc Credential Pool & Quota Group (`crates/wind-router/src/pool.rs` hoặc tương đương)
- Cấu hình mỗi Credential:
  ```rust
  pub struct CredentialConfig {
      pub credential_id: String,       // ID định danh duy nhất (vd: "cred_kira_01")
      pub secret_ref: String,          // Tên biến môi trường hoặc ref secret (vd: "KIRA_API_KEY_1")
      pub provider_id: String,         // "kira", "google", "openrouter", "scripted"
      pub quota_group: String,         // Nhóm quota (vd: "kira:shared", "gcp:project_a")
      pub priority: u32,               // Ưu tiên (số nhỏ hơn = ưu tiên cao hơn)
      pub concurrency_limit: u32,      // Số request đồng thời tối đa trên key này
      pub allowed_models: Vec<String>, // Model được phép (hỗ trợ glob hoặc match tên)
      pub enabled: bool,
  }
  ```
- Quota Group & Key Health State:
  - Theo dõi `cooldown_until_utc` theo từng key và theo từng `quota_group`.
  - Đếm `active_in_flight` hiện tại theo key và theo `quota_group`.
  - Cơ chế **Half-Open Probe Lease**: Khi hết cooldown, chỉ cấp 1 lease thăm dò (`probe_lease_expires_at_utc`). Nếu probe bị crash hoặc router restart, lease tự hết hạn sau timeout (vd: 30s) chứ không bị kẹt vĩnh viễn.
  - Quản lý trạng thái cách ly Auth (`quarantined_auth_failure: bool`): khi key bị lỗi auth (401/403), chỉ cách ly key đó, không khóa cả provider.

### 2. Thuật toán chọn Route & Credential (Selection Algorithm)
Triển khai đúng 7 bước theo `wind_agnet_v2.md`:
1. Lọc quyền truy cập, provider/model constraint và `allowed_models`.
2. Loại bỏ các key bị `enabled == false` hoặc đang bị cách ly do lỗi auth.
3. Loại bỏ các key hoặc `quota_group` đang trong cooldown (`now < cooldown_until`).
4. Kiểm tra giới hạn concurrency của key và của quota group (`active_in_flight < concurrency_limit`).
5. Ưu tiên key khả dụng cùng provider/model, xếp theo `priority` tăng dần.
6. Phân phối cân bằng (round-robin hoặc least-in-flight) giữa các key cùng mức priority.
7. Nếu không có key nào khả dụng: tính thời điểm sớm nhất có thể thử lại (`next_eligible_at_utc`), chuyển sang trạng thái chờ nếu ngân sách cho phép, hoặc trả lỗi `RateLimitExhausted` cụ thể.

### 3. Quy tắc riêng cho Google & Quota Group
- **Google / Multi-project**:
  - Các key cùng `quota_group` (cùng project GCP): nhận tín hiệu cooldown dùng chung. Khi 1 key bị 429, toàn bộ key trong `quota_group` đó phải nhận chung thời gian cooldown.
  - Các key thuộc `quota_group` độc lập (khác project GCP): cooldown của key A không làm ảnh hưởng đến key C.
- **KiraAI / OpenRouter**: Mặc định cấu hình quota group riêng cho từng key theo thông tin operator, hoặc dùng chung nếu operator chỉ định.
- **Bảo mật**: Quá trình chọn route chỉ log `credential_id` và `quota_group`. **Tuyệt đối KHÔNG xuất secret hoặc raw API key**.

### 4. Bộ Test Bắt Buộc cho Phase 3 (`tests/router_quota_pool.rs`)
Viết test suite kiểm tra đầy đủ các kịch bản:
1. **429 đổi key độc lập**: Key A bị 429 $\rightarrow$ Router tự động chọn Key B (thuộc quota group độc lập) ngay lập tức.
2. **Cùng quota group nhận chung cooldown**: Key A và Key B cùng quota group; Key A bị 429 với Retry-After 10s $\rightarrow$ Key B cũng bị coi là cooldown, không được chọn trước 10s.
3. **Tất cả key cooldown $\rightarrow$ Chờ**: Tất cả key đều cooldown $\rightarrow$ Router tính đúng `next_eligible_at_utc`, request chuyển `WaitingRetry`, sau khi cooldown hết thì tự động tiếp tục thành công.
4. **Lỗi Auth cách ly key**: Key A bị 401 Unauthorized $\rightarrow$ Key A bị cách ly (quarantined); Key B hợp lệ được chọn thay thế, provider không bị sập.
5. **Giới hạn Concurrency**: Key có concurrency limit = 2; gửi 3 request đồng thời $\rightarrow$ 2 request chạy ngay, request thứ 3 phải chờ slot giải phóng.
6. **Half-Open Probe Lease**: Khi key hết cooldown, chỉ 1 request được cấp quyền probe; nếu probe đang chạy mà router restart thì lease tự thu hồi sau timeout.
7. **Audit Trail không lộ Secret**: Kiểm tra event và attempt history xác nhận chỉ xuất `credential_id`, không có secret.

---

## Tiêu chí nghiệm thu Phase 3
1. Module Credential Pool hoạt động đúng theo cấu hình và quy tắc quota group.
2. Toàn bộ 7 test bắt buộc ở mục 4 PASS.
3. Các test Phase 1 (`router_contract.rs`) và Phase 2 (`router_persistence_and_recovery.rs`) tiếp tục PASS.
4. `cargo test -p wind-model` tiếp tục PASS (150/150).
5. `cargo clippy -p wind-router --all-targets -- -D warnings` không có cảnh báo.
6. Báo cáo tổng kết chi tiết thuật toán chọn key, cơ chế quota group và kết quả kiểm thử.

# TASK SPECIFICATION: WP02 — Provider thật, multimodal và quản lý chi phí

## 1. Thông tin nhiệm vụ
- **Task ID**: WP02-PROVIDER-ROUTING-COST
- **Baseline Commit**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Target Repo**: Local repo tại `d:\code_ca_nhan\WindAgent`
- **Tài liệu nguồn**: `WindAgent_Product_Plan_eea879a_v1.md` (Mục 6, Mục 8 WP02) và `product-audit-eea879a-20260920/FINDINGS.md` (FND-08).

## 2. Mục tiêu
Hoàn thiện router service, model catalog, sửa lỗi chặn multi-model của cùng một provider (FND-08), thiết lập phân tầng quản lý chi phí/ngân sách ($20 limit) và cơ chế retry chuẩn hóa trước khi bước vào thực thi goal thật ở WP03.

## 3. Ràng buộc quan trọng (Strict Constraints)
1. **Offline-first mặc định**: KHÔNG gọi live API nếu chưa có quota/pricing bounds thực tế. Không spam API trả phí.
2. **Khắc phục triệt để FND-08**: Cho phép khai báo nhiều model cho cùng một provider (ví dụ 4 model xKiro) bằng cách tách biệt rõ `provider_identity` (loại provider, vd: `xkiro`), `instance_id` (id cấu hình, vd: `xkiro-deepseek`, `xkiro-glm`), `model_id`, `credential_id`, và `quota_group`.
3. **Budget cap $20 bất biến**: Cơ chế reservation phải đảm bảo: `settled + reserved_inflight + reserved_retry + unresolved_upper_bound <= 20 USD`. Không bao giờ dispatch request vượt quá ngân sách đã cấp.
4. Giữ nguyên tính toàn vẹn của các test hiện có (`cargo check --workspace` và các test router hiện có phải pass).

## 4. Các yêu cầu kỹ thuật chi tiết

### Yêu cầu 1: Sửa hạn chế Duplicate Provider (FND-08)
- Trong `services/router/wind-router/src/production.rs`:
  - Sửa logic kiểm tra `duplicate provider`: Hiện tại dòng 355 kiểm tra trùng lặp dựa trên `provider.provider` (tên nhà cung cấp), khiến việc cấu hình 2 model khác nhau của cùng nhà cung cấp (ví dụ `xkiro`) bị từ chối.
  - Sửa đổi để:
    - `instance.id` phải là duy nhất.
    - Nhiều `instance` có thể có cùng `provider.provider` (ví dụ `xkiro` hoặc `openrouter`).
    - Các instance có cùng provider có thể chia sẻ chung `quota_group` và `credential_id` mà không bị coi là lỗi cấu hình.

### Yêu cầu 2: Model Metadata & Hỗ trợ Model Checklist
- Mở rộng model catalog trong `wind-model` hoặc `wind-router`:
  - Hỗ trợ các model mục tiêu:
    - `deepseek/deepseek-v4.1-flash` (Agent/coder)
    - `z-ai/glm-5.3-flash` (Reviewer)
    - `qwen/qwen3.8-omni-flash:free` (Vision/quan sát)
    - `qwen/qwen3.8-max:free` (Vision/kiểm tra cảnh)
    - `google/gemini` (Google profile)
  - Khai báo rõ ràng capabilities: `text`, `tools`, `streaming`, `vision`.
  - Trạng thái chưa probe thực tế phải được đánh dấu rõ ràng là `CapabilityStatus::Unknown` hoặc `Unverified`, không được giả định model có hỗ trợ vision chỉ dựa trên tên gọi `:free` hay `max`.

### Yêu cầu 3: Physical Retry Owner & Error Taxonomy
- Router là owner duy nhất của physical retry:
  - Bảo toàn `logical_request_id` xuyên suốt các lần retry.
  - Phân loại lỗi chính xác:
    - `429 RateLimit`: Thực hiện backoff, chuyển key/instance trong pool nếu có, chờ hết cooldown.
    - `5xx ServerError`: Retry có giới hạn (bounded backoff).
    - `401/403 AuthError`: Thất bại ngay, yêu cầu credential mới, không retry vòng lặp.
    - `400/InvalidPayload`: Thất bại ngay lập tức, KHÔNG retry payload lỗi vĩnh viễn.

### Yêu cầu 4: Quản lý Ngân sách & Budget Reservation ($20 Cap)
- Cơ chế quản lý chi phí trong `wind-router`:
  - Trước khi dispatch request: Phải reserve chi phí dự kiến dựa trên `input_tokens + max_output_tokens`.
  - Tổng chi phí: `settled + reserved_inflight + reserved_retry <= 20.0 USD`.
  - Khi hoàn thành request: Cập nhật chi phí thực tế (settle) và hoàn trả phần dư (release reservation).
  - Giới hạn concurrency khởi đầu: Mặc định 2 in-flight requests đồng thời trên toàn hệ thống.

### Yêu cầu 5: Bộ Test Hệ thống WP02 (`tests/system/wp02_provider_cost.rs` hoặc tests trong `wind-router`)
Viết bộ test kiểm chứng các tính chất trên:
1. `test_multi_model_same_provider_allowed`: Cấu hình 4 model xKiro trong cùng một file cấu hình hợp lệ, không bị lỗi duplicate provider.
2. `test_duplicate_instance_id_rejected`: Trùng lặp `id` của instance vẫn bị từ chối chính xác.
3. `test_budget_cap_reservation_enforced`: Không cho phép dispatch khi tổng reservation vượt quá trần $20.
4. `test_error_taxonomy_invalid_payload_fails_immediately`: Lỗi invalid payload không bị retry lặp lại.
5. `test_rate_limit_backoff_and_cooldown`: Mã 429 kích hoạt backoff và chuyển slot theo đúng thiết kế.

## 5. Đầu ra bàn giao (Deliverables)
1. Các file sửa đổi trong `services/router/wind-router/` và `services/router/wind-model/`.
2. File test hệ thống kiểm chứng đầy đủ 5 kịch bản trên.
3. Báo cáo Handover `.tasks/wp02_handover.md`.

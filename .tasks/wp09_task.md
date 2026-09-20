# WP09 — Meshy API Và Quản Lý Asset (AC19)

## 1. Thông Tin Nhiệm Vụ & Baseline
- **Task ID**: `WP09-MESHY-ASSET-MANAGEMENT`
- **Baseline Git SHA**: `eea879a907ae3d9da6d950d2861a6762ac7fcb32`
- **Tài liệu tham chiếu**:
  - `WindAgent_Product_Plan_eea879a_v1.md`: §3.2, §4.4, §WP09 (dòng 520–534), §10 (`AC19`).
  - Crate `integrations/wind-integration-sdk`: Adapter, contract, receipt, conformance.
  - Crate `runtime/wind-runtime`: Deliverable, artifact, composition.

---

## 2. Mục Tiêu Cốt Lõi
Biến brief 3D asset thành artifact có nguồn gốc (provenance), dùng lại được và không trả phí lặp vô cớ:
1. **Meshy Integration & Secret Isolation**:
   - Tích hợp Meshy API (v2 text-to-3d):
     - `POST /v2/text-to-3d`: Gửi prompt, art style, topology settings.
     - `GET /v2/text-to-3d/{task_id}`: Poll tiến độ (IN_PROGRESS, SUCCEEDED, FAILED), lấy URLs download (GLB, textures, thumbnails).
   - Quản lý Secret: Scope riêng cho `MESHY_API_KEY`, không log hoặc lộ key trong artifact / event stream.
2. **Vòng Đời Task, Reconcile & Giữ External ID (AC19)**:
   - Các trạng thái task: `Submitted`, `Polling`, `Succeeded`, `Failed`, `NeedsAttention`.
   - **AC19**: Nếu submit gặp timeout trước khi nhận được `task_id`:
     - **Tuyệt đối không** tự động retry tạo task mới tốn thêm tiền.
     - Đánh dấu trạng thái cần xác minh (`NeedsAttention` / pending reconciliation).
     - Nếu đã có `task_id` được ghi nhận (persist): khi host restart hoặc mạng chập chờn, chỉ resume poll trên `task_id` đó, không tạo thêm billable job.
3. **Download, URL Expiry & Asset Manifest**:
   - Tải file 3D (GLB/FBX/OBJ) và texture maps về thư mục local storage (`artifacts/assets/...`), băm mã SHA-256 từng file.
   - **Xử lý URL hết hạn**: Meshy CDN URL thường có hạn dùng (S3 signed URL); nếu URL hết hạn khi tải, gọi lại task status để lấy fresh download URL, **không render lại asset**.
   - `AssetManifest`: Gồm brief/request digest, external task ID, model/API version, local files (kèm sha256), dung lượng, credits đã trả, rights/provenance evidence, revision history.
4. **Cache, Reuse & Ngân Sách Riêng**:
   - Cache và dùng lại asset theo `(prompt_digest, art_style, topology)` hoặc `asset_id`.
   - Quota và ngân sách Meshy tách biệt hoàn toàn (`MeshyBudget`), không tính gộp vào LLM token budget.
5. **Xử Lý Lỗi HTTP Chuẩn**:
   - 401 (Unauthorized): Báo thiếu hoặc sai API key.
   - 402 (Payment Required / Insufficient Credits): Dừng và thông báo rõ ràng hết credit, không retry.
   - 429 (Rate Limit): Báo rate limit và thời gian chờ retry.
   - Khi không có Meshy credit thật trên máy: Cung cấp mock transport / deterministic test fixtures để các bài test CI/hệ thống chạy pass 100%, ghi chú live acceptance `BLOCKED_EXTERNAL` nếu thiếu API key thật.

---

## 3. Quy Định Vị Trí Code & Kiến Trúc
- **Module đề xuất**:
  - `integrations/wind-integration-meshy/` (thêm vào workspace members trong `Cargo.toml`) hoặc `runtime/wind-runtime/src/asset/meshy/`:
    - `client.rs`: HTTP client gọi Meshy API v2 (hỗ trợ cả real reqwest lẫn mock/fixture transport).
    - `task.rs` / `status.rs`: Quản lý state machine, task_id persistence.
    - `reconcile.rs`: Cơ chế chống lặp duplicate task khi timeout (AC19).
    - `manifest.rs`: Struct `AssetManifest`, sha256 checksum, local file registry.
    - `download.rs`: Tải file, kiểm tra size, refresh expired URL.
    - `budget.rs`: Quản lý ngân sách Meshy credit riêng biệt.
- **Giới hạn kiến trúc**:
  - Mỗi file `.rs` mới $\le 1000$ LOC.
  - Không đặt tên file theo blacklist (`types.rs`, `utils.rs`, `common.rs`, `helper.rs`, v.v.).
  - Giữ nợ kiến trúc = 0 (`cargo test -p wind-architecture-tests` sạch 100%).

---

## 4. Test Hệ Thống Bắt Buộc (`tests/system/wp09_meshy_asset.rs`)
Đăng ký test target `wp09_meshy_asset` trong `runtime/wind-runtime/Cargo.toml` (hoặc crate tương ứng) gồm 5 kịch bản:
1. `test_ac19_submit_timeout_preserves_external_id_and_never_duplicates_paid_task`:
   - Giả lập mạng bị ngắt hoặc timeout trước khi nhận phản hồi create: không retry submit mù quáng, chuyển sang `NeedsAttention`.
   - Khi đã có `task_id`, giả lập host restart: hệ thống resume poll trên `task_id` cũ, không spawn task mới.
2. `test_meshy_task_lifecycle_create_poll_download_verify`:
   - Tạo task -> poll status IN_PROGRESS -> SUCCEEDED -> download GLB và textures về đĩa.
   - Kiểm tra SHA-256 các file tải về và xác thực `AssetManifest` được sinh đầy đủ.
3. `test_expired_url_refreshes_from_task_status_without_re_rendering`:
   - Giả lập download link ban đầu trả về HTTP 403/410 (URL hết hạn).
   - Hệ thống tự động truy vấn lại task status để lấy fresh URL và tải thành công, không gọi API tạo render mới.
4. `test_asset_cache_reuse_and_distinct_meshy_budget`:
   - Submit brief đã có trong cache: trả về asset artifact có sẵn, chi phí 0 credit.
   - Thử nghiệm vượt ngân sách `MeshyBudget`: từ chối submit với lỗi vượt trần ngân sách rõ ràng.
5. `test_http_error_mappings_401_402_429_produce_explicit_states`:
   - Mô phỏng các phản hồi lỗi từ Meshy: 401, 402, 429.
   - Xác thực hệ thống chuyển sang trạng thái typed error tương ứng và không loop retry vô hạn.

---

## 5. Tiêu Chí Bàn Giao
- `cargo check --workspace --locked` sạch hoàn toàn.
- `cargo test -p wind-runtime --test wp09_meshy_asset --locked` (hoặc crate tương ứng) đạt 5/5 PASS.
- `cargo test -p wind-architecture-tests --locked` đạt 100% PASS.
- Tạo biên bản bàn giao `.tasks/wp09_handover.md`.

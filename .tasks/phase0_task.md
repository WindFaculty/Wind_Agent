# TASK ASSIGNMENT: Phase 0 — Xác nhận baseline và chốt hợp đồng kiến trúc

## Bối cảnh
Theo kế hoạch tại `wind_agnet_v2.md`, hệ thống chuyển đổi router thành một service độc lập (standalone service). Wind Agent sẽ gửi một logical request và chờ kết quả cuối cùng + theo dõi tiến độ SSE. Router service quản lý vòng đời request, credential pool, quota group, retry/fallback và persistence phục hồi qua restart.

Bạn là **Worker (OpenCode)** thực hiện Phase 0 dưới sự điều phối và review độc lập của Antigravity Orchestrator.

## Mục tiêu Phase 0
Xác định đầy đủ các điểm gọi gateway trước khi tách service, ghi nhận baseline và chốt hợp đồng kiến trúc (ADR-017).

## Chi tiết công việc bắt buộc

### 1. Lập bản đồ đường đi (Call graph & data flow)
Phân tích và tài liệu hóa chi tiết đường đi của model request hiện tại trong codebase:
- **Wind runtime -> gateway**: Các entrypoint từ `wind-agent`, `wind-runtime`, `apps/cli` gọi vào `wind-model`.
- **Gateway -> candidate selection -> dispatch -> attempt**: Phân tích `wind-model/src/application/gateway.rs`, `dispatch.rs`, `routing/candidate.rs`, `routing/access.rs`, `routing/budget.rs`, `routing/health/`.
- **Adapter -> stream assembler -> consumer**: Phân tích `wind-adapters`, `streaming/assembler.rs`, cơ chế commitment barrier và event streaming.
- **Usage/error -> database và CLI**: Cách usage token và error taxonomy được lưu vào storage/database và hiển thị lên CLI.

### 2. Khảo sát caller và test
- Liệt kê toàn bộ caller của `ModelGateway` hoặc `execute` / `execute_stream` trong cả workspace.
- Đảm bảo không bỏ sót bất kỳ test suite nào đang giả định gateway in-process.

### 3. Xác nhận các Invariant hiện hữu
Kiểm tra và xác nhận cách giữ vững các invariant cốt lõi:
- Replay safety & idempotency.
- Stream commitment barrier (trước commitment được fallback/retry; sau commitment là terminal, không stitch responses).
- Cancellation propagation (khi client cancel hoặc timeout).
- Cost & access policy (FREE_ONLY mặc định, explicit authorization cho paid models).

### 4. Soạn thảo ADR-017: `docs/adr/ADR-017-standalone-router-service-and-request-lifecycle.md`
Viết ADR theo đúng format và phong cách của ADR-015 và ADR-016:
- **Tiêu đề**: ADR-017 — Standalone Model Router Service và Tách rời Request / Task Lifecycle.
- **Trạng thái**: accepted.
- **Nội dung chính**:
  1. Vấn đề và động lực: Tách router thành separate service; xử lý timeout 120s, quota multi-key, independent rate limiting.
  2. Ràng buộc: Không phá vỡ invariant P35/P36/P37; không duplicate retry logic giữa client và service; fail-closed cost policy; không rò rỉ secret sang Wind.
  3. Quyết định kiến trúc:
     - Phân định quyền sở hữu: Wind sở hữu task lifecycle; Router service sở hữu request lifecycle (1 logical request -> N physical attempts -> 1 committed outcome).
     - Hợp đồng client–service (REST/SSE): `POST /v1/model-requests`, `GET /v1/model-requests/{id}`, `GET /v1/model-requests/{id}/events`, `POST /v1/model-requests/{id}/cancel`, `/health/live`, `/health/ready`.
     - Phân định ranh giới retry và commitment barrier.
     - Phạm vi triển khai Phase 1-7: Một router instance local loopback với token auth, phục vụ nhiều Wind client workers.
     - Phương án chuyển đổi từng caller gateway, loại bỏ triệt để việc retry 2 tầng.

### 5. Tạo file Baseline Manifest: `docs/refactor/phase0_baseline.md`
Ghi nhận:
- Baseline commit SHA (`c52c797`), branch, trạng thái worktree.
- Danh sách các crate và test suites liên quan đến model/routing.
- Kết quả test baseline hiện tại (`cargo test -p wind-model` 150/150 pass).
- Bảng danh mục các điểm gọi gateway cần refactor và chiến lược chuyển đổi cho từng điểm.

## Tiêu chí nghiệm thu Phase 0
1. File `docs/adr/ADR-017-standalone-router-service-and-request-lifecycle.md` được tạo đầy đủ, chặt chẽ, tuân thủ đúng định hướng của `wind_agnet_v2.md`.
2. File `docs/refactor/phase0_baseline.md` ghi nhận chính xác và đầy đủ baseline SHA, call graph inventory, và kết quả test hiện tại.
3. Không làm hỏng hoặc sửa đổi code sản phẩm hiện có ngoài phạm vi tài liệu baseline.
4. Chạy `cargo test -p wind-model` xác nhận toàn bộ test suite tiếp tục pass.
5. Báo cáo tổng kết rõ ràng danh sách file đã tạo và xác nhận nghiệm thu.

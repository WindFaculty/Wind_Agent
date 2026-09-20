# Kết quả kiểm chứng độc lập — baseline eea879a

Ngày audit: 2026-09-20 (Asia/Saigon)  
Baseline: `eea879a907ae3d9da6d950d2861a6762ac7fcb32` (detached worktree `D:\code_ca_nhan\WindAgent-audit-eea879a-independent`).  
Working tree gốc không được dùng để test vì có thay đổi chưa commit; không có file nguồn hay cấu hình baseline nào bị sửa.

## Kết luận

Kế hoạch sản phẩm chưa hoàn thành ở mức dùng được cho COURSE hoặc FILM. Baseline biên dịch và các contract test mục tiêu đều pass, nhưng phần lớn capability quyết định chỉ được mô phỏng bằng fixture. Không có bằng chứng native Windows hay end-to-end cho workflow người dùng.

Đã xác minh:

- `cargo check --workspace --locked`: PASS (toàn workspace, Rust/Cargo 1.97.1).
- 7 target test theo Phụ lục A: PASS, 59/59 test: control 9, host E2E 2, integration gate 5, browser 2, desktop 2, recording 5, capture library 34.
- Host restart và UI crash được kiểm chứng bằng test contract; policy grant, recovery và idempotency của fixture cũng được kiểm chứng.

Chưa được xác minh:

- Lần `cargo test --workspace --locked` không có mã thoát trước timeout 64 giây, nên không được ghi PASS/FAIL.
- Không chạy live provider, Meshy hoặc API có phí; quota, model ID và chi phí chưa có evidence.
- Không có native test cho VS Code, Edge/CDP, UI Automation, WGC/WASAPI/encoder/muxer, Blender, Unreal hoặc Unity.

Tác động: các số test pass chỉ chứng minh logic contract/fixture. Chúng không chứng minh app desktop thực hiện được nhiệm vụ coding, quay 1080p60, hay pipeline Meshy → Blender → Unreal → MP4.

## Bằng chứng chính

- `runtime/wind-runtime/src/control/handler.rs:180`: `TaskStart` gọi `sessions.start`; `runtime/wind-runtime/src/facade/agents.rs:250` mới gọi `coding.run`, và CLI gọi `agents.coding_task` tại `apps/cli/src/commands/chat.rs:483`.
- `integrations/wind-integration-browser/README.md:23` và `integrations/wind-integration-desktop/README.md:23`: backend CDP/Playwright và UI Automation chưa triển khai.
- `integrations/capture/compatibility.md:9-14`: WGC/WASAPI và fMP4 đều ở mức CONTRACT/fixture; implementation dùng `InMemorySegmentStore` và container `WSEG`.
- `integrations/wind-integration-unreal/compatibility.md:14` và `integrations/wind-integration-unity/compatibility.md:14`: editor thật là `NOT_RUN`.
- Không có đường dẫn source nào khớp Meshy, Blender hoặc VS Code trong baseline audit scope.

## Việc nên làm trước

1. Nối goal từ control/desktop sang `agents.coding_task`, kèm test goal → patch → verifier từ entrypoint thật.
2. Thay browser/desktop/capture fixture bằng backend Windows thật, rồi nghiệm thu Edge/VS Code và video qua `ffprobe`/decode.
3. Implement và kiểm thử Meshy, Blender, Unreal trước khi nhận FILM acceptance; xác minh provider catalog, quota và budget trước live smoke.

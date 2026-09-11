# ADR-013 — Verification và controller ownership

- Trạng thái: **accepted**
- Owner: agent runtime (`wind-agent-runtime`) + recording (`wind-recording`)
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G04 (verification), G12 (recording)
- Nguồn: [turn execution](../02-turn-execution.md), [recording architecture](../11-recording-architecture.md), [G00 §5](../development/phase-01/g00-architecture-and-contracts.md)

## 1. Vấn đề

Sơ đồ hành vi nhắc `Rust Verification Core` và `Rust Video Controller` nhưng cây crate đích không có crate riêng cho chúng. Cần chốt owner để tránh hai nơi cùng quyết định kết quả.

## 2. Ràng buộc

- Invariant 58: task không COMPLETED trước khi verification pass.
- Invariant 59: verification fail → repair/replan/escalation/failure.
- Invariant 1/2: quyết định cuối thuộc Rust; Python chỉ advisory.
- Recording không được bypass desktop automation policy (invariants 70, 71).

## 3. Quyết định

1. **Verification nằm trong `wind-agent-runtime/verification`**: deterministic checks (exit code, diff, hash, test result) là bắt buộc; Python semantic review chỉ là evidence bổ sung. Verdict: `PASS | REPAIR | FAIL`, luôn do Rust tạo.
2. **Task lifecycle bắt buộc đi qua VERIFYING**; `verification.passed` là điều kiện cần trước `task.completed` (ADR-002).
3. **Video controller nằm trong `wind-recording/controller`**: quản lý state machine recording và điều phối capture/encoder.
4. **Composition tại `wind-app`**: ghép verification/recording vào luồng sản phẩm; không tạo crate `wind-verification`/`wind-video-controller` riêng.
5. **Python `semantic_verify`** trả confidence + evidence refs; điểm cao không thay thế deterministic check bắt buộc.

## 4. Phương án đã cân nhắc

- **Tách crate verification riêng**: bác bỏ ở MVP — verification gắn chặt vòng đời agent/task.
- **Để Python quyết định PASS**: bác bỏ (invariant 2).
- **Video controller trong app**: bác bỏ — recording có state machine và tài nguyên riêng, cần crate riêng.

## 5. Ảnh hưởng

- G04: cài verification + budget repair; UC-11 là ca bắt buộc.
- G05: bridge semantic review qua IPC; Rust validate schema trước khi dùng.
- G12: `wind-recording` triển khai controller + capture; UI composition ở app/desktop.

## 6. Invariants liên quan

45, 46, 58, 59, 70, 71.

## 7. Evidence

- [SP-06](../architecture/spikes/SP-06-provider.md): model output (tool call/text) là input cần validate; fixture local có ca `error-after-first-token` để test verdict/commitment.
- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md): verification evidence (state/event) commit an toàn.
- [SP-07](../architecture/spikes/SP-07-recording.md): ma trận khả thi recording; controller chưa triển khai (G12).

## 8. Điều kiện còn lại

- Verification chưa implement; kiểm chứng thật ở G04 (UC-11).
- Recording controller chỉ được đánh dấu đạt sau capture thật ở G12.

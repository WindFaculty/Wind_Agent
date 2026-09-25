# ADR-009 — Rust/Python IPC protocol

- Trạng thái: **accepted** (SP-05 pass 9/9)
- Owner: `wind-ipc` + python worker
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G05 (mẫu kiểm chứng ở G00)
- Nguồn: [authority boundary](../01-authority-boundary.md) — kế hoạch tổng (G05) đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề

Python intelligence cần planning/review nhưng không được có quyền thực thi, credential hay DB. Cần protocol typed, versioned, có timeout và restart, và không làm treo host khi worker lỗi.

## 2. Ràng buộc

- Invariants 2, 19, 20, 24: advisory only; không tool/credential/authority.
- Invariants 42–48, 94–98: worker độc lập; version khớp; schema validate; timeout bounded; stdout protocol tách log.
- Invariant 100: Rust hoạt động không cần Python.

## 3. Quyết định

1. **Transport**: JSON-RPC 2.0 newline-delimited qua stdio (mặc định; named pipe là lựa chọn G10). stdout chỉ chứa protocol; log ra stderr.
2. **Handshake bắt buộc**: `protocol_version` (bắt đầu = 1) + worker name/pid; sai version → kill worker, không nhận message nào.
3. **Giới hạn**: message tối đa 1 MiB mỗi chiều; vượt → error `IPC_MESSAGE_TOO_LARGE` và đóng kết nối phía vi phạm.
4. **Timeout bảo vệ host**: mặc định 30 s (advisory call); hết hạn → kill worker, fallback deterministic, restart có backoff.
5. **Restart/generation**: request ID + generation; response của generation cũ bị bỏ. Restart budget có giới hạn.
6. **Env tối thiểu**: clear env, chỉ cấp allowlist (PATH, SystemRoot, TEMP/TMP, USERPROFILE); không cấp credential/DB path/workspace thật; cwd là scratch riêng.
7. **Model mediation**: worker không gọi provider; nếu cần model, gửi RPC `model.request` và Rust phục vụ qua gateway với budget giới hạn.
8. **Validation**: mọi output (PlanDecision, ReviewResult, ...) được Rust kiểm schema, DAG/cycle, tool names, scope, budget, version trước khi dùng.
9. **Process lifecycle**: Rust spawn/monitor/heartbeat/kill/restart; worker nằm trong job object (ADR-010) để cleanup khi host hủy.
10. **Fallback**: khi worker không khả dụng, agent dùng direct strategy/deterministic fallback (UC-12).

## 4. Phương án đã cân nhắc

- **Python gọi provider trực tiếp**: bác bỏ (invariant 20, 24).
- **gRPC/protobuf**: bác bỏ cho MVP — thêm toolchain/build; JSON-RPC đủ và dễ version.
- **Ghi log lẫn stdout**: bác bỏ — SP-05 IPC-03 chứng minh phát hiện được và phải coi là lỗi.
- **Không giới hạn message**: bác bỏ — worker lỗi/độc hại có thể làm host OOM.

## 5. Ảnh hưởng

- G05 cài `wind-ipc` + worker Python + IntelligenceClient; G06/G08 thêm API advisory.
- Test bắt buộc: IPC-01..09 (đã có fixture + spike code tham chiếu).

## 6. Invariants liên quan

2, 19, 20, 24, 42, 43, 44, 45, 46, 47, 48, 94, 95, 96, 97, 98, 100.

## 7. Evidence

- [SP-05](../architecture/spikes/SP-05-python-ipc.md): IPC-01 handshake; IPC-02 version mismatch; IPC-03 noisy stdout; IPC-04/05 giới hạn 1 MiB hai chiều; IPC-06 timeout 800 ms + restart; IPC-07 crash exit 42 + restart; IPC-08 env 5 biến, không key, cwd scratch; IPC-09 model mediation.
- Worker fixture: `fixtures/ipc/worker.py`; kịch bản: `fixtures/ipc/scenarios.md`.
- Evidence JSON: `spikes/SP-05-ipc/evidence/run.json`.

## 8. Điều kiện còn lại

- Cancellation RPC, concurrency limit, named pipe, stale-response test chưa có (G05).
- Worker isolation OS (lowbox/ACL) chưa áp dụng cho Python (G05).

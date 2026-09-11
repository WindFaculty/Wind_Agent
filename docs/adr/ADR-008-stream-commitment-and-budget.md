# ADR-008 — Stream commitment và budget

- Trạng thái: **accepted có điều kiện** (contract quan sát live; logic commitment implement G03)
- Owner: model gateway + agent runtime
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G03/G04
- Nguồn: [model gateway](../07-model-gateway.md), [SP-06](../architecture/spikes/SP-06-provider.md)

## 1. Vấn đề

Fallback provider rất hữu ích trước khi người dùng thấy output, nhưng sau token đầu thì ghép hai provider sẽ tạo transcript sai và không recover được. Tương tự với tool call: chỉ được dispatch sau khi parse đầy đủ.

## 2. Ràng buộc

- Invariants 28, 29: fallback chỉ trước visible stream commitment; không stitch stream sau token đầu.
- Invariant 27: không passthrough field tùy ý.
- Budget token/cost phải bao gồm reasoning tokens (SP-06).

## 3. Quyết định

1. **Commitment points**: stream commit khi (a) token đầu tiên được hiển thị/persist cho người dùng, hoặc (b) tool call bắt đầu được dispatch. Sau commit, lỗi phải kết thúc stream với lỗi rõ ràng, không fallback/ghép.
2. **Trước commit**: retry/fallback được phép (timeout, 5xx, lỗi transport).
3. **Assembly**: buffer theo dòng SSE; bỏ comment lines (`:`); parse `data:`; xử lý dòng bị cắt qua nhiều lần đọc; `[DONE]` kết thúc.
4. **Reasoning tách khỏi content**: `delta.reasoning`/`delta.reasoning_details` không hiển thị như content; budget tính `usage.completion_tokens_details.reasoning_tokens`.
5. **Tool call**: accumulate theo `index`, nối `function.arguments`; chỉ dispatch khi name hợp lệ + JSON arguments parse được + schema validate (ADR-007).
6. **Usage/cost**: đọc usage cuối stream (`stream_options.include_usage=true`); lưu model_requests/model_usage.
7. **Cancel**: hủy ở client giải phóng kết nối; nếu provider hỗ trợ cancel API thì dùng thêm để tiết kiệm quota.
8. **Budget**: giới hạn iteration/token/cost/thời gian mỗi turn; vượt budget dừng với lý do, không âm thầm đổi model.

## 4. Phương án đã cân nhắc

- **Fallback sau token đầu và ghép output**: bác bỏ (invariant 29).
- **Hiển thị reasoning như content**: bác bỏ — thay đổi transcript và UX; có thể hiển thị riêng nếu muốn.
- **Dispatch tool ngay khi thấy name**: bác bỏ — arguments chưa đủ, dễ chạy sai.

## 5. Ảnh hưởng

- G03 cài streaming assembler/commitment/usage; G04 thêm tool dispatch commitment.
- UC-08 là ca bắt buộc.
- Observability dùng cost/token từ usage.

## 6. Invariants liên quan

26, 27, 28, 29, 53, 54.

## 7. Evidence

- [SP-06](../architecture/spikes/SP-06-provider.md): C2 text stream + usage; C3 tool-call fragment assemble; C7 reasoning/content tách + reasoning_tokens=64; C4 cancel drop <1ms; C5 lỗi 400 có cấu trúc; C6 fixture local có ca error-after-first-token.
- Bug thực tế gặp khi parse SSE (clear buffer giữa dòng) được ghi nhận — yêu cầu buffer đúng.

## 8. Điều kiện còn lại

- Logic commitment chưa implement/test; UC-08 ở G03.
- Cancel API phía provider chưa xác minh.
- Fallback giữa hai model thật chưa test.

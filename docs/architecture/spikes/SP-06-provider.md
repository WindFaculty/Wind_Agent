# SP-06 — Provider live smoke (OpenRouter)

Trạng thái: **hoàn thành, 7/7 case pass với provider thật**. Owner: kỹ sư provider integration. Ngày chạy: 2026-09-11.

- Mã: `spikes/SP-06-provider/` (`cargo run -p sp06-provider --bin sp06-provider`).
- Evidence: `spikes/SP-06-provider/evidence/run.json` (không chứa credential).
- Credential: `OPENROUTER_API_KEY` từ môi trường; **không** ghi vào evidence/log.
- Chi phí toàn bộ lần chạy: ~0,00007 USD (5 request nhỏ).

## 1. Câu hỏi cần trả lời

1. Adapter streaming text có nhận token dần, usage và cost không?
2. Tool call dạng fragment có assemble được không?
3. Reasoning model khác gì về contract (reasoning vs content, budget)?
4. Cancel và error semantics ra sao?
5. Fixture local cho CI có khớp contract không?

## 2. Kết quả

| Case | Kịch bản | Kết quả đo |
|---|---|---|
| C1 | GET `/api/v1/models` | 439 model, 373 có `tools`; `openai/gpt-4o-mini` (128k, $0.15/$0.60 per M), `anthropic/claude-sonnet-5` (1M, $2/$10), `openai/gpt-5.1` (400k, $1.25/$10) đều hiện diện |
| C2 | text stream `gpt-4o-mini`, 24 token | text `"wind agent smoke ok"`, first-token ~2,0 s, usage+cost đầy đủ (5 completion token) |
| C3 | tool call stream, schema `get_weather` | 1 call, name đúng, arguments JSON hợp lệ (`{"city":"Hanoi"}`) |
| C7 | reasoning `gpt-5-nano`, 700 token | content `"391"`, 392 ký tự `reasoning`, 86 `reasoning_details`, `reasoning_tokens=64`, usage+cost |
| C4 | đọc token đầu rồi drop connection | drop <1 ms; client giải phóng ngay |
| C5 | model không tồn tại | HTTP 400 + body `{"error":{...}}` có cấu trúc |
| C6 | fixture SSE local 6 kịch bản | text/tool-fragment/error-after-token/malformed đều parse đúng |

## 3. Phát hiện quan trọng

1. **Reasoning model có contract riêng**: `delta.reasoning` (text) và `delta.reasoning_details` (có thể encrypted) phải tách khỏi `delta.content`; `usage.completion_tokens_details.reasoning_tokens` phải tính vào budget. Với budget nhỏ (24 token), model reasoning trả `finish_reason=length` và **không có content** — adapter phải phân biệt "hết budget vì reasoning" với "lỗi".
2. **SSE stream có comment lines** (`: OPENROUTER PROCESSING`) — parser phải bỏ qua dòng không bắt đầu bằng `data:`.
3. **Parser phải xử lý line bị cắt qua nhiều lần đọc** (đã gặp lỗi thật khi cài đặt ẩu: JSON bị parse lỗi vì clear buffer giữa dòng). Đây là yêu cầu bắt buộc cho adapter.
4. **Usage/cost có ngay trong chunk cuối** khi `stream_options.include_usage=true`; shape `usage.cost`, `usage.cost_details`, `prompt_tokens_details.cached_tokens` dùng được cho observability/quota.
5. **Tool-call fragment** đến theo `index`, `id`, `function.name` và `function.arguments` nối dần; phải buffer theo index và chỉ dispatch khi JSON arguments parse hợp lệ (stream commitment).
6. **Cancel phía client** (drop response) giải phóng kết nối ngay, nhưng provider có thể vẫn sinh token phía upstream; muốn tiết kiệm quota cần cancel request riêng nếu provider hỗ trợ (G03/G08 kiểm tra thêm).
7. **Lỗi model không hợp lệ** trả HTTP 400 kèm body JSON có `error.message/code`; kèm `user_id` — không phải credential nhưng evidence chỉ lưu excerpt.

## 4. Giới hạn

- Chưa test: rate limit 429, quota, provider failover giữa 2 model, stream bị ngắt giữa dòng ở tầng TLS.
- Chưa test: `tool_choice` bắt buộc (`required`), nhiều tool song song, tool-call JSON hỏng do model.
- Chưa test: prompt cache (`cached_tokens`) có hiệu lực với prompt lớn.
- Chưa test: model `anthropic/claude-sonnet-5` và `openai/gpt-5.1` live (chỉ xác nhận có trong catalog); cần chạy 1 request nhỏ mỗi model trước khi chốt baseline G03.
- Chưa test: cancel request API riêng của OpenRouter (`/generation/{id}` là endpoint tra cứu, không hủy).
- Response lỗi chứa `user_id` của tài khoản — khi ghi log sản phẩm phải coi là dữ liệu định danh, không phải secret nhưng không cần thiết để lưu.

## 5. Ảnh hưởng ADR

- ADR-008 (stream commitment/budget): chốt buffer line trước khi parse; tách reasoning/content; commit khi dispatch tool hoặc token công khai; budget phải gồm reasoning tokens.
- ADR-014 (technology baseline): chọn OpenRouter làm provider MVP, `openai/gpt-4o-mini` cho smoke/CI, `anthropic/claude-sonnet-5` + `openai/gpt-5.1` là ứng viên primary/fallback (xác nhận sau G03).
- ADR-009 không bị ảnh hưởng.

## 6. Cách chạy lại

```powershell
cd spikes
$env:OPENROUTER_API_KEY = "<key từ môi trường>"
cargo run -p sp06-provider --bin sp06-provider
```

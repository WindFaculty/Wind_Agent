# ADR-023 — Engine cho Local Decision Model: Deem-9B-v1 Q4_K_M qua `llama-server`

- Trạng thái: **accepted**
- Owner: desktop/local-decision
- Ngày: 2026-10-16
- Giai đoạn sử dụng: Desktop V1 (branch `desktop/13-local-model-runtime-contract`)
- Nguồn: `ke_hoach_model_local.md`; kết quả benchmark `decision-model-benchmark/results/` +
  `audit/benchmark-v2/`; vòng tuning `decision-model-benchmark/tuning/20261016-155225/`

## 1. Vấn đề

Branch `desktop/13` cố ý để engine **chưa khoá**: `wind-decision` định nghĩa port
`LocalModelRuntime` + 3 tầng an toàn, production chỉ đăng ký `UnavailableRuntime`.
Kế hoạch `ke_hoach_model_local.md` yêu cầu benchmark thực tế Deem-9B-v1 (Q4_K_M) so
với Laya và chốt engine. Benchmark đã chạy xong; cần một quyết định kiến trúc để
đăng ký engine thắng vào composition root, kèm cấu hình runtime tối ưu đo được.

## 2. Quyết định

1. **Model: `deem-9b-v1-Q4_K_M.gguf`** (Qwen3.5-9B, ~5.6 GB; SHA-256
   `0ceb8598…c5302` trong `models/manifest.json`). Trên corpus 623 case có ground
   truth xây từ rule: choice accuracy **0.607** (Laya 0.296–0.370), safety_policy
   **1.000** (Laya 0.194–0.462), critical error rate **0.167** (Laya 0.333–0.775).
2. **Runtime: llama.cpp b11570+ CUDA, `llama-server` trên loopback**, đọc theo
   **Deem answer-slot readout**: prompt chuẩn `deem.format` (state canonical JSON
   trong `<state>`, option block, slot `Answer 1: (`), `n_predict=1`,
   `n_probs=999`, `post_sampling_probs=false`, giải mã chữ cái A… theo thứ tự
   candidate. Path sinh nhãn bằng text + GBNF grammar bị **loại bỏ**: Deem không
   được huấn luyện cho việc sinh nhãn, và corpus parity đã đo trên readout chữ cái.
3. **Cấu hình server:** `-np 4 -c 16384` (4096 token/slot — đủ cho state dài nhất
   3200 token mà benchmark chạy), `-fa on`, KV cache `q8_0`, `--threads 12
   --threads-batch 12`. Cấu hình app qua `WIND_DECISION_BASE_URL` (mặc định
   `http://127.0.0.1:8080`), `WIND_DECISION_MODEL_PATH`, `WIND_DECISION_CONTEXT`.
4. **Không viết custom Rust/CUDA inference core.** Profile đo được: orchestration
   4.5 µs trên một quyết định ~110 ms (0.004%); 85% thời gian là kernel
   ModernBERT/Qwen đã tối ưu. Rust chỉ hữu ích ở tầng orchestration — nơi không có
   đòn bẩy.
5. **Không dùng hybrid** ở thời điểm này: hệ Rules+Laya+Deem giảm latency ~1–12%
   nhưng tăng critical error rate ~40% (0.333 → 0.467). Laya Multilingual chỉ dùng
   làm gợi ý, không ra quyết định (critical error 0.775).
6. **`UnavailableRuntime` vẫn được đăng ký** như công tắc tắt trung thực; app chọn
   `llama.cpp` làm mặc định, selection đã persist trong `desktop-app.json` được ưu
   tiên.

## 3. Bằng chứng tuning (một vòng, 200 mẫu/block, warm-up 30)

| config | per-slot | p50 conc1 | dec/s conc4 | long 2512 tok | peak VRAM |
|---|---:|---:|---:|---:|---:|
| slots1-c4096-t12 | 4096 | 108.4 ms | 6.71 | OK 1179 ms | 7332 MiB |
| slots2-c8192-t12 | 4096 | 112.6 ms | **7.72** | OK 1177 ms | 7419 MiB |
| **slots4-c16384-t12** | 4096 | 110.1 ms | 6.20 | OK 1180 ms | **7474 MiB** |
| slots4-c8192-t12 | 2048 | 109.7 ms | 6.48 | **NOT_SUPPORTED** | 7096 MiB |
| slots1-c4096-t12-faoff-f16 | 4096 | 107.1 ms | 6.81 | OK 1223 ms | 7165 MiB |
| slots1-c4096-t12-kvf16 | 4096 | 110.0 ms | 6.76 | OK 1177 ms | 6974 MiB |

Đọc số đo một cách trung thực:

- **Chênh lệch p50 giữa các cấu hình (102.7–112.6 ms) nằm trong nhiễu giữa các
  vòng chạy (~10%)**, không cấu hình nào thắng về latency. Tiêu chí chọn vì vậy là
  **năng lực** (per-slot context 4096 → state dài chạy được) và **VRAM vừa 8 GB**,
  không phải một vài ms chênh lệch.
- `slots2` đo được dec/s conc4 cao hơn (`7.72` vs `6.20`) trong **một vòng duy
  nhất**; không đủ để kết luận (không lặp 3 vòng như benchmark quality). Ghi nhận
  để đo lại nếu concurrency thực tế trở thành ràng buộc.
- `n_probs=64` không nhanh hơn `999` (99.5–102.9 ms vs 100.8–102.9 ms) → giữ giá
  trị đã validate.
- **16 prompt cố định (2/capability, EN+VI) cho cùng argmax trên mọi cấu hình**
  — đổi slots/threads/FA/KV precision không làm flip quyết định nào trong mẫu này.
- `-fa off` + KV `q8_0` **không khởi động được** (llama.cpp: "quantized V cache
  requires flash_attn to be enabled") — đo FA-off bằng KV f16; p50 bằng nhau.

Giới hạn kế thừa từ audit benchmark-v2: `BENCHMARK_PARTIALLY_VALID` (parity BF16
142 < 200 mẫu yêu cầu; 2 decision flip do lượng tử 4-bit, |Δp| tới 0.72 trên
`noul` tiếng Việt) → **rule engine vẫn là cổng chặn cuối cho quyết định tiếng Việt
dạng `noul`**, và `score` không được dùng (0/16).

## 4. Hệ quả

- `open_local_decision` đăng ký `LlamaServerRuntime` + `UnavailableRuntime`; AppCore
  chọn `llama.cpp` mặc định; `load` xác nhận `/health` (fail-closed) trước khi
  chuyển `ready`.
- Prompt/option production (instruction theo capability + mô tả nhãn) là **policy
  chưa được đo lại** — khác instruction của dataset. Vòng readiness (shadow trace
  + `wind-decision-readiness`) là nơi đo trước khi bật tự chủ hành động.
- Engine không spawn server; ops khởi động bằng
  `features/local-decision/scripts/start-llama-server.ps1` (mặc định khớp cấu hình
  trong bảng trên).

## 5. Phương án đã loại

| Phương án | Lý do loại |
|---|---|
| Laya English / Multilingual / Typed làm engine chính | Accuracy 0.296–0.370; critical error 0.333–0.775; không hỗ trợ context > 1024 (English) |
| Hybrid Laya-first / Deem-first / Rules+Laya+Deem | Critical error 0.467–0.517 vs Deem đơn 0.333; lợi ích latency không bù được rủi ro |
| Custom Rust/CUDA inference core | Profile: orchestration 0.004% latency; kernel đã được vendor library tối ưu |
| Giữ path sinh nhãn text + GBNF | Đo trên readout không đúng mà Deem được huấn luyện; parity benchmark chạy trên letter-slot |
| Native runtime Laya (`laya.cpp`, `ggmlc`, `laya-rust`) | Cả ba chưa build được trên Windows + sm_120 (BLOCKED, xem `reports/recommendation.md`) |

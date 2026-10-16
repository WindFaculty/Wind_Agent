# Phân tích runtime (PHASE 8) — có profile, không phỏng đoán

## 0. Kết luận trước

**Không xây custom Rust/CUDA inference core.** Lý do không phải "quá khó" mà là
vì profile chứng minh phần overhead mà Rust có thể gỡ **không đáng kể so với
forward pass**.

Nguồn: `results/performance/latency-profile.json` (Phase 8.1, 60 mẫu/config).

| Cấu hình | Tổng p50 | Forward pass | **Orchestration** |
|---|---:|---:|---:|
| Laya English | 111.9 ms | **99.99%** | **0.01%** |
| Laya Multilingual | 94.0 ms | **99.96%** | **0.04%** |
| Deem Q4_K_M (HTTP) | 228.0 ms | 92.46% | 7.54% |

Chi tiết Deem (`stages_ms_p50`):

| stage | p50 | share |
|---|---:|---:|
| request parse | 0.0103 ms | 0.005% |
| prompt render (`build_prompt`) | 0.0465 ms | 0.020% |
| **HTTP transport** | **226.82 ms** | **99.44%** (bao gồm forward) |
| decode + parse top_logprobs | 1.3553 ms | 0.594% |
| model forward (llama.cpp báo cáo) | 210.82 ms | 92.46% |

Phần orchestration thật sự của Deem (parse + render + decode) = **1.41 ms /
228 ms = 0.62%**. Con số 7.54% là HTTP round-trip bao quanh forward pass, và
**Rust không gỡ được HTTP round-trip** — nó chỉ gỡ được 1.41 ms đó.

Kết luận giữ nguyên: tầng orchestration không đủ lớn để biện minh cho việc
viết lại inference engine.

---

## 1. Profile thật

### 1.1 Laya — `profile_laya_internals.py` (cProfile, 30 call)

```
wall per call (sync'd): 104.61 ms
172441 function calls in 3.399 s   (=> 113 ms/call)

  ncalls  tottime  filename:lineno(function)
    3840    0.920s  {built-in method torch._C._nn.linear}
    3570    0.244s  {method 'float' of 'torch._C.TensorBase' objects}
    1680    0.187s  torch/.../modernbert.py:177(rotate_half)
```

Cumulative: `ModernBertForMaskedLM.forward` = 2.885 s / 3.399 s = **85%**.

### 1.2 Ba giả thuyết khác đã loại trừ bằng đo

| Giả thuyết | Phép thử | Kết quả |
|---|---|---|
| Overhead Python của adapter | Đo thẳng `agent.predict` | 119.4 ms — không đổi |
| State dài hơn | `"hi"` vs state 1200 token | 118.0 vs 116.4 ms — không đổi |
| Thiếu `cuda.synchronize()` | Bọc sync hai đầu | 120.0 ms — không đổi |

→ Không phải orchestration. Không phải tokenization. Không phải thiếu đồng bộ.

### 1.3 Rust orchestration layer — đo trực tiếp

`rust-runtime/src/bin/overhead.rs`, release build, backend giả lập 1 ms:

| câu hỏi | options | tổng (µs) | validate (µs) | orchestration (µs) | **tỉ lệ** |
|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 1002.9 | 0.006 | 0.006 | **0.00%** |
| 1 | 8 | 1004.8 | 0.116 | 0.116 | **0.01%** |
| 4 | 4 | 1007.7 | 0.244 | 0.244 | **0.02%** |
| 4 | 8 | 1009.3 | 1.282 | 1.282 | **0.13%** |
| 16 | 4 | 1022.3 | 2.270 | 2.270 | **0.22%** |
| 16 | 8 | 1031.3 | 4.496 | 4.496 | **0.44%** |

Ngay cả 16 câu hỏi × 8 options, orchestration vẫn chỉ **4.5 µs**.
Trên một quyết định 115 ms, đó là **0.004%**.

**Ngay cả Rust miễn phí 100% orchestration overhead, latency vẫn là 115 ms.**
Không có đòn bẩy nào ở tầng đó.

---

## 2. Đường tối ưu thật sự (đo được)

### 2.1 Batching câu hỏi — Laya

| câu hỏi/call | p50 | quyết định/giây |
|---:|---:|---:|
| 1 | 114.5 ms | 8.84 |
| 2 | 114.6 ms | 17.61 |
| 4 | 116.2 ms | 34.44 |
| 8 | 118.1 ms | **68.27** |

Tăng gấp 8 câu hỏi chỉ tốn thêm 3.6 ms → **tuyến tính gần như miễn phí**.
Đây là con đường tối ưu lớn nhất, và nó **không cần Rust**.

### 2.2 Batching câu hỏi — Deem (ngược lại)

| câu hỏi/call | p50 | quyết định/giây |
|---:|---:|---:|
| 1 | 152.0 ms | 6.58 |
| 2 | 303.6 ms | 6.56 |
| 4 | 606.8 ms | 6.57 |
| 8 | 1220.8 ms | 6.55 |

**Không đổi.** Deem adapter cố tình gửi **một prompt mỗi câu hỏi** (mỗi slot
đọc letter-logit riêng, đúng theo `vendor/deem/src/deem/format.py`). Chi phí
per-request là hằng số. Đây là hành vi đúng, không phải kém tối ưu — nhưng
nghĩa là Deem **không hưởng lợi** từ batching câu hỏi.

### 2.3 Concurrency — ngược chiều hoàn toàn giữa 2 model

| conc | Laya wall dec/s | Deem wall dec/s |
|---:|---:|---:|
| 1 | 8.8 | 6.6 |
| 2 | 8.4 | 4.5 |
| 4 | 2.9 | **5.3** |
| 8 | 1.3 | **5.3** |

- **Laya**: thêm worker làm throughput **giảm 6.7×**. Mỗi adapter giữ CUDA
  context riêng; 8 GB không đủ cho 8 context.
- **Deem**: 4 slot dùng chung KV cache của `llama-server`, throughput tăng
  1.18× rồi đi ngang.

Đây là phát hiện vận hành quan trọng nhất: **Laya phải chạy concurrency=1**.

### 2.4 Context length

| ctx | Laya ML | Deem Q4_K_M |
|---:|---:|---:|
| 128 | 115.1 ms | 152.0 ms |
| 512 | 116.3 ms | 276.1 ms |
| 1024 | 115.1 ms | 476.9 ms |
| 2048 | NOT_SUPPORTED | 803.1 ms |
| 3200 | NOT_SUPPORTED | 1176.8 ms |

Laya phẳng hoàn toàn (đã pad cố định về `max_len`), Deem tuyến tính theo context.
**Chỉ Deem xử lý được policy dài 3200 token trong ~1.18 s.**

---

## 3. Bộ nhớ

| cấu hình | VRAM sau load |
|---|---:|
| Laya English / Multilingual / Typed | ~2270–2330 MiB |
| Deem Q4_K_M (llama.cpp) | 5803 MiB |
| Cả 3 model Laya cùng lúc (stress) | 7626 MiB (sát trần 8151) |

Deem chiếm **2.5× VRAM** của Laya. Chạy Laya + Deem cùng lúc vừa đúng ranh giới
OOM — đó là lý do hệ hybrid phải dùng chiến lược evict, không giữ cả hai resident.

---

## 4. Đánh giá 3 phương án Rust

| Phương án | Điều kiện plan 8.4 | Kết quả |
|---|---|---|
| A. Orchestration layer | cần bottleneck đã chứng minh | **orchestration = 4.5 µs = 0.004%** → điều kiện KHÔNG thỏa. Đã xây + test (10/10 pass) để chứng minh, không để dùng production. |
| B. In-process inference | cần parity | **BLOCKED**: `lkarlslund/laya.cpp`, `monatis/ggmlc`, `aovestdipaperino/laya-rust` đều chưa build/chạy trên Windows + sm_120. Không có bằng chứng parity nên không đưa vào benchmark. |
| C. Custom CUDA core | cần bottleneck đã chứng minh | **KHÔNG LÀM**. 85% thời gian là kernel ModernBERT đã được cuDNN/torch tối ưu; viết lại để cạnh tranh với vendor library là rủi ro lớn hơn lợi ích. |

### 5 câu hỏi plan 8.6 yêu cầu

1. **Rust native nhanh hơn bao nhiêu?** — 0 µs trên phần nó ảnh hưởng
   (orchestration 4.5 µs, tức 0.004% latency).
2. **Phần nào thực sự được tối ưu?** — validate + check + batching policy.
3. **GPU kernel có nhanh hơn?** — Chưa thử, và **không nên thử** (xem mục 4).
4. **Memory overhead giảm bao nhiêu?** — Không đo được vì không có baseline
   overhead đáng kể để so.
5. **Cold startup cải thiện bao nhiêu?** — Laya cold start 5.4–8.0 s; giữ model
   sống trong tiến trình là giải pháp, nhưng đó là Python `laya.load` một lần,
   không cần Rust. Deem cold start 164 ms **vì** `llama-server` đã giữ model
   sống — minh hoạ đúng nguyên lý "warm model beats orchestration".

### Khuyến nghị

Giữ runtime hiện tại (`laya` Python/PyTorch + `llama.cpp` CUDA).
`rust-runtime/` giữ lại như **công cụ đo**, không đưa vào production.
Nếu sau này cần Rust, hãy làm vì **lý do khác** (deploy binary, không cần
Python), không phải vì lý do tốc độ — dữ liệu ở đây nói rõ tốc độ không nằm ở đó.

---

## 5. Ghi chú về phép đo

- Mọi config chạy **một process riêng** (`tools/run-perf-sequential.ps1`).
  Chạy chung một process làm VRAM không giải phóng: đo được 7766/8151 MiB và
  p50 1611 ms cho `laya-multilingual` — đó là **OOM thrash**, không phải tính chất
  model. Con số đó đã bị loại.
- Concurrency dùng **một adapter mỗi worker** (CUDA context không chia sẻ được).
- Warm-up 30 request, đo ≥40 request/config, p99 đều được ghi.
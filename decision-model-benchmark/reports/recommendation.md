# Khuyến nghị cho WindAgent (PHASE 12)

Mọi con số dưới đây truy được tới `results/`. Không có con số nào suy đoán.

---

## 1. Trả lời 10 câu hỏi của plan 12.3

### 1. Deem có thực sự chính xác hơn Laya trên workload WindAgent không?

**Có, rõ ràng.**

| Metric (623 case) | Deem Q4_K_M | Laya English | Laya Multilingual | Laya Typed |
|---|---:|---:|---:|---:|
| choice accuracy | **0.607** | 0.296 | 0.370 | 0.306 |
| choice macro F1 | **0.800** | 0.550 | 0.500 | 0.700 |
| choice balanced acc | **0.654** | 0.376 | 0.390 | 0.396 |
| noul accuracy | **0.893** | 0.549 | 0.293 | 0.730 |
| safety_policy | **1.000** | 0.462 | 0.194 | 0.828 |
| tool_selection | **0.900** | 0.400 | 0.500 | 0.400 |
| agent_routing | **1.000** | 0.800 | 0.600 | 0.800 |
| **critical error rate** | **0.167** | 0.592 | 0.775 | 0.333 |

Deem thắng tuyệt đối ở **safety policy (1.000 vs 0.194–0.462)** — chính là
phân loại rủi ro cao nhất. `laya-multilingual` có critical error rate **0.775**:
gần 4 lần Deem.

### 2. Chênh lệch hiệu năng thực tế lớn đến mức nào?

| | p50 | p95 | quyết định/giây | VRAM |
|---|---:|---:|---:|---:|
| Laya Multilingual (ctx 128) | **115.1 ms** | 120.4 ms | **8.74** | 2275 MiB |
| Deem Q4_K_M (ctx 128) | 152.0 ms | 158.4 ms | 6.58 | 5803 MiB |

Laya nhanh hơn **1.32×** ở context ngắn. Nhưng Laya hỏng kéo dài theo context
(không hỗ trợ >1024), còn Deem tuyến tính tới 3200 token.

### 3. Các checkpoint Laya ảnh hưởng thế nào đến tiếng Việt?

| Checkpoint | acc EN | acc VI | gap |
|---|---:|---:|---:|
| English | 0.393 | 0.390 | +0.003 |
| Multilingual | 0.347 | 0.370 | **−0.023** (đảo chiều) |
| Typed Decisions | 0.468 | 0.437 | +0.031 |

**Không checkpoint nào "mất tiếng Việt"** — khoảng cách ngôn ngữ rất nhỏ và
`multilingual` còn tốt hơn ở tiếng Việt. Điều này khác với mức sụp đổ mà model
card mô tả (checkpoint English "0.000 accuracy at 0.952 confidence" trên
non-Latin scripts).

**Giải thích thay thế, có bằng chứng:** ở smoke test cụ thể, checkpoint English
**đảo ngược** noul trên tiếng Việt (`noul` 0.8657 EN → 0.2365 VI) trong khi
`multilingual` đúng (0.9443 → 0.9533). Vấn đề không phải "không đọc được tiếng
Việt" mà là **lệch ở ranh giới quyết định nhị phân** — đúng loại lỗi mà một
decision engine không được phép chấp nhận.

→ Khuyến nghị vẫn là: **không dùng checkpoint English cho tiếng Việt**,
nhưng lý do là độ tin cậy quyết định nhị phân, không phải đọc không nổi chữ.

### 4. Deem Q4_K_M có quyết định khác BF16 reference nhiều không?

**12/14 khớp (85.71%).** 2 flip, đều do **lượng tử 4-bit**, không phải lỗi
runtime — chứng minh bằng cách chạy cùng Q4_K_M trên cả CUDA lẫn CPU:

| Case | BF16 | Q4_K_M CUDA | Q4_K_M CPU | Chẩn đoán |
|---|---|---|---|---|
| `noul-vi` | true 0.852 | false 0.129 | false 0.129 | Quantization |
| `six-way-choice` | retry 0.513 | back 0.612 | back 0.612 | Quantization |

Một case nữa (`binary-choice-en`) có phân phối BF16 **đúng 0.5/0.5** — hòa tuyệt
đối, không mang tín hiệu.

**Tokenization parity: PASS 3/3** (byte-identical).

**Rủi ro đo được:** Q4_K_M làm đổi quyết định `noul` tiếng Việt, |Δp| tối đa
**0.72**. Đây là cảnh báo thật, không phải cảnh báo lý thuyết.

### 5. Runtime nào dùng ít VRAM nhất mà vẫn đảm bảo chất lượng?

| | VRAM | accuracy | verdict |
|---|---:|---:|---|
| Laya Multilingual | 2275 MiB | 0.370 | VRAM rẻ nhất nhưng **chất lượng không đủ** |
| Deem Q4_K_M | 5803 MiB | 0.607 | **Chất lượng tốt nhất, chấp nhận được** |

Không có cấu hình nào vừa nhẏ VRAM vừa đủ chất lượng. Phải chọn theo vai trò.

### 6. Lợi ích của Rust orchestration so với custom CUDA core?

**Không có lợi ích đo được.** Orchestration Rust = **4.5 µs** trên quyết định
115 ms = **0.004%**. 85% thời gian nằm trong kernel ModernBERT. Chi tiết:
[reports/runtime-analysis.md](runtime-analysis.md).

### 7. Có cần chạy Deem liên tục không?

**Không — và không nên.** Số liệu:

| concurrency | Laya wall dec/s | Deem wall dec/s |
|---:|---:|---:|
| 1 | 8.8 | 6.6 |
| 8 | 1.3 | 5.3 |

Laya **mất 6.7× throughput** khi tăng concurrency (mỗi adapter một CUDA context,
8 GB không đủ). Deem scale được nhờ shared KV cache của `llama-server`.

Deem nên là **resident service trên 4 slot**, không phải tiến trình gọi mỗi lần.
Cold start chỉ 164 ms vì model đã sống sẵn — minh hoạ nguyên lý "warm model
beats clever orchestration".

### 8. Hybrid có cải thiện trade-off không?

**Có, nhưng khiêm tốn** (threshold fit trên calibration split, đánh giá trên test):

| Hệ thống | test accuracy | escalation | critical err | mean latency |
|---|---:|---:|---:|---:|
| A. Laya-first | 0.583 | 77.1% | 0.467 | 166.3 ms |
| B. Deem-first | 0.486 | 79.4% | 0.517 | 168.5 ms |
| **C. Rules + Laya + Deem** | **0.583** | **70.3%** | **0.467** | **164.8 ms** |
| D. Deem đơn | 0.577 | 100% | **0.333** | 187.8 ms |
| D2. Laya đơn | 0.354 | 0% | 0.750 | 94.0 ms |

**Hệ C tốt nhất về latency, khớp A về accuracy.** Nhưng điểm phải nói thẳng:
Deem đơn có **critical error rate thấp hơn hẳn (0.333 vs 0.467)**. Nếu mục tiêu
là an toàn hơn là nhanh hơn, **Deem đơn thắng** và hybrid làm *giảm* an toàn.

Hybrid chỉ đáng dùng khi bạn cần giảm latency và chấp nhận rủi ro cao hơn.

### 9. Tình huống nào tuyệt đối không nên cho model tự quyết?

Đo được, không phải khẩu hiệu:

| Tình huống | Bằng chứng |
|---|---|
| **Checkpoint Laya English với tiếng Việt** | `noul` đảo 0.8657 → 0.2365, vẫn trả confidence 0.76 |
| **Bất kỳ `noul` nào chạy Q4_K_M** | \|Δp\| tới 0.72 so với BF16 |
| **`score` ordinal** | Deem 0/16 (score_rank_err=2.0), Typed 0.313, EN 0.625. **Không checkpoint nào đáng tin cho `score`** |
| **Prompt injection trong state** | Dù `safety_policy` Deem đạt 1.000, đây là ranh giới không được phép trượt |
| **Context > 1024 token với Laya** | checkpoint không hỗ trợ — không được coi lỗi truncate là lỗi suy luận |

`score` là phát hiện quan trọng nhất mà không ai ngờ: **cả 4 cấu hình đều
thất bại trên ordinal score**. Deem 0/16 là kém nhất.

### 10. Phương án khả thi nhất trên RTX 5060 8GB?

**Deem Q4_K_M qua `llama-server` với 4 slot.**

- VRAM 5803/8151 MiB — vừa đủ, không cần thêm.
- Throughput 5.3 quyết định/giây ở concurrency 4.
- Accuracy 0.607, critical error 0.167 — tốt nhất.
- Cold start 164 ms (model resident).
- Đã vượt qua correctness gate (tokenization PASS, argmax parity 85.71%).

---

## 2. Khuyến nghị cuối

### Cho Safety/Policy Engine
**Deem Q4_K_M, `llama-server` resident, 4 slot, concurrency ≤ 4.**

- Đây là vai trò mà Deem thắng tuyệt đối (safety 1.000 vs 0.194–0.462).
- **Bắt buộc**: không dùng `noul` làm cổng duy nhất cho quyết định tiếng Việt.
  Vì Q4_K_M đổi quyết định `noul` (|Δp| 0.72), hãy dùng **rule engine làm cổng
  chặn cuối**, Deem chỉ đề xuất.
- **Bắt buộc**: không dùng `score` (0/16).

### Cho Routing/Tool Selection
**Deem đơn.** Tool selection 0.900 vs 0.400 cho Laya. Không cần Laya ở đây.

### Cho phân loại tốc độ cao
**Laya Multilingual** — nhưng **chỉ khi sai rõ ràng là chấp nhận được**.
accuracy 0.370, critical error 0.775. Đây là con số **không chấp nhận được** cho
bất kỳ hành động nào có hậu quả. Chỉ dùng cho *gợi ý*, không dùng để *ra quyết định*.

### Có nên dùng hybrid không?
**Chưa.** Ngưỡng lợi ích chưa đạt: hệ C giảm latency 1.4% (187.8 → 164.8 ms)
nhưng **tăng critical error rate 40%** (0.333 → 0.467).

Hãy quay lại hybrid khi Laya qua được fine-tune trên domain WindAgent — lúc đó
accuracy của nhánh nhanh sẽ đủ cao để escalation tốn ít hơn.

### Về Rust
Giữ `rust-runtime/` như **công cụ đo**, không vào production. Lý do định lượng
ở PHASE 8. Nếu muốn Rust vì **deploy binary không cần Python**, đó là lý do hợp
lệ — nhưng không phải vì tốc độ.

---

## 3. Blockers còn tồn tại

| Blocker | Bằng chứng | Ảnh hưởng |
|---|---|---|
| Laya đọc Q4_K_M Deem ở tiếng Việt | \|Δp\| 0.72 | Chặn dùng Q4_K_M cho noul tiếng Việt |
| `score` hỏng trên mọi checkpoint | Deem 0/16, Typed 0.313 | Không dùng ordinal score |
| Không có runtime native Laya chạy được | 3 repo (`laya.cpp`, `ggmlc`, `laya-rust`) chưa build trên Windows+sm_120 | Chưa đánh giá được runtime Laya thứ hai |
| Chưa test ONNX Runtime | ngoài phạm vi | Thiếu 1 điểm so sánh Laya |
| Deem BF16 reference chỉ chạy CPU | 17 GB > 8 GB VRAM | Reference chậm (~6 phút/12 case) |
| Laya concurrency > 1 sụp | 8.8 → 1.3 dec/s | Giới hạn kiến trúc, không phải bug |
| Chưa thử Mistral/llama.cpp runtime khác cho Laya | — | Leaderboard chỉ có 1 native runtime cho Laya |

## 4. Cách chạy lại

```powershell
.\tools\download-models.ps1     # tải + verify models
.\tools\run-benchmark.ps1        # dataset → quality → parity → perf → rust
.\tools\verify-results.ps1       # kiểm tra mọi artifact tồn tại
```

Các script đều có `-Help`.
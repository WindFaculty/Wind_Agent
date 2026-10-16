# Điều tra độ trễ Laya: 33 ms hay 116 ms?

Tài liệu này ghi lại **quá trình tìm ra con số đúng**, kể cả các giả thuyết
đã bị bác bỏ. Bởi vì báo cáo chỉ đáng tin nếu nó nói rõ điều gì đã thử và điều
gì không có tác dụng.

## 1. Triệu hiện

| Nguồn | Pattern đo | p50 |
|---|---|---:|
| `smoke_laya.py` (bản đầu) | 1 lần gọi đơn lẻ | 33–37 ms |
| `probe_laya.py` | 30 warm-up + 60 lần | 108 ms |
| `ab_laya_latency.py` | 5 pattern, 30 warm-up + 60 lần | 119–124 ms |
| `ab_state_vs_warmup.py` | xen kẽ EN/VI, 40 warm-up mỗi state | 116–119 ms |
| `investigate_laya_latency.py` | 4 experiment, 30 warm-up + 60 lần | **112–114 ms** |
| `smoke_laya.py` (đã sửa, 60 lần) | lặp lại đủ nhiều | **121.5 ms** |
| **performance benchmark** (40 warm-up + 40 đo) | workload thật | **113–120 ms** |

**Kết luận: ~112–121 ms.** Con số 33 ms là nhiễu của một lần gọi đơn lẻ
chưa ổn định, không phải đặc tính của runtime.

## 2. Ba giả thuyết bị bác bỏ (đã đo, không phải suy đoán)

### 2.1 "Overhead của adapter Python"

Đo thẳng `agent.predict()`, bypass toàn bộ adapter:

| đường đi | p50 |
|---|---:|
| qua `LayaAdapter.decide` | 112.5 ms |
| `agent.predict` trực tiếp | **112.4 ms** |

→ Không đổi.

### 2.2 "State dài hơn thì chậm hơn"

| state | p50 |
|---|---:|
| `"hi"` (2 ký tự) | 118.0 ms |
| 1,200 token | 114.0 ms |

→ Không đổi. Laya pad cố định về `max_len=512` nên độ dài state không đổi
chi phí.

### 2.3 "GPU thiếu `cuda.synchronize()`"

Bọc `torch.cuda.synchronize()` hai đầu mỗi lần đo: **119.98 ms**. Không đổi.

### 2.4 "Độ dài text option quyết định"

`option_length_effect.py` — 4 option ngắn (`x/y/z/w`, mô tả `1/2/3/4`) so với
4 option dài (`execute`/`ask_approval`/…, mô tả văn xuôi), cùng số option,
cùng instructions:

| cấu hình | p50 |
|---|---:|
| option ngắn, 4 | 115.4 ms |
| option dài, 4 | 115.9 ms |
| option dài, instruction ngắn | 116.1 ms |
| option ngắn, **12 option** | 115.1 ms |

→ **Không đổi.** Độ dài option và số option đều không ảnh hưởng đáng kể
ở cỡ này.

### 2.5 "GPU bị hạ xuống tần số" — giả thuyết của tôi, SAI

Tôi từng đo thấy một lần **22.7 ms** ở 2775 MHz / 53 W, và giả thuyết rằng
các lần đo 115 ms là do GPU bị downclock. `gpu_power_state_effect.py` kiểm
tra trực tiếp:

| trạng thái | SM MHz | power | p50 |
|---|---:|---:|---:|
| GPU lạnh, P0 | 2432 | 27.8 W | 105.7 ms |
| sau 30 s tải liên tục | 2493 | 28.6 W | 105.6 ms |
| sau 20 s nhàn rồi | 2451 | 27.6 W | 106.9 ms |

GPU **luôn ở P0** ở cả ba lần. Tần số 2432 MHz cho 105 ms, còn 2790 MHz cho
112 ms — tần số **không giải thích** chênh lệch. Giả thuyết bị bác bỏ.

Và khi chạy lại **đúng script đã cho 22.7 ms**, kết quả là **112.7 ms**.

→ Con số 22.7 ms **không tái lập được**. Nó là một nhiễu đo chưa được giải thích
đầy đủ, và tôi **không dùng nó** trong bất kỳ kết luận nào. Mọi con số trong
báo cáo đều lấy từ các lần đo lặp lại được (≥30 warm-up, ≥40 mẫu).

## 3. Cái thật sự chiếm thời gian

`profile_laya_internals.py` — cProfile trên `agent.predict` thật:

```
172441 function calls trong 3.399 s  (=> 113 ms/call)

  ncalls  tottime  hàm
    3840    0.920s  torch._C._nn.linear          27%
    3570    0.244s  TensorBase.float
    1680    0.187s  modernbert.py:177(rotate_half)
```

Cumulative: `ModernBertForMaskedLM.forward` = 2.885 s / 3.399 s = **85%**.

**85% thời gian là forward pass ModernBERT-large.** Phần còn lại:
- request parse: **0.003 ms** (0.003%)
- validation + response build ở Rust: **0.006–4.5 µs** (0.004%)

## 4. Hệ quả cho PHASE 8

Plan 8.1 yêu cầu profile trước rồi mới tối ưu. Profile nói rằng tầng
orchestration không tồn tại để tối ưu: nó chiếm **0.004%**.

Con đường đúng là **giảm số call** — batching câu hỏi đã cho thấy 8 câu hỏi
chỉ tốn thêm 3.6 ms (tức 68.3 quyết định/giây so với 8.8), và điều đó không
cần Rust.

Chi tiết: [reports/runtime-analysis.md](runtime-analysis.md).

## 5. Bài học về phép đo

Con số 33 ms ở đầu tiên nghe có vẻ tốt và gần như đã được dùng. Nó sai.
Một phép đo đơn lẻ không có warm-up là **không phải phép đo** — nó đo
trạng thái khởi tạo, không đo thời gian chạy.

Quy tắc đã áp dụng cho toàn bộ benchmark: **≥30 warm-up, ≥40 mẫu đo, luôn
kèm CI 95% và trạng thái GPU cùng lúc đọc.**
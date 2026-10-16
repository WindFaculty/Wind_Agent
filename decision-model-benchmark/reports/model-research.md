# Model Research — Deem-9B-v1 vs Laya

Nguồn: tài liệu chính thức (HF model card, GitHub README/source) + đo thực tế trên máy này.
Mọi con số trong cột "đo" đều lấy từ `results/raw/*.json`, không suy diễn.

---

## 1. Deem-9B-v1

| Thuộc tính | Giá trị | Nguồn |
|---|---|---|
| Model ID | `LibertAIDAI/deem-9b-v1` (BF16), `mradermacher/deem-9b-v1-GGUF` (GGUF) | HF API |
| Revision (BF16) | `8063b7f1cdb35f44a8cc35bbc34392b6aa2bd272` | HF API, 2026-10-12 |
| Revision (GGUF) | `ca2c84b5242d670ed8794e7c2a0089c1b3e0375b` | HF API, 2026-10-12 |
| Kiến trúc | Qwen3.5-9B-Base + LoRA merged | model card |
| GGUF arch tag | `qwen35` | HF `gguf.architecture` + llama.cpp load thành công |
| Tham số | 9B | tên checkpoint |
| Checkpoint dùng đo | `deem-9b-v1.Q4_K_M.gguf`, 5,629,109,600 byte | đo |
| Reference đo | `model.safetensors` BF16, 17,898,830,606 byte | đo |
| Context (GGUF metadata) | 262,144 | HF `gguf.context_length` |
| Giới hạn option/question | 26 chữ cái **single-token** (A–Z). Server trả 422 nếu > 26 | `serve/deem_server.py:181` |
| License | Apache-2.0 | HF metadata |
| GPU | Có (llama.cpp CUDA 13.4, đo thật) | đo |

### 1.1 Cơ chế readout — đây là điểm mấu chốt

Deem **không sinh văn bản**. Đọc source chính thức (`vendor/deem/src/deem/format.py`):

```
<state>
{canonical JSON, sorted keys, ensure_ascii=False, angle-brackets escaped}
</state>

Question 1: {instructions}
Options:
(A) {option}: {description}
Answer 1: (          <-- answer slot, đọc hidden state tại đây
```

- Prompt kết thúc bằng `Answer k: (`, **không** có newline.
- Logits đọc tại vị trí token cuối qua `lm_head`, rồi **chỉ lấy các row của chữ cái** A–Z
  (`serve/deem_server.py:234-235`).
- Softmax **chỉ trên các chữ cái hợp lệ** của câu hỏi đó, không phải toàn bộ vocab
  (`format.py:439` `_valid_letter_logits`).
- `noul` dùng 2 chữ cái: `[not-true, true]`, lấy `softmax(z)[1]` (`format.py:476-477`).
- Không có `add_special_tokens` (`serve/deem_server.py:247`).

Hệ quả: **đánh giá Deem bằng text do llama-cli sinh ra là vô nghĩa** — đúng như cảnh báo trong kế hoạch.

### 1.2 Runtime đã xác minh

| Runtime | Trạng thái | Bằng chứng |
|---|---|---|
| **Official PyTorch** (`torch` + `transformers`, BF16) | **PASS**, CPU | `results/raw/deem-parity.json` |
| **llama.cpp b11570 + CUDA 13.4**, GGUF Q4_K_M | **PASS**, có readout đúng | `results/raw/deem-parity-verdict.json` |
| Official Rust CPU runtime (`deem/rust/`) | **BLOCKED** | repo chỉ có runtime cho **0.8B**, không phải 9B |

### 1.3 Vì sao llama.cpp đọc được (và bằng chứng)

`llama-server` `/completion` với `n_probs=999` trả `completion_probabilities[0].top_logprobs`
là **log-softmax toàn vocab** tại đúng answer slot. Đo thực tế:

- Token id chữ cái single-token: `A`=32, `B`=33, … (`llama-tokenize` xác nhận)
- Với 26 chữ cái, softmax trên tập con = chuẩn hóa lại `top_logprobs` trên đúng tập đó.
  Đẳng thức này đúng vì `logprob_i = z_i - logsumexp(z)`, hằng số bị trừ đi khi
  softmax trên tập con nên triệt tiêu. Adapter vẫn **kiểm tra thiếu chữ cái và ném lỗi**,
  không âm thầm coi là xác suất 0.

**Tokenization parity: PASS 3/3** — prompt render bằng `build_prompt()` chính thức,
tokenize bằng HF tokenizer và `llama-tokenize --no-bos`, kết quả giống hệt từng token.

### 1.4 Kết quả parity (đo thật, 12 case / 14 quyết định)

| Mức | Kết quả |
|---|---|
| Tokenization | **PASS** 3/3 |
| Phân phối hợp lệ (sum≈1, finite, không NaN) | **PASS** 14/14 |
| Tính quyết định (determinism) | **PASS** — lặp lại ra kết quả giống hệt |
| **Argmax parity** | **12/14 = 85.71%** (2 flip) |
| Max |Δp| toàn bộ | 0.72293 |
| Max |Δp| trừ các case flip | 0.228532 |
| Median |Δp| | 0.025768 |
| llama.cpp CUDA vs llama.cpp CPU | 13/14 = 92.86% |

**Phân rã nguyên nhân 2 flip** (không phải phỏng đoán):

| Case | bf16 | Q4_K_M CUDA | Q4_K_M CPU | Chẩn đoán |
|---|---|---|---|---|
| `noul-vi` | true 0.852 | false 0.129 | false 0.129 | **Quantization** — 2 backend llama.cpp giống hệt nhau, lệch 0.72 so với bf16 |
| `six-way-choice` | retry 0.513 | back 0.612 | back 0.612 | **Quantization** — 2 backend giống nhau |

Ngoài ra `binary-choice-en` có phân phối bf16 **đúng 0.5/0.5** (hòa tuyệt đối); CUDA và CPU
lệch ngược nhau vì hòa không mang tín hiệu quyết định nào.

→ **Giả thuyết "sai readout" bị bác bỏ**: trên mọi flip có ý nghĩa, CUDA và CPU của
llama.cpp cho cùng đáp án. Đường đọc letter-slot không phụ thuộc backend. Chênh lệch
đến từ **lượng tử 4-bit**.

**Gate status: `PARITY_PARTIAL`** — dùng được cho leaderboard nếu công bố tỉ lệ flip,
nhưng **không** dùng làm mặc định cho routing tiếng Việt có tính an toàn.

### 1.5 Rủi ro đã đo

- Q4_K_M đổi quyết định tiếng Việt rõ rệt (|Δp| tối đa **0.72** trên `noul-vi`).
- `noul` là primitive dễ vỡ nhất: 1 số 0.85 → 0.13 là đảo cả quyết định.
- Câu hỏi > 26 option bị backend từ chối (giới hạn single-token letter).

---

## 2. Laya

| Thuộc tính | English | Multilingual | Typed Decisions |
|---|---|---|---|
| Model ID | `convaiinnovations/laya` (root) | `convaiinnovations/laya` (subfolder `multilingual`) | `convaiinnovations/laya` (subfolder `typed-decisions`) |
| Revision | `7b928d828b7b0e022f929d9bd2e44165aa270148` (cả 3, HF API 2026-10-12) | | |
| Backbone | ModernBERT-large | mmBERT-base | ModernBERT-large |
| Tham số | 421M | 322M | 421M |
| File (đo) | 842,609,210 B | 643,835,514 B | 842,609,220 B |
| Kiến trúc | encoder 2 chiều + head 2 layer + option-marker scorer + act/escalate head | | |
| Context mặc định | `max_len=512`, `head_max_len=192` | `max_len=1024`, `head_max_len=256` | `max_len=1024`, `head_max_len=256` |
| Context mở rộng | không | tới 8,192 (mmBERT + RoPE) | không |
| Precision | safetensors, `amp_dtype: bf16` | | |
| License | Apache-2.0 | | |

Đọc trực tiếp từ `models/laya-*/rl_agent_config.json`.

### 2.1 Cơ chế quyết định

- **Không autoregressive**: không sinh token, không có text để parse.
- Mỗi option được chấm tại **token `[MASK]` riêng**, softmax trên các option của câu hỏi đó.
- Answer space định nghĩa lúc request → schema mới không cần train lại.
- Mọi câu hỏi trong **một** forward pass.
- `Router` phát hiện script/ngôn ngữ rồi chọn checkpoint.

### 2.2 Runtime đã xác minh

| Runtime | Trạng thái | Bằng chứng |
|---|---|---|
| **`pip install laya` 0.4.6, PyTorch, CUDA** | **PASS**, cả 3 checkpoint | `logs/smoke-laya-*.txt` |
| ONNX Runtime (`laya[onnx]`) | chưa thử | ngoài phạm vi hiện tại |
| `lkarlslund/laya.cpp` | chưa thử | repo tồn tại, không build |
| `monatis/ggmlc` | chưa thử | repo tồn tại, không build |
| `aovestdipaperino/laya-rust` | chưa thử | repo tồn tại, không build |

Lưu ý: các repo trên **không nằm trong repo chính thức** (`NandhaKishorM/laya`).
Chưa có bằng chứng chạy được trên Windows + sm_120.

### 2.3 Đo thực tế (smoke, 3 câu hỏi/call)

| Checkpoint | Cold load | EN latency | VI latency |
|---|---|---|---|
| english | 3.432 s | 33.64 ms | 33.64 ms (chung batch) |
| multilingual | 4.283 s | 341.3 ms (đầu) / 21.06 ms | 21.06 ms |
| typed-decisions | 2.585 s | 351.49 ms (đầu) / 32.34 ms | 32.34 ms |

Số đầu tiên của multilingual/typed là **first call sau load** (warm-up), không phải steady-state.

### 2.4 Phát hiện quan trọng về tiếng Việt

Cùng một state tiếng Việt, cùng câu hỏi `refund_requested`:

| Checkpoint | EN state | **VI state** |
|---|---|---|
| english | noul = **0.8657** | noul = **0.2365** ← sai (đảo ngược) |
| multilingual | noul = 0.9443 | noul = **0.9533** ← đúng |
| typed-decisions | noul = 0.6985 | noul = **0.1558** ← sai |

Checkpoint English **đảo ngược quyết định** trên tiếng Việt, và vẫn trả confidence cao
(0.2365 → `answer_confidence` 0.7635 = "chắc là không"). Đúng như README cảnh báo:
"the English checkpoint collapses on non-Latin scripts… stays confident while being wrong".

Typed-decisions cũng sai trên tiếng Việt — nó fine-tune cho 4 workflow cụ thể
(invoice/security/service/agent-trace), không phải mô hình đa ngôn ngữ.

→ **Không được dùng `laya` (English) cho tiếng Việt.** Đây là rủi ro correctness,
không phải rủi ro chất lượng nhẹ.

### 2.5 Điểm yếu đã công bố (cần tự kiểm lại trên dữ liệu mình)

- `action.act_probability` gần như luôn = 1.0, không dùng được làm confidence gate.
- `score` là primitive yếu nhất.
- Checkpoint base gần ngẫu nhiên trên typed-decisions zero-shot (0.362 vs 0.318 random).

---

## 3. Kết luận PHASE 1

| Yêu cầu exit gate | Trạng thái |
|---|---|
| Cả hai model có nguồn tải xác định | ✅ |
| ≥1 runtime khả thi chứng minh bằng tài liệu **hoặc smoke test** | ✅ 4/4 smoke test PASS (Deem bf16 CPU, Deem Q4_K_M CUDA, Laya English/ML/TD CUDA) |

Điểm cần nêu rõ cho người đọc báo cáo: Deem là **model sinh quyết định từ logits**,
nên mọi phép so sánh phải đi qua letter-slot readout. Đã chứng minh bằng
`results/raw/tokenization-parity.json` + `deem-parity-verdict.json`.
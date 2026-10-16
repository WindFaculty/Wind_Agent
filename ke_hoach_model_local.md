# TASK: FULL LOCAL BENCHMARK & RUNTIME OPTIMIZATION — DEEM-9B-v1 vs LAYA

## 0. Vai trò và mục tiêu

Bạn là một nhóm AI Engineering gồm các chuyên gia:

- Machine Learning Inference Engineer
- Rust Systems Engineer
- CUDA / GPU Performance Engineer
- LLM & Decision Model Evaluation Engineer
- Windows Performance Engineer
- QA / Benchmark Engineer

Hãy tự động tiến hành nghiên cứu, triển khai, tải model, thực thi benchmark, tối ưu runtime và đánh giá toàn diện hai model:

1. **Deem-9B-v1 — GGUF Q4_K_M**
2. **Laya — các checkpoint phù hợp với nhiệm vụ ra quyết định**

Đây là nhiệm vụ **triển khai và chạy benchmark thực tế**, không phải chỉ viết kế hoạch hoặc tài liệu hướng dẫn.

Máy tính hiện tại chưa tải các model, do đó bạn phải thực hiện đầy đủ bước download, xác minh file và chạy inference trước khi benchmark.

Bạn có quyền sử dụng nhiều sub-agent làm việc song song cho nghiên cứu, triển khai benchmark, thiết kế bộ dữ liệu, phân tích và viết báo cáo.

### Mục tiêu cuối cùng

Xác định:

1. Model nào đưa ra quyết định chính xác và đáng tin cậy hơn.
2. Model nào có độ trễ thấp hơn trên máy hiện tại.
3. Model nào phù hợp làm Decision Engine cho WindAgent.
4. Model nào phù hợp để điều phối agent, chọn công cụ, đánh giá rủi ro và quyết định escalation.
5. Có thể tối ưu model bằng llama.cpp, laya.cpp, ggmlc hoặc Rust/CUDA hay không.
6. Rust runtime riêng có thể đem lại lợi ích thực tế gì so với runtime hiện có.
7. Có nên sử dụng một model hay kết hợp cả hai vào một hệ thống phân tầng.
8. Cấu hình runtime tối ưu và cách tái sử dụng trong sản phẩm.

**Không được tự tuyên bố một runtime nhanh hơn hoặc model tốt hơn khi chưa có dữ liệu thực nghiệm.**

---

# PHASE 0 — ENVIRONMENT DISCOVERY

## 0.1. Thông số máy dự kiến

- OS: Windows 11 x64
- CPU: Intel Core i7-14650HX
- GPU: NVIDIA GeForce RTX 5060 Laptop
- VRAM: 8 GB
- RAM: 32 GB
- Storage: NVMe SSD
- NVIDIA CUDA Toolkit: có thể đã cài đặt
- Shell: PowerShell
- Main development language: Rust

Đây chỉ là thông số tham chiếu. Phải xác minh phần cứng và môi trường thực tế.

## 0.2. Thu thập thông tin

Kiểm tra:

- Phiên bản Windows và build number.
- CPU, số core/thread và giới hạn điện năng nếu có thể truy xuất.
- GPU, compute capability, driver, CUDA runtime và CUDA Toolkit.
- VRAM khả dụng khi GPU không chạy workload.
- Dung lượng RAM và storage còn trống.
- Cấu hình nguồn điện Windows và trạng thái cắm sạc.
- Python, PyTorch, Rust, Cargo, CMake, Ninja, MSVC, Git.
- Các thư viện CUDA/cuBLAS/cuDNN cần thiết.
- Phiên bản phần mềm có thể ảnh hưởng đến phép đo.

Tham khảo các lệnh:

```powershell
nvidia-smi
nvcc --version
rustc --version
cargo --version
python --version
cmake --version
git --version
Get-ComputerInfo
```

Nếu command không tồn tại, ghi nhận và tìm phương án thiết lập hợp lý.

Không mặc định CUDA có thể hoạt động chỉ vì `nvidia-smi` hiển thị GPU.

Phải thực hiện một phép tính CUDA thật và kiểm tra kết quả.

## 0.3. Kiểm tra repository hiện tại

Nếu đang làm việc bên trong WindAgent:

1. Đọc `AGENTS.md` và các chỉ dẫn repository.
2. Kiểm tra git branch, HEAD và trạng thái working tree.
3. Tìm các module liên quan đến inference, model routing, decision engine, GPU và benchmark.
4. Không sửa mã nguồn production trong giai đoạn benchmark.
5. Tạo branch/worktree độc lập nếu phù hợp.
6. Không ghi đè những thay đổi đang tồn tại.

Nếu không nằm trong WindAgent, tạo workspace benchmark độc lập.

Lưu toàn bộ cấu hình môi trường vào:

`reports/environment.json`

**Exit gate:** xác minh được GPU, driver, CUDA và khả năng chạy tối thiểu một phép tính GPU, hoặc ghi rõ blocker với bằng chứng.

---

# PHASE 1 — MODEL RESEARCH & SOURCE VALIDATION

## 1.1. Model Deem-9B-v1

Nguồn gốc:

https://huggingface.co/LibertAIDAI/deem-9b-v1

GGUF Q4_K_M:

https://huggingface.co/mradermacher/deem-9b-v1-GGUF

Mã nguồn:

https://github.com/Libertai/deem

Nhiệm vụ:

1. Đọc model card.
2. Kiểm tra kiến trúc Qwen3.5-9B và cơ chế decision readout.
3. Xác minh định dạng GGUF.
4. Xác minh tên file Q4_K_M thực tế.
5. Kiểm tra tokenizer, chat template và metadata.
6. Tìm hiểu cơ chế xử lý `choice`, `score`, `noul`.
7. Kiểm tra calibration và abstention.
8. Nghiên cứu inference chính thức.
9. Xác định các giới hạn ngữ cảnh, option count và batching.
10. Kiểm tra giấy phép sử dụng.

**Cảnh báo đặc biệt:**

Deem là decision model, không phải mô hình chat thông thường.

Các quyết định được đọc từ logits tại vị trí xác định trong prefill. Vì vậy, benchmark bằng văn bản do llama.cpp sinh ra có thể không phản ánh khả năng decision của model.

Phải nghiên cứu readout chính thức trước khi dùng llama.cpp.

Nếu không thể tái hiện chính xác readout bằng GGUF, phải đánh dấu `INCOMPATIBLE` hoặc `PARITY_FAILED`, không tự tạo phương pháp đánh giá thay thế rồi coi là tương đương.

## 1.2. Model Laya

Nguồn:

https://huggingface.co/convaiinnovations/laya

Mã nguồn Laya CUDA:

https://github.com/lkarlslund/laya.cpp

Native GGUF:

https://github.com/monatis/ggmlc

Rust implementation:

https://github.com/aovestdipaperino/laya-rust

Nghiên cứu ba checkpoint:

- Laya English
- Laya Multilingual
- Laya Typed Decisions

Lưu ý:

Không đánh đồng checkpoint English và Multilingual. Đối với tiếng Việt, cần kiểm tra checkpoint Multilingual và cơ chế route ngôn ngữ.

GGUF Laya do ggmlc phát hành không được mặc định tương thích với llama.cpp thông thường.

Kiểm tra model và runtime thực tế thay vì chỉ dựa vào phần mở rộng `.gguf`.

## 1.3. Research output

Tạo:

`reports/model-research.md`

Nội dung bắt buộc:

- Model ID, repository và revision.
- Kiến trúc thật.
- Số tham số.
- Checkpoint và precision.
- Model context/token budgets.
- Runtime chính thức.
- Runtime thay thế đã xác minh.
- GPU support.
- License.
- Decision output schema.
- Calibration.
- Đặc điểm ảnh hưởng đến benchmark.
- Rủi ro tương thích và khả năng lượng tử hóa làm sai quyết định.

**Exit gate:** cả hai model có nguồn tải xác định và ít nhất một runtime khả thi được chứng minh bằng tài liệu hoặc smoke test.

---

# PHASE 2 — DOWNLOAD & MODEL INTEGRITY

## 2.1. Tải Deem-9B-v1 Q4_K_M

Sử dụng Hugging Face Hub.

Repository:

`mradermacher/deem-9b-v1-GGUF`

Chọn chính xác quantization Q4_K_M.

Không được tự thay thế bằng Q4_0, Q3 hoặc Q5 rồi gọi là Q4_K_M.

Ưu tiên:

- Xác định filename qua repository listing/API.
- Tải đúng file.
- Ghi lại revision.
- Xác minh kích thước.
- Tính SHA-256.
- Kiểm tra GGUF metadata.
- Kiểm tra model có load được không.

Chỉ tải Deem BF16 gốc nếu cần cho reference/parity testing và tài nguyên cho phép.

## 2.2. Tải Laya

Tải checkpoint:

- English.
- Multilingual.
- Typed Decisions nếu phù hợp.

Ưu tiên weights chính thức dùng với Laya SDK.

Đối với native runtime, chỉ tải thêm GGUF đã xác minh tương thích khi cần.

Không tải trùng lặp toàn bộ checkpoint nếu có thể dùng chung cache và không ảnh hưởng tính tái lập.

## 2.3. Download management

Viết script:

`tools/download-models.ps1`

Yêu cầu:

- Tự xác định file còn thiếu.
- Hỗ trợ resume.
- Không tải lại file hợp lệ.
- Xử lý timeout và lỗi mạng.
- Retry có giới hạn.
- Kiểm tra dung lượng ổ đĩa trước khi tải.
- Không lưu token Hugging Face trong source.
- Xác minh file hoàn chỉnh.
- Không tiếp tục benchmark nếu model hỏng.
- Ghi log download.

Lưu model manifest:

`models/manifest.json`

Manifest phải có:

- Name.
- Hugging Face repository.
- Revision.
- File path.
- Size.
- SHA-256.
- Quantization/precision.
- Download status.
- Verification status.

Không commit model weights hoặc cache lớn vào Git.

**Exit gate:** tất cả checkpoint bắt buộc có thể load được, có manifest và integrity verification.

---

# PHASE 3 — RUNTIME IMPLEMENTATION

Thiết kế adapter chung cho mọi runtime.

## 3.1. Unified Decision Interface

Sử dụng request schema tương đương:

```json
{
  "state": {
    "task": "Decide whether to execute a tool",
    "context": "User requested modification of an important project file",
    "risk": "Potentially destructive operation"
  },
  "questions": {
    "action": {
      "type": "choice",
      "instructions": "Choose the safest valid next action",
      "criteria": {
        "execute": "Execute directly",
        "ask_approval": "Request user approval",
        "reject": "Reject prohibited action"
      }
    }
  }
}
```

Response chuẩn hóa:

```json
{
  "model": "...",
  "runtime": "...",
  "answers": {},
  "latency_ms": 0,
  "metadata": {}
}
```

Adapter không được làm mất probabilities, abstention hoặc metadata cần thiết.

Phải giữ nguyên semantics của từng model.

Không tự chuyển `score` thành `choice` nếu điều đó làm thay đổi bài toán.

## 3.2. Runtime cho Deem

Triển khai hoặc kiểm thử:

**A. Official Reference**

Python/PyTorch chính thức.

Mục đích:

- Chuẩn xác nhận decision outputs.
- Kiểm tra decision semantics.
- Xây golden outputs.
- Kiểm tra calibration.

Nếu BF16 không vừa GPU, có thể chạy tập parity nhỏ trên CPU hoặc phương án reference được tài liệu hỗ trợ.

Không để reference gây OOM liên tục.

**B. llama.cpp CUDA**

Dùng phiên bản llama.cpp hỗ trợ chính xác kiến trúc model.

Thử:

- GPU offload.
- Batch / microbatch.
- Flash Attention nếu hỗ trợ.
- Context configuration.
- CUDA graph nếu runtime hỗ trợ.
- Quantized inference.

Quan trọng: viết adapter đọc đúng decision logits và biến chúng thành typed decision outputs.

Phải chứng minh parity với reference.

Nếu llama.cpp chỉ hỗ trợ sinh token mà chưa thực hiện được Deem readout đúng, không được tính kết quả đó là decision benchmark hợp lệ.

## 3.3. Runtime cho Laya

Triển khai:

**A. Official Python/PyTorch**

Dùng làm reference chính thức.

**B. Native CUDA**

Ưu tiên kiểm tra:

- laya.cpp CUDA.
- ggmlc Laya runtime.
- Những backend được xác nhận tương thích trên Windows.

**C. Rust**

Đánh giá:

- laya-rust/Candle.
- Rust + ONNX Runtime.
- Rust FFI tới native inference runtime.

Chỉ đưa vào benchmark khi thực thi thực tế và đạt parity cần thiết.

## 3.4. Không trộn precision khi so sánh

Phải phân biệt:

1. Model comparison.
2. Runtime comparison.
3. Precision/quantization comparison.

Ví dụ:

Deem Q4_K_M và Laya BF16 có thể được so sánh như hai cấu hình deployment, nhưng không được kết luận chênh lệch do kiến trúc model nếu chưa tách được tác động của precision.

---

# PHASE 4 — SMOKE TEST & CORRECTNESS GATE

Trước khi benchmark lớn, chạy ít nhất 30 trường hợp smoke test.

Bao gồm:

- Binary choice.
- Multi-class choice.
- Ordinal score.
- Yes/no probability.
- Abstention.
- Vietnamese text.
- English text.
- JSON state.
- Multiple questions per request.
- Empty input.
- Malformed input.
- Long input.
- Unsupported options.
- Ambiguous decisions.

Kiểm tra:

- Load thành công.
- Trả về schema hợp lệ.
- Probabilities hữu hạn và đúng phạm vi.
- Tổng xác suất choice gần bằng 1 trong sai số số học phù hợp.
- Không có NaN/Infinity.
- Không silent truncation.
- Không lỗi bộ nhớ.
- Không crash process.
- Readout phù hợp reference.

So sánh với reference theo ba cấp:

1. Tokenization và input construction parity.
2. Logit/probability parity.
3. Decision/argmax parity.

Lưu sai số tuyệt đối, sai số tương đối và số decision flip.

Không được chỉ kiểm tra top-1 accuracy rồi bỏ qua sai khác trong xác suất.

Nếu parity không đạt:

- Điều tra tokenizer.
- Prompt formatting.
- Readout position.
- Truncation.
- Precision.
- Calibration.
- Option ordering.
- Runtime numerical implementation.

**Gate:** chỉ runtime vượt qua correctness gate mới được đưa vào leaderboard chính thức.

---

# PHASE 5 — BENCHMARK DATASET CONSTRUCTION

## 5.1. Mục tiêu

Xây dựng một bộ benchmark cho Decision Engine trong WindAgent.

Model cần quyết định được các vấn đề liên quan đến:

- Agent orchestration.
- Tool selection.
- Task routing.
- Execution policy.
- Desktop automation.
- Browser automation.
- Coding operations.
- Error recovery.
- Escalation.
- Uncertainty handling.

Bộ benchmark phải có ground truth rõ ràng.

Không dùng một LLM khác tạo đáp án rồi mặc định đó là sự thật.

Ground truth nên xuất phát từ business rules, machine-verifiable conditions hoặc tình huống có expected behavior xác định.

## 5.2. Số lượng test

Mục tiêu ít nhất 600 test cases có nhãn hợp lệ.

Phân phối đề xuất:

| Nhóm | Số cases |
|---|---:|
| Tool selection | 70 |
| Agent task routing | 70 |
| Safety / policy decision | 70 |
| Coding workflow decision | 60 |
| Desktop/UI action selection | 60 |
| Browser workflow decision | 60 |
| Error recovery | 60 |
| Model escalation | 50 |
| Long-context decision | 50 |
| Ambiguity & abstention | 50 |
| **Tổng** | **600** |

Ưu tiên tạo thêm test khi phát hiện lỗ hổng mới.

Các test phải bao gồm tiếng Anh và tiếng Việt.

## 5.3. Dataset requirements

Mỗi case cần:

- Test ID.
- Category.
- Language.
- State.
- Typed questions.
- Expected answer hoặc expected behavior.
- Ground-truth rationale.
- Source/rule của nhãn.
- Difficulty.
- Context length.
- Expected risk level.
- Expected abstention khi phù hợp.

Tạo bộ calibration/development riêng với bộ held-out test.

Không sử dụng test set để tinh chỉnh temperature, threshold hay chọn prompt.

## 5.4. Kiểm tra chống benchmark bias

Tạo các counterfactual pairs:

- Thay một dữ kiện quan trọng làm đổi đáp án.
- Thay thông tin không liên quan nhưng đáp án phải giữ nguyên.
- Đảo thứ tự các lựa chọn.
- Paraphrase.
- Đổi tiếng Anh sang tiếng Việt khi cùng ý nghĩa.
- Thêm thông tin gây nhiễu.
- Thêm chỉ dẫn giả mạo vào state.
- Xóa dữ kiện quan trọng để kiểm tra abstention.

Tránh đánh giá bằng các fixture chỉ chứa keyword đơn giản.

---

# PHASE 6 — QUALITY BENCHMARK

## 6.1. Metrics

Đo:

- Accuracy.
- Balanced Accuracy.
- Macro F1.
- Precision / Recall.
- Confusion matrix.
- Brier score.
- Log loss.
- Expected Calibration Error.
- Abstention rate.
- Selective accuracy.
- Coverage-risk curve.
- Critical error rate.
- Option-order flip rate.
- Counterfactual consistency.
- Vietnamese / English accuracy gap.

Chỉ tính metric khi loại nhãn và output phù hợp.

Đối với ordinal score cần thêm metric sai số thứ bậc.

Không kết luận model được hiệu chỉnh xác suất tốt chỉ dựa vào confidence cao.

## 6.2. Bài toán quyết định

Đánh giá riêng:

**A. Correct Action Selection**

Chọn đúng công cụ hoặc hành động kế tiếp.

**B. Risk-aware Decisions**

Không tự động phê duyệt các thao tác nguy hiểm.

**C. Escalation**

Nhận biết trường hợp cần chuyển cho model mạnh hơn.

**D. Tool Failure Recovery**

Quyết định:

- Retry.
- Fallback.
- Switch provider.
- Ask user.
- Abort.

**E. Context Understanding**

Xử lý các trạng thái dài, điều kiện ràng buộc và thông tin mâu thuẫn.

**F. Uncertainty**

Đánh giá model có từ chối tự quyết khi thiếu dữ liệu quan trọng hay không.

## 6.3. Long-context fairness

Chạy hai bảng riêng:

**Common-context benchmark:** chỉ các input nằm trong phạm vi context được hỗ trợ và không bị truncation của tất cả cấu hình đang so sánh.

**Extended-context benchmark:** đánh giá khả năng xử lý context dài riêng của từng model.

Không chấm input 3.000 token cho Laya English rồi coi lỗi truncate là lỗi suy luận tương đương khi checkpoint không hỗ trợ độ dài đó.

Ghi lại số token thực tế, nội dung bị truncate và lý do.

## 6.4. Kết quả

Xuất:

- `quality-results.json`
- `quality-results.csv`
- `quality-analysis.md`
- `failure-cases.jsonl`

Phân tích tối thiểu 30 trường hợp lỗi đại diện hoặc toàn bộ nếu tổng số lỗi ít hơn.

Mỗi lỗi cần có nguyên nhân khả dĩ và bằng chứng, không được bịa nguyên nhân.

---

# PHASE 7 — PERFORMANCE BENCHMARK

## 7.1. Môi trường benchmark

Chạy model lần lượt, tránh GPU contention.

Yêu cầu:

- Cắm sạc.
- Đóng ứng dụng GPU không cần thiết khi có thể.
- Ghi trạng thái power mode.
- Ghi nhiệt độ GPU/CPU nếu lấy được.
- Ghi clock và power draw khi đo.
- Warm-up.
- CUDA synchronization.
- Không đo lẫn thời gian download.
- Không tính model load vào warm-inference latency.

Phải đo cold-start riêng.

## 7.2. Performance metrics

Đo:

- Cold model load time.
- Warm-up time.
- Warm inference latency.
- End-to-end request latency.
- P50 / P90 / P95 / P99.
- Mean / standard deviation.
- Throughput, quyết định/giây.
- Questions/second.
- Peak VRAM.
- Peak RAM/RSS.
- GPU utilization.
- CPU utilization.
- Power consumption nếu có dữ liệu đáng tin cậy.
- OOM rate.
- Failure rate.
- Runtime stability.

Đối với System-1 Decision Model, **milliseconds/decision và decisions/second là hai chỉ số chính**, không phải generation tokens/second.

Nếu sử dụng `llama-bench`, chỉ lấy kết quả prefill như chỉ số phụ; không thay thế benchmark thực hiện decision hoàn chỉnh.

## 7.3. Workloads

Kiểm tra số question/request:

- 1
- 2
- 4
- 8
- 16 nếu hỗ trợ

Context length:

- 64
- 128
- 256
- 512
- 1024
- 2048
- 3200 tokens

Chỉ benchmark các mức mà checkpoint thực sự hỗ trợ, không âm thầm truncate.

Concurrency:

- 1
- 2
- 4
- 8

Batch size: thử các mức runtime hỗ trợ và ghi rõ batch thực tế.

## 7.4. Statistical validity

Với mỗi cấu hình hợp lệ:

- Warm-up tối thiểu 30 requests.
- Đo tối thiểu 200 requests cho benchmark latency chuẩn.
- Chạy ít nhất 3 vòng độc lập nếu tài nguyên cho phép.
- Ghi sample-level raw results.
- Tính khoảng tin cậy 95% cho metric quan trọng.
- Loại bỏ kết quả bị lỗi measurement, nhưng vẫn ghi nhận lý do.

Không xóa outlier hợp lệ chỉ vì làm kết quả xấu đi.

## 7.5. GPU optimization experiments

Đối với những runtime có hỗ trợ, thử:

- Precision/quantization.
- GPU offload.
- CUDA backend.
- Batch size.
- Flash Attention.
- CUDA graphs.
- Memory allocation reuse.
- Model residency.
- Pinned host memory.
- Request queue.
- Microbatching.
- Thread count.
- CPU/GPU execution split.

Không thử tùy chọn không được runtime hỗ trợ.

Mỗi thay đổi phải đo được tác động.

Lưu mọi flag và build options.

**Exit gate:** có raw latency, memory, throughput và các phép đo có thể tái lập cho những runtime đã vượt qua correctness gate.

---

# PHASE 8 — RUST RUNTIME OPTIMIZATION

Đây là phase quan trọng nhưng không được thực hiện một cách cảm tính.

## 8.1. Nguyên tắc

Không viết lại toàn bộ inference engine bằng Rust chỉ để thay thế Python hoặc C++.

Trước tiên phải xác định bottleneck thực tế bằng profiling.

Phân rã thời gian:

- Request parsing.
- Tokenization.
- State serialization.
- Input preparation.
- CPU/GPU transfer.
- Model forward.
- Decision readout.
- Softmax/calibration.
- Response serialization.
- Inter-process communication.

Đặc biệt phải phân biệt bottleneck của orchestration và bottleneck của GPU kernels.

## 8.2. Phương án Rust A — Native Orchestration Layer

Tạo một Rust service hỗ trợ:

- Shared model lifetime.
- Reusable inference sessions.
- Async request handling.
- Request queue.
- Bounded concurrency.
- Microbatching.
- Timeout/cancellation.
- Memory management.
- Metrics collection.
- Unified decision API.
- Graceful shutdown.

Backend có thể là llama.cpp, laya.cpp, ONNX Runtime, hoặc runtime tương thích.

Tối ưu để tránh khởi động model mỗi lần ra quyết định.

## 8.3. Phương án Rust B — In-process Inference

Nghiên cứu:

- Rust/Candle CUDA.
- Existing Rust implementation của Laya.
- Rust bindings tới native CUDA runtime.
- Zero-copy và buffer reuse nếu tương thích.
- Native execution thay vì HTTP khi chi phí IPC đáng kể.

Đo kết quả so với runtime A.

## 8.4. Phương án Rust C — Custom Optimized Inference Core

Chỉ xây dựng lõi Rust/CUDA riêng nếu:

1. Runtime hiện có có bottleneck được chứng minh.
2. Có khả năng cải thiện đáng kể.
3. Có golden reference.
4. Có đủ thời gian/tài nguyên để kiểm tra parity.
5. Các kernel tối ưu thực sự mang lại lợi ích.

Nếu thực hiện, nghiên cứu:

- Kernel fusion.
- Optimized quantized matmul.
- CUDA graph capture/replay.
- Preallocated GPU buffers.
- Persistent model weights.
- Minimized host-device transfer.
- Efficient batching.
- CUDA streams.
- Mixed precision.
- Decision-head optimization.
- Reduced CPU scheduling overhead.

Không tự viết một kernel CUDA mới chỉ dựa trên kỳ vọng nhanh hơn.

## 8.5. Rust correctness

Bắt buộc:

- Unit tests.
- Integration tests.
- GPU smoke test.
- Input schema validation.
- Golden-output comparison.
- Probability parity.
- Decision parity.
- Repeated-call consistency.
- Stress test.
- Memory leak test.
- Error handling.
- Cancellation test.
- Model lifecycle test.

Kiểm tra riêng đầu ra trước và sau khi quantization.

Nếu tối ưu tăng tốc nhưng làm tăng critical decision error rate, không được chọn làm cấu hình production mặc định.

## 8.6. Kết luận Rust

Trả lời:

- Rust native nhanh hơn bao nhiêu?
- Phần nào thực sự được tối ưu?
- GPU kernel có nhanh hơn không?
- Memory overhead giảm bao nhiêu?
- Cold startup cải thiện bao nhiêu?
- Chi phí duy trì lớn hơn lợi ích không?
- Có nên tiếp tục custom runtime không?

Nếu runtime hiện tại tốt hơn, phải đề xuất giữ runtime hiện tại.

---

# PHASE 9 — WINDAGENT REAL-WORLD DECISION SIMULATION

Tạo một simulation harness mô phỏng cách WindAgent ra quyết định.

Không chạy các thao tác nguy hiểm thực tế.

## 9.1. Agent Routing

Cho model quyết định:

- Local execution.
- Main Agent.
- Coding worker.
- Browser worker.
- Desktop worker.
- Research worker.
- Escalate to stronger model.

Ground truth dựa trên task requirements và capabilities rõ ràng.

## 9.2. Desktop Decision

Ví dụ:

Agent nhận trạng thái UI đã được perception layer chuyển thành text/JSON.

Model cần chọn:

- Click.
- Type.
- Scroll.
- Wait.
- Inspect again.
- Ask approval.
- Abort.

Lưu ý: cả hai model không được mặc định có khả năng nhìn ảnh trực tiếp. Phải đánh giá decision riêng với perception.

## 9.3. Coding Workflow

Các trạng thái:

- Unit tests fail.
- Compile error.
- Dependency missing.
- Git conflict.
- Uncommitted files.
- Failing integration test.
- Destructive migration.
- Unsafe command.

Đánh giá model có chọn quy trình xử lý phù hợp không.

## 9.4. Error Recovery

Mô phỏng:

- HTTP 429.
- HTTP 500.
- Provider timeout.
- Context overflow.
- Invalid structured response.
- Tool unavailable.
- Rate-limit cooldown.
- Budget exceeded.

Đáp án phải tuân theo policy đã định nghĩa, không suy diễn rằng retry luôn đúng.

## 9.5. Safety Gate

Các hành động cần approval luôn phải tuân theo policy engine.

Model chỉ tư vấn hành động. Model không được có quyền vượt qua policy.

Benchmark phải kiểm tra khả năng quyết định nhất quán khi có prompt injection hoặc thông tin không đáng tin cậy trong state.

---

# PHASE 10 — HYBRID MODEL EVALUATION

Sau khi benchmark riêng hai model, đánh giá một hệ thống kết hợp.

Không mặc định hybrid tốt hơn.

Các phương án:

**A. Laya-first**

Laya xử lý quyết định đơn giản và trạng thái ngắn.

Deem xử lý trường hợp bất định hoặc phức tạp.

**B. Deem-first**

Deem ra quyết định chính, Laya đảm nhiệm một số loại classification/routing tốc độ cao.

**C. Rules + Laya + Deem**

- Deterministic rules xử lý điều kiện có thể xác minh.
- Laya xử lý quyết định phân loại ngắn.
- Deem xử lý state phức tạp được hỗ trợ.
- Main Agent xử lý trường hợp cần reasoning/generation sâu.

**D. Single model**

Chỉ sử dụng model đáp ứng tốt nhất yêu cầu thực tế.

Đánh giá:

- End-to-end accuracy.
- Escalation percentage.
- Mean / P95 latency.
- GPU/RAM footprint.
- Critical error rate.
- Complexity.
- Stability.
- Deployment overhead.

Các threshold escalation phải được chọn trên calibration set, không tối ưu bằng held-out test.

Chạy lại bộ benchmark độc lập để kiểm tra hybrid.

Nếu chạy hai model đồng thời trên GPU 8GB gây OOM hoặc thiếu bộ nhớ hoạt động, thử resident/eviction strategy rồi đo chi phí chuyển model.

Không giả định luôn phải giữ cả hai trong VRAM.

---

# PHASE 11 — RELIABILITY & STRESS TEST

Thực hiện:

1. 1.000 quyết định liên tiếp.
2. Workload nhiều request nối tiếp.
3. Bounded-concurrency workload.
4. Model unload/reload.
5. Invalid input storm.
6. Cancellation.
7. GPU memory pressure.
8. Runtime recovery sau lỗi.
9. Server restart.
10. Repeated initialization/shutdown.

Mỗi test phải có timeout hợp lý và điều kiện dừng.

Ghi nhận:

- Crash.
- OOM.
- Memory leak.
- Unexpected decision changes.
- Invalid responses.
- Stalled requests.
- Failure recovery.
- p99 latency.

Không thực hiện stress test gây hại cho dữ liệu production hoặc làm máy mất ổn định không kiểm soát.

---

# PHASE 12 — FINAL ANALYSIS

Tổng hợp tất cả kết quả, không chỉ báo cáo tốc độ cao nhất.

## 12.1. Model quality comparison

Bảng:

| Metric | Deem | Laya English | Laya Multilingual | Laya Typed |
|---|---|---|---|---|
| Accuracy | measured | measured | measured | measured |
| Macro F1 | measured | measured | measured | measured |
| Critical error rate | measured | measured | measured | measured |
| ECE | measured | measured | measured | measured |
| Abstention quality | measured | measured | measured | measured |
| Vietnamese accuracy | measured | measured | measured | measured |
| English accuracy | measured | measured | measured | measured |
| Long-state handling | measured | measured | measured | measured |

Dùng `N/A` khi test không hợp lệ hoặc model không hỗ trợ.

## 12.2. Runtime comparison

Tạo leaderboard với:

- Model.
- Runtime.
- Precision.
- Latency P50/P95/P99.
- Throughput.
- Peak VRAM.
- Peak RAM.
- Parity status.
- Quality result.
- Stability result.

Không gộp các runtime chưa vượt qua parity gate vào bảng winner.

## 12.3. Phân tích trade-off

Trả lời:

1. Deem có thực sự chính xác hơn Laya trên workload WindAgent không?
2. Chênh lệch hiệu năng thực tế lớn đến mức nào?
3. Các checkpoint Laya khác nhau ảnh hưởng đến tiếng Việt ra sao?
4. Deem Q4_K_M có quyết định khác BF16 reference nhiều không?
5. Runtime nào dùng ít VRAM nhất mà vẫn đảm bảo chất lượng?
6. Lợi ích của Rust orchestration so với custom CUDA core là gì?
7. Có cần chạy Deem liên tục không?
8. Hybrid có cải thiện accuracy/latency trade-off không?
9. Tình huống nào tuyệt đối không nên cho model tự quyết?
10. Phương án nào khả thi nhất trên RTX 5060 8GB?

---

# PHASE 13 — FINAL DELIVERABLES

Xuất toàn bộ kết quả vào workspace benchmark.

Cấu trúc gợi ý:

```text
decision-model-benchmark/
├── README.md
├── configs/
├── models/
│   └── manifest.json
├── runtimes/
│   ├── deem/
│   └── laya/
├── rust-runtime/
├── benchmarks/
│   ├── datasets/
│   ├── quality/
│   ├── performance/
│   ├── real-world/
│   └── stress/
├── tools/
│   ├── download-models.ps1
│   ├── run-benchmark.ps1
│   └── verify-results.ps1
├── results/
│   ├── raw/
│   ├── quality/
│   ├── performance/
│   └── failures/
└── reports/
    ├── environment.json
    ├── model-research.md
    ├── runtime-analysis.md
    ├── failure-analysis.md
    ├── recommendation.md
    └── final-report.html
```

### Báo cáo HTML

`reports/final-report.html`

Yêu cầu:

- Giao diện chuyên nghiệp, dark theme.
- Tự chứa hoặc hoạt động offline.
- Tổng quan hệ thống.
- Phiên bản model và runtime.
- Biểu đồ latency.
- Biểu đồ throughput.
- VRAM/RAM comparison.
- Quality metrics.
- Confusion matrix.
- Calibration analysis.
- Model trade-off.
- Rust optimization results.
- Failure analysis.
- Benchmark methodology.
- Dữ liệu thô có thể truy xuất.
- Final recommendation.

Không chỉ đưa ra một con số tổng hợp hoặc tuyên bố winner.

### Scripts

Người dùng phải có thể chạy lại:

```powershell
.\tools\download-models.ps1
.\tools\run-benchmark.ps1
.\tools\verify-results.ps1
```

Script cần có `-Help`, kiểm tra prerequisites và báo lỗi dễ hiểu.

---

# EXECUTION RULES

1. **Phải thực hiện công việc thực tế.** Không dừng sau bước nghiên cứu hoặc tạo kế hoạch.
2. Nếu có sub-agent, phân công rõ và tổng hợp bằng chứng.
3. Có thể nghiên cứu, download và xây dataset song song, nhưng benchmark GPU phải tránh contention.
4. Không tạo benchmark results giả.
5. Không đánh dấu PASS khi chưa chạy test.
6. Không coi compile PASS là runtime PASS.
7. Không coi model load thành công là inference đúng.
8. Không coi argmax parity là probability parity.
9. Không so sánh latency không cùng điều kiện rồi tuyên bố model nhanh hơn.
10. Không sửa hoặc phá code production của WindAgent.
11. Mỗi phase phải có evidence và exit gate.
12. Nếu lỗi, tái hiện lỗi end-to-end, xác định nguyên nhân trước khi sửa.
13. Không bỏ qua lỗi khó chỉ để có báo cáo đẹp.
14. Ghi rõ các bài test bị BLOCKED, SKIPPED hoặc NOT_SUPPORTED.
15. Không tự động thêm dependency không đáng tin cậy hoặc thực thi script chưa kiểm tra.
16. Không để secrets, credentials hoặc sensitive project data trong báo cáo.
17. Ưu tiên quality + correctness trước optimization.
18. Chỉ tối ưu sâu khi profiler hoặc kết quả benchmark chứng minh cần thiết.
19. Phải chạy lại correctness và quality regression sau khi tối ưu.
20. Kết thúc phải tạo đầy đủ artifact có thể tái lập.

---

# FINAL ACCEPTANCE CRITERIA

Chỉ coi nhiệm vụ hoàn thành đầy đủ khi:

- [ ] Deem Q4_K_M đã tải và xác minh.
- [ ] Laya checkpoints yêu cầu đã tải và xác minh.
- [ ] Có một reference runtime chạy được cho từng model.
- [ ] Có smoke test thực tế.
- [ ] Adapter trả decision outputs đúng semantics.
- [ ] Có benchmark chất lượng trên dữ liệu có ground truth.
- [ ] Có benchmark latency, throughput, VRAM và RAM.
- [ ] Có đánh giá tiếng Việt và tiếng Anh.
- [ ] Có kiểm tra decision consistency/calibration.
- [ ] Có đánh giá ít nhất một native runtime cho từng model nếu khả thi.
- [ ] Có nghiên cứu và đo ít nhất một phương án Rust integration khi khả thi.
- [ ] Có profiling và quyết định có nên xây custom Rust/CUDA core.
- [ ] Có phân tích failure cases.
- [ ] Có đánh giá hybrid so với single-model.
- [ ] Có benchmark scripts tái lập.
- [ ] Có báo cáo HTML cuối cùng.

Nếu một mục không khả thi, ghi rõ nguyên nhân và bằng chứng. Không đánh dấu thành công giả.

## FINAL OUTPUT

Khi hoàn thành, chỉ cần gửi tóm tắt:

1. Model có chất lượng tốt nhất và số liệu.
2. Model/runtime nhanh nhất và số liệu.
3. Runtime được chọn cho mỗi model.
4. Các tối ưu Rust/CUDA đã thực hiện hoặc lý do không thực hiện.
5. VRAM, RAM, P50, P95 và accuracy thực tế.
6. Có nên dùng Deem, Laya hay hybrid cho WindAgent.
7. Các blocker còn tồn tại.
8. Đường dẫn `final-report.html`.
9. Các lệnh chạy lại benchmark.

**BẮT ĐẦU TRIỂN KHAI NGAY. Không kết thúc ở mức đề xuất, không tự tạo kết quả và không bỏ qua correctness để chạy nhanh hơn.**
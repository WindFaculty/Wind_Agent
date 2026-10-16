# Decision Model Benchmark — Deem-9B-v1 vs Laya

Benchmark thực tế trên RTX 5060 Laptop (8 GB) để quyết định WindAgent nên
dùng model quyết định nào, runtime nào, và có cần Rust runtime riêng không.

**Kết quả chính** → [`reports/final-report.html`](reports/final-report.html)
(dark theme, offline, biểu đồ inline SVG)

## Chạy lại

```powershell
.\tools\download-models.ps1      # tải + SHA-256 + manifest
.\tools\run-benchmark.ps1         # dataset -> quality -> parity -> perf -> rust
.\tools\verify-results.ps1        # kiểm tra 23 artifact đã sinh đủ
```

Mọi script có `-Help`. `run-perf-sequential.ps1` chạy performance với mỗi config
một process riêng (bắt buộc — xem ghi chú đo bên dưới).

## Kết luận một dòng

**Deem Q4_K_M qua resident `llama-server` cho Safety/Policy (safety accuracy
1.000 vs 0.194–0.462; critical error 0.167 vs 0.333–0.775).
Laya Multilingual chỉ dùng làm gợi ý tốc độ cao (115 ms, nhưng critical error
0.775 — không dùng để ra quyết định).
Không xây Rust inference core: orchestration chỉ chiếm 0.004% latency.**

Chi tiết và số liệu: [`reports/recommendation.md`](reports/recommendation.md)

## Cấu trúc

```
decision-model-benchmark/
├── models/                     # weights (không commit)
│   ├── deem-9b-v1-Q4_K_M.gguf
│   ├── deem-9b-v1-bf16/        # reference cho parity
│   ├── laya-{english,multilingual,typed-decisions}/
│   └── manifest.json
├── runtimes/
│   ├── decision_interface.py   # unified request/response (Phase 3.1)
│   ├── deem/deem_adapter.py    # BF16 reference + llama.cpp candidate
│   └── laya/laya_adapter.py    # official `pip install laya`
├── benchmarks/
│   ├── datasets/build_dataset.py    # 623 case, ground truth constructed
│   ├── quality/run_quality.py       # metrics + failure extraction
│   ├── performance/                 # latency, throughput, VRAM, profiling
│   ├── real-world/run_hybrid.py     # 4 hybrid architectures
│   └── stress/run_stress.py         # 11 reliability scenarios
├── rust-runtime/               # orchestration layer + overhead measurement
├── tools/                      # download, benchmark, verify, report
├── results/                    # raw + aggregated, mọi JSON đều tái lập được
└── reports/                    # environment, research, analysis, final HTML
```

## Vì sao benchmark này đáng tin

**Ground truth được xây, không được sinh.** Mỗi case phát ra từ một rule mà
nhãn là hệ quả cơ học của chính điều kiện rule đó. Không LLM nào sinh nhãn.

**Parity được đo ở ba cấp.** Tokenization 3/3 byte-identical; argmax 12/14 với
BF16; hai flip đã được phân rã nguyên nhân bằng cách chạy cùng Q4_K_M trên cả
CUDA lẫn CPU — cả hai backend agree, nên chênh lệch đến từ lượng tử, không phải
từ lỗi readout.

**Số đo không có giả định ẩn.** Mọi latency đi kèm ≥30 warm-up, ≥40 mẫu, CI 95%,
và trạng thái GPU đọc cùng lúc. Con số 33 ms đầu tiên từng bị nghi ngờ đã bị
loại vì không tái lập được — chi tiết ở
[`reports/laya-latency-investigation.md`](reports/laya-latency-investigation.md).

## Ghi chú đo

Đo nhiều config trong **cùng một process** làm VRAM không giải phóng: đo được
7766/8151 MiB và p50 1611 ms cho `laya-multilingual`. Đó là **OOM thrash**, không
phải tính chất model — số đó đã bị loại. `run-perf-sequential.ps1` chạy mỗi
config một process riêng để tránh điều đó.

## Dependency

- Python 3.12 venv tại `.venv\` (torch 2.9.1+cu128, transformers 5.19, laya 0.4.6)
- llama.cpp b11570 + CUDA 13.4 tại `vendor\llama-cuda\`
- Rust 1.97 cho `rust-runtime/`

Không có dependency nào ngoài các gói trên.
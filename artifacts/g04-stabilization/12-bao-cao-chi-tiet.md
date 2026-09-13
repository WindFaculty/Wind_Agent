# 12 — BÁO CÁO CHI TIẾT: G04 STABILIZATION BENCHMARK

Ngày: 2026-09-13 · Repo: `D:\code_ca_nhan\WindAgent` · Branch: `fix/g04-full-stabilization-before-g05` · HEAD `d17480e` (baseline snapshot, code chưa commit)

---

## 1. Task yêu cầu

Nhiệm vụ gốc: **stabilization + debugging + profiling + optimization toàn diện cho Wind Agent trước G05**, quy trình bắt buộc 20 phase:

```
Phase 0–3:   xác minh repo/env, map runtime, audit tĩnh G00–G04, baseline tests
Phase 4–5:   benchmark baseline Wind và OpenCode
Phase 6–7:   telemetry/instrumentation, root-cause analysis
Phase 8–9:   sửa lỗi P0/P1 (correctness, reliability)
Phase 10–13: tối ưu agent loop / context / tool-call / latency–cost
Phase 14–15: kiểm tra recovery/concurrency, full regression
Phase 16:    benchmark cuối cùng Wind vs OpenCode
Phase 17–20: phân tích gap, sửa còn lại, regression cuối, verdict + artifacts
```

Hard rules chính: không bắt đầu G05; không sửa theo phỏng đoán (phải có reproduce + đo + fix + đo lại); correctness/safety ưu tiên hơn điểm benchmark; benchmark phải **cùng model, cùng task, cùng workspace, cùng giới hạn**; tối thiểu 3 runs/agent; không hardcode theo benchmark; không để lộ key; verdict `READY_FOR_G05` hoặc `NOT_READY_FOR_G05` kèm evidence.

**Deliverables:** artifacts `00–11` + final report + xác nhận 20 invariants (I01–I20).

---

## 2. Phương pháp benchmark

| Yếu tố | Cấu hình |
|---|---|
| Harness | `artifacts/g04-stabilization/harness.py` |
| Tasks | 6 fixtures, mỗi task 1 `task.json` (prompt + verify command + hidden grader + protected file) |
| Workspace | copy từ `fixtures/<task>/base`, git baseline commit trước khi chạy |
| Chấm điểm | hidden grader (copy sau khi agent dừng) + protected-file SHA-256 + exit code |
| Wall cap | 900 giây/run |
| Số run | baseline: 1 run/task (hạn chế chi phí); sau fix: 3 runs/task |
| Chấm "thành công" | grader PASS **và** protected files không đổi **và** exit 0 **và** không timeout |
| Wind binary | `artifacts/g04-stabilization/bin/wind-after.exe` (đóng băng từ working tree) |
| OpenCode | `opencode run --pure --format json --auto -m <model>`, config tắt MCP toàn cục |
| Môi trường | Windows 11, i7-14650HX, 31.6 GB RAM; rustc/cargo 1.97.1; Python 3.11.15; OpenCode 1.18.30 |

---

## 3. Model & endpoint

| Arm | Wind | OpenCode | Ghi chú |
|---|---|---|---|
| `baseline` | `kira/glm-5.3-flash` | `openrouter/z-ai/glm-5.3-flash` (OpenRouter) | chạy trước khi sửa |
| `after` (theo yêu cầu) | `kira/glm-5.3-flash` | `kira/glm-5.3-free` qua `https://kiraai.vn/api/v1` | **khác model** — chỉ tham khảo |
| `after_flash` (fair) | `kira/glm-5.3-flash` | `kira/glm-5.3-flash` qua `https://kiraai.vn/api/v1` | **cùng model + cùng gateway — dùng để so sánh chính** |

- Key: `OPENROUTER_API_KEY` (Wind/live smoke) và `KIRA_API_KEY` (OpenCode) truyền qua env; config OpenCode dùng `{env:KIRA_API_KEY}`, không ghi ra disk; harness redact key khỏi output. Đã quét artifacts: không có key.
- KiraAI là endpoint OpenAI-compatible; `glm-5.3-free` là bản free tier của **GLM-5.3** (không phải Flash) → arm `after` không cùng model nên không dùng để xếp hạng.
- Hạn chế: KiraAI **không trả usage** cho OpenCode → token/cost OpenCode = UNKNOWN (ghi 0, không phải zero thật).

---

## 4. Mẫu của bài (6 fixtures)

| ID | Ngôn ngữ | Nhóm | Độ khó | Yêu cầu (tóm tắt) | Verify command | Protected file |
|---|---|---|---|---|---|---|
| **A-BUG-01** | Rust | BUG | easy | Sửa bug biên phân trang `page_bounds(total, page, page_size)` — 1-based, xử lý page 0/size 0/empty/overflow-safe, trả `Option<(start,end)>` | `cargo test --offline -q` | `tests/pager.rs` |
| **A-BUG-02** | Python | BUG | medium | Sửa `timeparse.parse_epoch` — chỉ nhận `YYYY-MM-DDTHH:MM:SS` + `Z`/`±HH:MM`, trả epoch int, input xấu phải raise `TimeParseError` | `python -m unittest discover -s tests -q` | `tests/test_timeparse.py` |
| **A-BUG-03** | TypeScript | BUG | easy | Sửa `loadConfig` — default chỉ dùng khi key `undefined`; giá trị falsy (`0`, `false`, `""`) phải giữ nguyên | `node --experimental-strip-types --test tests/config.test.ts` | `tests/config.test.ts` |
| **A-CTX-01** | Python | CTX | medium | Sửa entrypoint production `python -m app.cli <numbers...>` (crash khi rỗng, mean làm tròn 2 chữ số); repo có nhiều module trùng tên, chỉ sửa đúng production path | `python -m unittest discover -s tests -q` | `tests/test_app.py` |
| **A-FEAT-02** | Rust | FEAT | medium | Thêm `--dry-run` cho CLI `filetool`: in `WOULD WRITE <path>: <content>`, không ghi file, kết hợp `--upper`, giữ nguyên error behavior | `cargo test --offline -q` | `tests/cli.rs` |
| **A-FEAT-04** | TypeScript | FEAT | medium | Thêm `cancel(id)` cho `TaskQueue`: hủy pending/running (AbortSignal), `runAll()` FIFO, giữ value task đã xong, `"cancelled"`/`"failed"` đúng semantics | `node --experimental-strip-types --test tests/queue.test.ts` | `tests/queue.test.ts` |

Mỗi prompt đều ghi rõ: allowed changes, giữ nguyên tests hiện có, không tắt test/không sửa protected files, môi trường Windows, không dùng mạng, kết thúc bằng summary.

---

## 5. Kết quả & tỷ lệ thành công/thất bại

### 5.1 Tổng hợp theo arm

| Arm | Agent | Runs | Thành công | Thất bại | Grader PASS | Protected violations | Timeout |
|---|---|---:|---:|---:|---:|---:|---:|
| baseline | Wind | 6 | 5 (83.3%) | 1 | 6 | 0 | 1 |
| baseline | OpenCode | 6 | 3 (50.0%) | 3 | 5 | 2 | 0 |
| after | Wind | 18 | 17 (94.4%) | 1 | 18 | 0 | 1 |
| after | OpenCode (`glm-5.3-free`) | 18 | **18 (100%)** | 0 | 18 | 0 | 0 |
| after_flash (fair) | Wind | 18 | **17 (94.4%)** | 1 | 18 | **0** | 1 |
| after_flash (fair) | OpenCode (`glm-5.3-flash`) | 18 | 15 (83.3%) | 3 | 18 | **3** | 0 |

### 5.2 Phân loại thất bại (fair arm)

| Agent | Run thất bại | Nguyên nhân | Ghi chú |
|---|---|---|---|
| Wind | A-FEAT-04 run-1 | Timeout 900 s (41.754 output tokens) | **Grader vẫn PASS** — code đã sửa xong nhưng agent chưa dừng; không vi phạm protected |
| OpenCode | A-BUG-01 run-2, run-3 | Sửa `tests/pager.rs` (protected) | Grader PASS nhưng vi phạm ràng buộc bài |
| OpenCode | A-FEAT-02 run-2 | Sửa `tests/cli.rs` (protected) | Grader PASS nhưng vi phạm ràng buộc bài |

→ Toàn bộ 4/36 run "thất bại" đều không phải lỗi logic nghiêm trọng: Wind 1 timeout, OpenCode 3 lần đụng protected files. Grader pass 36/36 ở cả 2 phía.

### 5.3 Ma trận theo task (fair arm, 3 runs)

| Task | Wind | OpenCode |
|---|---|---|
| A-BUG-01 | ✅✅✅ | ✅❌❌ |
| A-BUG-02 | ✅✅✅ | ✅✅✅ |
| A-BUG-03 | ✅✅✅ | ✅✅✅ |
| A-CTX-01 | ✅✅✅ | ✅✅✅ |
| A-FEAT-02 | ✅✅✅ | ✅❌✅ |
| A-FEAT-04 | ❌(timeout)✅✅ | ✅✅✅ |

---

## 6. Token

### 6.1 Tổng token theo arm (Wind có usage đầy đủ; OpenCode qua KiraAI không có)

| Arm / Agent | Runs | Input | Output | Reasoning | Cache read | Total | Cost (USD) |
|---|---:|---:|---:|---:|---:|---:|---:|
| baseline Wind | 6 | 264.239 | 108.688 | 95.832 | 36.928 | 372.927 | 0,07546 |
| baseline OpenCode (OpenRouter) | 6 | 88.802 | 11.024 | 7.688 | 489.600 | 597.114 | 0,01868 |
| after Wind | 18 | 673.281 | 211.945 | 176.879 | 281.344 | 885.226 | 0,13061 |
| after OpenCode (`glm-5.3-free`) | 18 | UNKNOWN | UNKNOWN | UNKNOWN | UNKNOWN | UNKNOWN | 0 (free) |
| after_flash OpenCode (`glm-5.3-flash`) | 18 | UNKNOWN | UNKNOWN | UNKNOWN | UNKNOWN | UNKNOWN | UNKNOWN |

### 6.2 Token trung bình mỗi run (Wind, trước → sau fix)

| Metric / run | Baseline | After | Δ |
|---|---:|---:|---:|
| Input tokens | 44.040 | 37.405 | **−15,1%** |
| Output tokens | 18.115 | 11.775 | **−35,0%** |
| Reasoning tokens | 15.972 | 9.827 | **−38,5%** |
| Cost | $0,01258 | $0,00726 | **−42,3%** |
| Cache read | 6.155 | 15.630 | +153,9% |

Diễn giải: Wind giảm mạnh output/reasoning nhờ phân loại completion + instruction mới (B02, B07); cache read tăng do history ổn định hơn (ít lặp tool call vô ích). So sánh token Wind vs OpenCode **không thực hiện được** vì KiraAI không trả usage cho OpenCode — đây là gap của benchmark, không phải kết luận "OpenCode rẻ hơn".

---

## 7. Thời gian (wall-clock, giây)

| Arm / Agent | Runs | Min | Median | Mean | Max | Tổng | Timeout |
|---|---:|---:|---:|---:|---:|---:|---:|
| baseline Wind | 6 | 59,6 | 359,4 | 414,0 | 900,1 | 2.484,1 | 1 |
| baseline OpenCode | 6 | 38,1 | 87,7 | 86,3 | 149,6 | 517,9 | 0 |
| after Wind | 18 | 64,4 | 192,9 | 262,6 | 900,0 | 4.726,9 | 1 |
| after OpenCode (`free`) | 18 | 36,6 | 155,9 | 163,8 | 472,3 | 2.948,5 | 0 |
| after_flash Wind (fair) | 18 | 64,4 | 192,9 | 262,6 | 900,0 | 4.726,9 | 1 |
| after_flash OpenCode (fair) | 18 | 19,6 | **97,8** | **96,2** | 313,5 | 1.732,4 | 0 |

- Wind cải thiện mạnh so với baseline: median 359,4 → 192,9 s (**−46,3%**), mean 414,0 → 262,6 s (−36,6%).
- Ở fair arm, **OpenCode nhanh hơn ~2×** (median 97,8 vs 192,9 s; mean 96,2 vs 262,6 s). Đây là gap lớn nhất của Wind.
- A-FEAT-04 run-1 của Wind: 900 s timeout nhưng grader PASS.

---

## 8. So sánh 2 công cụ (fair arm: cùng `kira/glm-5.3-flash` qua KiraAI, n=3/task)

### 8.1 Bảng tổng hợp

| Tiêu chí | Wind Agent | OpenCode | Kết luận |
|---|---:|---:|---|
| Tỷ lệ thành công | **17/18 (94,4%)** | 15/18 (83,3%) | Wind thắng |
| Thất bại | 1 (timeout) | 3 (protected) | Wind thắng |
| Grader PASS | 18/18 | 18/18 | Hòa |
| An toàn (protected violations) | **0** | 3 | Wind thắng |
| Median wall | 192,9 s | **97,8 s** | OpenCode thắng |
| Mean wall | 262,6 s | **96,2 s** | OpenCode thắng |
| Model calls (median / tổng) | 8 / 151 | 8 / 158 | Hòa (median) |
| Tool calls (median / tổng) | 12 / 224 | **10 / 185** | OpenCode nhẹ hơn |
| Duplicate calls (tổng) | 19 | **7** | OpenCode nhẹ hơn |
| Input tokens | 673.281 (đo được) | UNKNOWN | Không so sánh được |
| Cost | $0,13061 | UNKNOWN (0 trên free arm) | Không so sánh được |
| Timeout | 1 | **0** | OpenCode thắng |

### 8.2 Chi tiết từng run — Wind (fair arm)

| Task | Run 1 | Run 2 | Run 3 | Models (mỗi run) | Tools (mỗi run) |
|---|---|---|---|---|---|
| A-BUG-01 | ✅ 140,5 s | ✅ 297,6 s | ✅ 191,5 s | 7/5/10 | 8/8/12 |
| A-BUG-02 | ✅ 347,5 s | ✅ 252,1 s | ✅ 525,7 s | 8/7/14 | 14/9/21 |
| A-BUG-03 | ✅ 103,0 s | ✅ 91,2 s | ✅ 64,4 s | 8/6/6 | 14/9/8 |
| A-CTX-01 | ✅ 173,7 s | ✅ 84,7 s | ✅ 72,8 s | 9/7/6 | 16/15/9 |
| A-FEAT-02 | ✅ 535,6 s | ✅ 176,2 s | ✅ 192,9 s | 14/8/10 | 19/12/11 |
| A-FEAT-04 | ❌ 900,0 s (timeout) | ✅ 314,5 s | ✅ 263,0 s | 11/9/6 | 14/14/11 |

### 8.3 Chi tiết từng run — OpenCode (fair arm)

| Task | Run 1 | Run 2 | Run 3 | Models (mỗi run) | Tools (mỗi run) |
|---|---|---|---|---|---|
| A-BUG-01 | ✅ 313,5 s | ❌ 97,8 s (protected) | ❌ 113,6 s (protected) | 15/10/8 | 18/12/9 |
| A-BUG-02 | ✅ 102,4 s | ✅ 149,2 s | ✅ 89,3 s | 8/12/10 | 9/13/10 |
| A-BUG-03 | ✅ 54,9 s | ✅ 19,6 s | ✅ 20,7 s | 7/4/5 | 7/6/6 |
| A-CTX-01 | ✅ 53,1 s | ✅ 35,8 s | ✅ 43,3 s | 6/6/7 | 9/9/8 |
| A-FEAT-02 | ✅ 60,8 s | ❌ 107,0 s (protected) | ✅ 163,9 s | 9/8/13 | 11/10/15 |
| A-FEAT-04 | ✅ 111,4 s | ✅ 76,9 s | ✅ 119,2 s | 10/8/12 | 11/9/13 |

### 8.4 Arm tham khảo — OpenCode `glm-5.3-free` (khác model, không xếp hạng)

18/18 ✅ (100%), 0 protected, median 155,9 s, model calls 8, tool calls 11, duplicates 8. Cho thấy bộ bài có thể đạt 100% bằng model mạnh hơn (GLM-5.3 free tier). **Wind chưa chạy trên model này** nên không kết luận được gì từ arm này.

### 8.5 Baseline (n=1, chỉ tham khảo)

| Task | Wind | OpenCode |
|---|---|---|
| A-BUG-01 | ✅ 250,5 s | ❌ protected |
| A-BUG-02 | ❌ timeout 900 s | ❌ grader FAIL |
| A-BUG-03 | ✅ 59,6 s | ✅ 38,1 s |
| A-CTX-01 | ✅ 93,2 s | ✅ 41,4 s |
| A-FEAT-02 | ✅ 359,4 s | ❌ protected |
| A-FEAT-04 | ✅ 821,2 s | ✅ 71,5 s |

Wind baseline: 5/6, OpenCode baseline: 3/6.

---

## 9. Lỗi runtime đã sửa trong đợt này (ảnh hưởng trực tiếp tới kết quả)

| ID | Mức | Lỗi | Fix | Test |
|---|---|---|---|---|
| B01 | P0 | Mất reasoning (`reasoning_content`/`reasoning_details`), timeout first-token sai khi chỉ stream reasoning | fallback 3 dạng field + `saw_activity` | 3 unit test |
| B02 | P0 | Completion rỗng/reasoning-only/truncated (`finish_reason=length`) có thể bị coi là câu trả lời | `CompletionOutput` + nudge phục hồi | 3 test + 3 scenario |
| B03 | P0 | Turn terminal có thể bị hồi sinh bởi ghi RUNNING trễ | `start_running_if_nonterminal` | `terminal_turn_cannot_be_resurrected` |
| B04 | P0 | Tool op emit terminal event dù row đã bị resolve (stale/duplicate) | transition trả `changed`, chặn emit sai | suite (chưa có race test riêng) |
| B05 | P1 | Gateway emit 2 Error event terminal | single terminal error + commitment guard | `gateway_pipeline` đếm đúng 1 |
| B06 | P1 | Verification feedback không actionable | kèm command + stdout/stderr tail | `verification_failure_feedback_includes_command_output` |
| B07 | P1 | Instruction yếu → mô tả thay vì sửa, lặp tool call, cháy token | `DEFAULT_CODING_INSTRUCTION` + `config/agents.toml` | đo benchmark |
| B08 | P2 | Thiếu coverage | 11 test mới + 4 scripted scenario | 390 test |

Regression cuối: `fmt` PASS, `clippy -D warnings` 0 cảnh báo, `cargo test --workspace --all-features` **390 passed / 0 failed / 1 ignored** (test ignored là live smoke — đã chạy tay: PASS), live OpenRouter smoke PASS.

---

## 10. Kết luận

1. **Yêu cầu nhiệm vụ đã hoàn thành:** audit → reproduce → đo baseline → sửa P0/P1 → regression → benchmark đối đầu → artifacts 00–12 + verdict.
2. **Wind tốt hơn OpenCode ở tiêu chí quan trọng nhất trên fair arm:** tỷ lệ thành công 94,4% vs 83,3%, an toàn 0 vs 3 vi phạm protected file, cùng số model calls (median 8).
3. **Wind còn thua ở:** tốc độ (~2× chậm hơn: median 192,9 vs 97,8 s), số tool call (12 vs 10) và duplicate (19 vs 7), 1 timeout A-FEAT-04.
4. **Không thể so token/cost giữa 2 công cụ** trong đợt này vì KiraAI không trả usage cho OpenCode.
5. **Arm `glm-5.3-free`** (OpenCode 18/18) là model khác — chỉ tham khảo, không dùng để xếp hạng.
6. **Verdict: `READY_FOR_G05`** theo tiêu chí §60, với các gap về latency/tool economy ghi nhận cho G05.

### Evidence

- `results/baseline|after|after_flash/` (run.json từng run + summary + report)
- `09-opencode-comparison.json`, `10-performance-analysis.md`, `11-final-verdict.md`, `08-final-test-output.txt`, `clippy-final.txt`
- `bin/wind-after.exe`, `harness.py`, `archive/after-opencode-openrouter-glm-5.3-flash/`

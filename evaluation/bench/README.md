# `evaluation/bench/` — benchmark harness tối thiểu

Đo baseline cho WindAgent mà **không tự dối mình**. Harness nằm ở đây vì nó
đóng nốt P1.1 của [roadmap V2 §Phase 1](../../docs/roadmap/WIND_AGENT_V2.md):
`evaluation/tasks/` có sẵn 6 `task.toml` + 6 `oracle.json` nhưng **không loader
nào đọc**.

> **Không nằm trong CI.** CI không có job bench/eval nào và bước này cố ý không
> thêm. Harness chạy local.

---

## 1. Chạy

```text
python evaluation\bench\run_bench.py
python evaluation\bench\run_bench.py --compare evaluation\bench\baseline.json
```

Yêu cầu: Python ≥ 3.11 (dùng `tomllib` trong stdlib). Không cần thư viện
ngoài. Dùng `.venv\Scripts\python.exe` của repo nếu muốn khớp môi trường.

| Cờ | Tác dụng |
|---|---|
| `--tasks-dir <dir>` | Chỉ định thư mục task khác (mặc định `evaluation/tasks`) |
| `--out <file>` | Ghi baseline JSON (mặc định `evaluation/bench/baseline.json`) |
| `--compare <file>` | So với baseline đã lưu |
| `--agent-cmd <cmd>` | Lệnh ngoài chạy 1 task — **bắt buộc** để chạy được phần agent |
| `--model`, `--provider` | Ghi vào báo cáo |
| `--allow-key-file` | Cho phép fallback đọc key từ file (mặc định tắt) |

---

## 2. Ba stage

### Stage 1 — LOAD

Nạp `<tasks-dir>/*/task.toml` và file oracle mà nó khai. Fail-closed: thiếu
oracle, `schema_version != 1`, TOML hỏng, hay **không task nào** → `exit 2`.
Không có đường nào trả `0` khi nạp rỗng.

Đây chính là phần chưa tồn tại trước đây (P1.1). Nhiệm vụ hiện tại: **6/6 task
load được**.

### Stage 2 — ORACLE SELF-TEST (không cần model, không cần key)

**Đây là con số baseline duy nhất mà harness tự sinh ra được.**

Mỗi task, harness đối chiếu `task.toml` với `oracle.json` của chính nó — hai tài
liệu được viết độc lập. Có hai loại check:

| Loại | Ý nghĩa | Ảnh hưởng |
|---|---|---|
| `gate` | Cặp giá trị có mặt ở **cả hai** tài liệu (vd `apply_count`), đường dẫn fixture có thật, crate resolve được, `task_id` khớp | Quyết định `coherence rate` |
| `advisory` | Verdict mà scenario chờ mà oracle không viết ra ở đâu | Báo cáo, **không** chặn |

Baseline đo được:

```text
gate checks     : 42/42   (0 failed)
advisory checks :  5/9    (4 failed)
coherence rate  : 1.0
tasks coherent  : 6/6
```

4 advisory fail đều ở `skills`: `task.toml` chờ
`MISSING_TOOL / DEPENDENCY_CYCLE / HASH_MISMATCH / INCOMPATIBLE_VERSION` nhưng
`oracle.json` chỉ có chúng ở dạng **key** dưới `resolver_errors`, với giá trị
là hình dạng chẩn đoán (`carries_dependency_path`, `carries_subject_hash`,
`carries_required_available`). Hai tài liệu không thống nhất về việc "verdict là
mã lỗi hay là mô tả". Đây là **phát hiện thật**, xem §6.

> **Phạm vi đo, nói thẳng:** đây là kiểm tra *coherence của tài liệu*, **không**
> phải pass rate hành vi. Harness không chạy Rust. Xanh ở đây là **tiền đề** để
> tin số agent, không thay thế cho nó.

### Stage 3 — AGENT SUITE (cần provider thật)

Harness **không có HTTP client**. Nó `--agent-cmd` ra một lệnh ngoài; mỗi task
được đưa vào lệnh đó dạng JSON trên stdin, lệnh phải trả về
`{"passed": true|false}` trên stdout. Toàn bộ lưu lượng provider thuộc về lệnh
đó — nhờ vậy "ta đo được model" và "ta đo được đường ống của chính mình" tách
được nhau.

---

## 3. Phần nào cần API key

| Việc | Cần key? |
|---|---|
| Stage 1 LOAD | Không |
| Stage 2 ORACLE self-test | **Không** |
| Stage 3 AGENT suite | **Có** |

Tên biến đúng là **`KIRAAI_API_KEY`**. `KIRA_API_KEY` **không** phải — đó là
tên cũ trước lần đổi credential và mọi run sau đó đều 401. Harness in cảnh báo
nếu thấy biến cũ đang được set, rồi bỏ qua nó.

Fallback đọc key từ **file** mặc định **tắt** (`--allow-key-file` mới bật), vì
file đã đo ra 401 trong khi biến môi trường đo ra 200 trên đúng request đó.

---

## 4. 0 thật vs 0 rỗng

Đây là phần cốt lõi. Ba trạng thái **không được lẫn**:

| Tình huống | `status` | `score` | `provider_calls_made` | exit |
|---|---|---|---|---|
| Không có `--agent-cmd` | `NOT_RUN` | `null` | 0 | 0 |
| Có `--agent-cmd`, thiếu key | `NOT_RUN` | `null` | 0 | 0 |
| Có `--agent-cmd`, lệnh hỏng hết | `NOT_RUN` | `null` | 0 | 0 |
| Có key, provider thật trả về | `RAN` | số thật | > 0 | 0 |

`provider_calls_made` chỉ tăng **sau khi parse được verdict**. Lời gọi chết
không phải là một phép đo; đếm nó sẽ biến "chưa đo được gì" thành `0.0` trông
y hệt một thất bại thật. (Đây là lỗi đã có trong bản đầu tiên của chính file
này, phát hiện bằng stub runner; sửa tại `run_bench.py`, `run_agent_suite`.)

Hai chốt chặn cứng trong code:

- `run_agent_suite` — `provider_calls_made == 0` ⇒ `score = None`, không bao
  giờ là `0.0`.
- `selfcheck` — `status == "NOT_RUN"` mà `score` khác `None` ⇒ `HARNESS_SELFCHECK_FAILED`.

### Exit code

| Code | Nghĩa |
|---|---|
| `0` | Chạy được; coherence 1.0; agent chạy thật hoặc `NOT_RUN` hợp lệ |
| `2` | `LOAD_FAILED` — không nạp được / không có task nào |
| `3` | `ORACLE_REGRESSION` — coherence < 1.0, số agent đo sau là vô nghĩa |
| `4` | `AGENT_FAILED` — agent suite chạy rồi lỗi |
| `5` | `HARNESS_SELFCHECK` — bằng chứng của chính lần chạy không đủ |

Không có đường nào trả `0` mà chưa làm gì.

---

## 5. Vì sao đây **không** phải con số `X` của exit gate Phase 1

Roadmap yêu cầu `X` = pass rate trên `N` task, chạy 3 lần lấy median, ghi vào
`BASELINE.json` cấp gốc. **Bước này không sinh ra `X`**, và không nên giả vờ
sinh:

1. **Không đo được hành vi.** Muốn đo hành vi thì phải chạy Rust, tức `cargo`.
   Bước này bị cấm chạy cargo (đang có giữ build lock).
2. **Quần thể khác.** Baseline lịch sử (`oracle 5/5`, `agent 2/10`) đến từ
   terminal-bench 10 task qua `harbor` — **harness đó đã bị xoá** ở commit
   `5229c1a` cùng toàn bộ `benchmark_runs/`. Con số ở đây là 6 fixture trong
   repo. **Hai con số này không so sánh được.** `task_set_digest` tồn tại chính
   là để chặt cái đó lại.
3. **Luật của chính roadmap, áp đúng đơn vị đo.** "n=10 là nhiễu. Không coi 1/10 vs
   2/10 là so sánh được" — nguyên lý đó đúng, nhưng nó viết cho **tỉ lệ theo task**.
   Metric `--compare` so sánh ở đây là `oracle.rate` = *số check đạt / tổng số
   check gate*, tức mẫu số là **check**, không phải task. Sàn phân giải vì thế là
   `1 / 42 ≈ 0.0238` (một check), **không phải** `1/6 ≈ 0.167` như bản cũ đang
   dùng. Lấy nhầm đơn vị làm sàn rộng lên 7 lần: một check gate hỏng (delta
   0.0238) bị nuốt và gắn nhãn `WITHIN_NOISE`, tức một regression oracle thật bị
   báo là nhiễu. `--compare` giờ gắn `WITHIN_NOISE` cho delta **nhỏ hơn** một check
   (so sánh `<`, không phải `<=`) — delta đúng bằng một check là biến động thật,
   không phải nhiễu, nên nó phải lọt ra ngoài.

Phần P1.5 (chốt số `X`) **vẫn mở**, và cần một người chạy được `cargo`.

---

## 6. Bằng chứng harness thật

Không phải "nó chạy được" — dưới đây là những phép thử đã chạy thật.

| # | Cách thử | Kết quả mong đợi | Đã quan sát |
|---|---|---|---|
| 1 | `--agent-cmd` + sentinel, không key | sentinel **không** tồn tại | sentinel vắng; `NOT_RUN`, `score=None` |
| 2 | Set `KIRA_API_KEY` | cảnh báo **đúng 1 lần**, vẫn từ chối | `WARNING: KIRA_API_KEY is set but is NOT the working variable` (một dòng duy nhất) |
| 3 | `--tasks-dir` rỗng | `exit 2` | `LOAD FAILED: no task.toml found … an empty population is not a passing run` |
| 4 | Sửa `apply_count` trong **bản sao** | `exit 3` | `41/42`, coherence `0.9762`, `ORACLE_REGRESSION` |
| 5 | Bản sao sạch đặt ở đường dẫn khác | `exit 0`, 42/42 | chứng minh check không phụ thuộc vị trí |
| 6 | Stub runner local + key giả | `RAN`, score thật | `6 completed / 6 invoked`, `score 0.0` thật |
| 7 | `--agent-cmd` trỏ binary không tồn tại | `NOT_RUN`, **không** phải `0.0` | `0 completed / 6 invoked`, `score=None` |
| 8 | `--compare` bản sao | `WITHIN_NOISE` | `delta +0.0000`, sàn `±0.0238` (một check) |
| 9 | `--compare` quần thể khác (2 task) | `NOT COMPARABLE` | `population differs (6 → 2 tasks)` |
| 10 | `--compare` khi đúng **một check** đổi (41/42 → 42/42) | `IMPROVED`, **không** phải `WITHIN_NOISE` | `delta +0.0238`, sàn `±0.0238` |
| 11 | Chiều ngược lại (42/42 → 41/42) | `REGRESSED` + `exit 3` | `delta -0.0238`, sàn `±0.0238` |

Phép thử 4, 5, 10 và 11 dùng bản sao trong `%TEMP%`; `git status --porcelain
evaluation/tasks/` sau đó rỗng — fixture trong repo không bị đụng.

> **Ghi chú về `Set-Content` trên Windows.** Khi sửa bản sao fixture, đừng dùng
> `Set-Content -Encoding utf8`: PowerShell 5.1 chèn BOM, `tomllib` từ chối file,
> và harness báo `LOAD FAILED … Invalid statement (line 1)` — trông như lỗi
> fixture nhưng thật ra là BOM. Ghi bằng `[System.IO.File]::WriteAllText` với
> `UTF8Encoding($false)`. Harness đã fail-closed đúng cách ở đây, không phải lỗi của
> nó.

Bằng chứng nhúng trong chính `baseline.json`: `run_id`, `started_at` /
`finished_at` UTC, `duration_ms`, `harness.sha256` (hash của chính file
harness — không thể quy số cho ai khác), `git.commit` + `git.dirty`,
`tasks_loaded`, `task_set_digest`, `gate_checks`, `provider_calls_made`.

---

## 7. Điều chưa làm

1. **Chưa đo hành vi Rust.** Cần `cargo`; cấm trong bước này.
2. **Chưa có CI job.** Cố ý để nguyên — anh đã duyệt là không thêm.
3. **Chưa có `--agent-cmd` thật.** Harness chỉ được thử với stub local. Chưa từng
   gọi provider thật.
4. **Chưa chạy 3 lần lấy median** (P1.5 yêu cầu).
5. **Số task còn nhỏ.** 6 task cho `coherence`, và roadmap cần ≥ 30 task có điểm
   (P1.2).
6. **4 advisory fail ở `skills` chưa sửa** — cần người quyết fixture, không tự
   sửa vì `evaluation/tasks/` không thuộc sở hữu của bước này.
7. **Không sinh `BASELINE.json` cấp gốc** — thuộc output Phase 0, không thuộc
   bước này. Baseline ở đây là `evaluation/bench/baseline.json`.

---

## 8. Nếu muốn mở rộng

| Muốn làm | Sửa ở đâu |
|---|---|
| Thêm check oracle cho domain mới | `domain_cross_checks()` |
| Thêm task | Thêm `<domain>/task.toml` + `oracle.json` vào `evaluation/tasks/` |
| Đổi chính sách noise | `compare()` (`noise_floor`) |
| Chạy agent thật | Truyền `--agent-cmd` trỏ tới adapter provider + set `KIRAAI_API_KEY` |
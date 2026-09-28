# Kế hoạch tối ưu agent — bản v2 (sau đợt đo Terminal-Bench 2.1)

- Ngày: 2026-09-26
- Phạm vi: `agent/wind-agent` (harness), `agent/context/wind-context`, `services/router/wind-model`, `runtime/wind-runtime`
- Cổng chặn: giữ nguyên `TurnStateMachine` và completion gate — đóy là phần đang đúng
- Dữ liệu nền: [../benchmark_runs/reports/TB21_BASELINE_P40.md](../benchmark_runs/reports/TB21_BASELINE_P40.md)
- Thay thế thứ tự ưu tiên của bản v1, **không** phải thay kế hoạch cũ

---

## 0. Bài học đã đảo ngược thứ tự ưu tiên

Bản v1 nói "đòn bạo lớn nhất là context compaction". **Sai.** Lý do:

| Phát hiện | Hệ quả lên kế hoạch |
|---|---|
| 5/7 trial chết vì **một request timeout giết cả turn**, sau khi đã làm tới 27 model calls | Liveness đứng trên mọi thứ khác. Agent chết mất tất cả; agent chậm thì không mất gì. |
| `FailResponseRequest` **không có cách nói "request fail, turn đi tiếp"** — vòng đời request và turn bị hợp nhất | Hạn chế kiến trúc gốc, không phải lỗi cấu hình. |
| 2 fail-closed gate chặn toàn bộ lưu lượng (network allowlist, `model_route`) với thông báo trông **giống lỗi ở nơi khác** | Fail-closed đúng, nhưng phải chẩn đoán được từ bên ngoài. |
| Catalog compile-in đóng dấu cost-evidence bằng ngày viết tay `2026-09-11`, TTL mặc định 7 ngày | Bom hẹn giờ: **mọi route trả phí fail-closed từ 2026-09-18**. Mọi "sự thật có timestamp" trong artifact compiled-in là quả bom. |
| Probe dùng `policy_ttl_ms = None` (= không bao giờ hết hạn) trong khi production dùng 7 ngày | Sai lệch tham số đã làm sai lệch một giả thuyết. |
| Kết quả đo được: **1 pass / 7** | Chưa có điểm để so sánh. Mục tiêu giai đoạn 0 không phải "điểm cao" mà là **điểm phải là lỗi harness hoặc lỗi model, không phải lỗi ống nước**. |

## 1. Chỉ số dẫn dắt

Trước khi có điểm, cần một chỉ số đo đúng thứ đang hỏng:

```text
lost_work_turns = số turn chết trong khi đã có >= 1 hành động có tác dụng
                 VÀ >= 3 model calls
mục tiêu: 0
```

Đợt 26/09 nó bằng ~71%. Khi nó bằng 0, điểm số sẽ phản ánh model — và lúc đó mọi tối ưu khác mới đo được.

## 2. Thứ tự phase

### Phase A — Liveness: tách vòng đời request khỏi vòng đời turn

`FailResponseRequest` hiện mang `terminal_state`. Không tồn tại đường đi cho "request chết, turn sống": mọi lỗi provider — timeout, 5xx, rate-limit — đều đi thẳng ra `turn.failed`.

Sửa, tái dùng máy móc đã có:

1. Cho `fail_response` một biến thể **không finalize turn**: ghi `request FAILED` + usage + event, giữ turn `RUNNING`.
2. Trong loop, khi request chết **chưa commit** (`committed == false`) thì không finalize; nối vào đúng đường recovery đã có cho `CompletionOutput::Truncated` — append nudge ("response bị cắt ở Ns, tiếp tục bằng bước nhỏ hơn") rồi `continue`.
3. Bound riêng bằng `max_request_timeouts` (mới, mặc định 3). **Không** dùng chung `max_model_calls` — đó chính là lý do 27 calls rồi chết.
4. Timeout **đã commit** (đã stream ra content) vẫn phải chết: không thể giấu content rồi giả vờ chưa gì xảy ra.

Đây là thứ duy nhất trong repo có thể biến "chậm" thành "chậm nhưng đúng", và cũng là chỗ để cạnh tranh: một agent chết thì mất sạch, còn Codex/Claude chết vì timeout y hệt.

**Cổng:** `lost_work_turns = 0` trên bộ 12 task từng fail `FAIL_MODEL_LATENCY`. 2–3 ngày.

### Phase B — Legibility: mọi fail-closed gate tự nói lý do

1. Mỗi gate fail-closed phải có thông báo **chỉ ra cách mở**, ví dụ
   `provider domain 'kiraai.vn' is not allowed by policy; add it to [network].provider_domains or set model_route = "in_process"`.
2. `NetworkPolicy` đang là hằng số hardcode dù struct đã serde-sẵn → lấy allowlist từ `policy.toml`.
3. **Cổng chống bom hẹn giờ**: test khẳng định mọi artifact compiled-in có timestamp vẫn đúng ở thời điểm chạy. Đây là bài học đắt nhất của đợt 26/09.
4. Gỡ workaround TTL 1 năm trong `wind-router/tests/support/mod.rs` — nó đang **che giấu tái phát**.
5. Sửa `config/providers.kira.toml.example`: còn bug clamp `max_request_duration_ms == overall_timeout_ms`.

**Cổng:** một lệnh (`wind doctor --why-denied`) trả lời được "vì sao route này bị chặn". 1–2 ngày.

### Phase C — Budget khớp thực tế

`budget_verdict` đã có (soft limit + ceiling 4×, chỉ nới khi run còn tiến bộ) và **đã được nối** — `budget_stop_reason` gọi nó cho chiều model-call (`request_recovery.rs:106`), `derived_request_timeouts` cho phần còn lại (`:174`, `:193`), `tool_step.rs:87` cho chiều tool-call. Phần còn thiếu là trục **thời gian** (xem `docs/bench-remediation-plan.md` G3.3).

Deadline per-request cũng phải suy ra từ ngân sách turn, không đặt hằng số: TTFT đo được **2.28s** trên prompt đơn giản nhưng vượt **300s** trên task khó — biến thiên 100×, hằng số là mô hình sai. 2 ngày.

### Phase D — Context economics

Codex công bố: giữ reasoning + compaction đưa ARC-AGI-3 từ 13.3% → 38.3%, output token giảm 6×. Vẫn là đòn lớn nhất về **năng lực**, nhưng phải đo trước khi sửa:

1. Cầu đo offline (scripted provider) cho: token/task theo độ dài task, tỉ lệ drop, **tỉ lệ cache-read** (đang 75% — không được hồi quy), và "tri thức có mất khi drop không".
2. `ContextStrategy` mới: khi drop, **ghi observation / decision / verification-failure vào task-scoped working set** (đã có sẵn, đã durable) → drop mà không mất tri thức. Đây là khác biệt thật với Codex, họ tóm tắt bằng LLM nên mất chi tiết.
3. Giữ reasoning token của các step quyết định khi compact.

1–2 tuần.

### Phase E — Verification thành giá trị thật

Forensics cho thấy `verification runs: []` — gate chưa từng chạy, nên nó là **bề mặt fail chứ không phải giá trị**: không có plan + có side-effect = `FAILED` → ném sạch công đã làm.

- Self-detect: không có plan thì loop tự dò lệnh test từ workspace (`cargo test` / `pytest` / `package.json scripts.test`) qua `ToolPort` — tất định, không cần index.
- Outcome `INCONCLUSIVE` thay vì `FAILED` khi không suy ra được plan: giữ kết quả, gắn cờ, **không** giả làm pass. Biến thể này **đã có sẵn** (`agent/wind-agent/src/domain/state.rs:116`) và đã nằm trong CHECK constraint (`migrations/sqlite/0004_tool_runtime.sql:113-114`) — không cần thêm `UNVERIFIED` như bản thảo trước đề xuất.

1 tuần.

### Phase F — Scale

2.8k LOC scheduler/tasks/ledger đã build (WA04) nhưng coding loop **chưa spawn gì** — không tồn tại tool `Agent`. Nối `spawn_task` vào `TaskGraphStore` + `LeaseTable` + `BudgetLedger` sẵn có; context cách ly theo task là thiết kế đã có.

2–3 tuần, chỉ làm sau E.

## 3. Kỷ luật đo lường

Khoản lãng phí lớn nhất của đợt 26/09 là thời gian, không phải code.

1. **Probe phải dùng tham số production.** `policy_ttl_ms = None` đã đánh lừa một giả thuyết.
2. **Mỗi giả thuyết viết falsifier trước**, ngân sách 20 phút. Quá hạn thì báo "chưa root-cause" kèm phần đã loại trừ, đừng đào tiếp.
3. **Luôn smoke 10 task trước batch** — cứu 2 lần trong một ngày (network policy, `model_route`).
4. **Fail-closed gate phải có test khẳng định lỗi chỉ ra cách mở**, không chỉ khẳng định lỗi tồn tại.
5. **Đừng giả thuyết từ "trông như"** — 40 phút đổ vào một `impl` so khớp chính xác.

## 4. Việc chưa làm / rủi ro còn mở

- **Phase D/E chưa đụng** vì chưa có cầu đo để bảo vệ.
- `kira/mimo-v2.6-flash` khai báo `aliases: []`. `ModelRecord::matches` đã resolve được qua `provider_model_id` nên không cần alias; lý thuyết "alias gây lỗi" đã bị bác bỏ, giữ lại chỉ để không ai thêm vào.
- Một nhánh sửa khác đã vá lỗi catalog bằng **TTL 1 năm** trong test và gọi đó là "launch-blocking". Phải gỡ.
- Key benchmark đã nằm trong log chat → cần revoke sau khi hết dùng.
- `benchmark_runs/` vẫn bị `.git/info/exclude` chặn, nên adapter (định nghĩa cấu hình benchmark) không nằm trong version control.

## 5. Ngay bây giờ

Phase A là thứ duy nhất đáng làm tiếp: đòn bậy lớn nhất còn lại, và nó biến các trial 26/09 từ "chết vì timeout" thành "chậm nhưng đi tới". Phase B và C có thể chạy song song vì không chạm file của Phase A.

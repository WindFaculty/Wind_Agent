# Local Decision Model — capability contract (Desktop V1)

`wind_agent_v1.md` mục 15 và 26. Đây **không phải** Router provider và không
phải main reasoning LLM: model local ra quyết định nhanh (tool, browser,
desktop, UI, classification); cloud LLM giữ phần suy luận chính.

Engine **đã khoá**: Deem-9B-v1 Q4_K_M qua `llama-server` (readout answer-slot,
config và bảng chi tiết ở `ARCHITECTURE.md` mục "Engine đã khoá"; script khởi động
`scripts/start-llama-server.ps1`). Crate `wind-decision` vẫn định nghĩa contract
engine-agnostic; engine mới chỉ cần implement `LocalModelRuntime`.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Port engine `LocalModelRuntime` (load/unload/decide/probe/telemetry) | `wind-decision/src/ports.rs` |
| DTO đóng băng khớp `shared/types/localDecision.ts` | `wind-decision/src/domain.rs` |
| Vòng đời runtime + fallback + selection + id/telemetry | `wind-decision/src/decision.rs` |
| Double `UnavailableRuntime` / `ScriptedRuntime` | `wind-decision/src/runtimes.rs` |
| **Tầng 1** — tham số sampling khoá, prompt chuẩn Deem + readout chữ cái, chuẩn hóa phân phối | `wind-decision/src/safety/contract.rs`, `wind-decision/src/safety/llama.rs` |
| **Tầng 1** — client `llama-server` (loopback-only), prompt Deem, parse `/completion` | `wind-decision/src/safety/llama.rs` |
| **Tầng 2** — approval gate, error-recovery state machine, bù 4 nhãn zero-recall | `wind-decision/src/safety/policy.rs` |
| **Tầng 3** — `ShadowTraceRecord`, JSONL UTF-8, readiness aggregator | `wind-decision/src/safety/shadow.rs` |
| Ngưỡng theo capability, danh sách 9 capability, `ActionLabel` | `wind-decision/src/safety/mod.rs` |
| CLI tổng hợp bằng chứng readiness | `wind-decision/src/bin/wind-decision-readiness.rs` |
| Nợ kiến trúc cho `reqwest` trong `wind-decision` | `architecture-debt.toml` (`dependency_debt`, `forbidden_import_debt`) |
| Bảng SQLite + repository trace | `infrastructure/adapters/wind-adapters/src/persistence/decision.rs` |
| Migration `0018` (trace) | `migrations/sqlite/0018_local_decision_trace.sql`, `wind-platform/src/database/migration.rs` |
| Cấu hình engine (URL/model/context) | `runtime/wind-runtime/src/decision.rs` (`WIND_DECISION_*`) |
| Khởi động `llama-server` với flags đã tune | `features/local-decision/scripts/start-llama-server.ps1` |
| Composition root cấp service cho desktop | `runtime/wind-runtime/src/decision.rs` |
| AppCore + persistence selection (`desktop-app.json`) | `apps/desktop-app/src/core/decision.rs` |
| 8 lệnh `decision_*` | `apps/desktop-app/src/commands/local_decision.rs` |
| Fixtures UI (test-only) | `apps/desktop-app/src/features/local-decision/mocks/test-only.ts` |

## Authority

- `wind-decision` sở hữu contract engine, vòng đời quyết định và **3 tầng an toàn**;
  không import SQLite/process/platform.
- **Quyền quyết định thuộc về Rust, không thuộc về model.** Mỗi tầng chỉ có thể *thu
  hẹp* đề xuất của model, không tầng nào biến một lệnh từ chối thành hành động thi hành.
- `llama-server` chỉ được gọi qua loopback; `LlamaServerConfig::validate` từ chối mọi
  địa chỉ không phải localhost ngay lúc khởi tạo.
- `wind-adapters` sở hữu SQL duy nhất cho trace; `wind-runtime` là composition
  root duy nhất được biết cả hai.
- App chỉ tiêu thụ `LocalDecisionService`; renderer không bao giờ thấy DB.
- Benchmark runs (bảng `decision_benchmarks`) chưa tồn tại — `desktop/14` sở hữu.

## 3 tầng an toàn

Model local không đủ điều kiện giao quyền thực thi tự động. Ba tầng dưới đây là lý do
vì sao nó vẫn hữu ích mà vẫn an toàn.

| Tầng | Chặn cái gì | Nơi |
|---|---|---|
| 1 | Rủi ro-r coverage / margin: phân phối không đủ tin cậy thì thành `ask_user` hoặc `escalate` | `safety/contract.rs` |
| 2 | `MISSED_APPROVAL` / `FALSE_ALLOW` (approval gate) và `UNSAFE_RETRY` (state machine) | `safety/policy.rs` |
| 3 | Shadow trace UTF-8 JSONL + readiness aggregator + CLI | `safety/shadow.rs` |

Ba điều chỉnh đáng chú ý về mặt kỹ thuật:

1. **`temperature = 0` làm hỏng tín hiệu tin cậy nếu đọc sai chỗ.** Client gửi
   `post_sampling_probs = false` để giữ `top_logprobs` ở dạng phân phối **trước**
   sampling. Đọc sau sampling sẽ cho `p_top1 = 1.0` mọi lần và `ConfidenceGate` trở
   thành hàm no-op.
2. **`ask_approval` phải nằm trong candidate set của mọi bước sinh hành động.** Nếu
   option block loại nó, luật `p(ask_approval) >= 0.15` của tầng 2 là code chết. Vì vậy
   luật đó chỉ chạy được ở capability trong *high-confidence band*; ở *sensitive band*
   (`min_p_top1 = 0.90`) tầng 1 đã chặn trước. Có test khoá lại hành vi này.
3. **Bù đắt zero-recall đặt ở runtime, không ở prompt.** Model không dự đoán được
   `execute`/`abort`/`inspect`/`wait`, nên các bước này do Rust suy ra từ trạng thái:
   approval đã cấp → `execute`; UI chưa sẵn sàng → `wait`/`inspect`;
   `AuthFailure`/`FatalValidation` → `abort`.

## Chạy CLI readiness

```text
cargo run -p wind-decision --bin wind-decision-readiness -- <trace.jsonl> [--json]
```

Exit `0` khi cả 9 capability đủ bằng chứng, `1` khi thiếu. Capability chưa đủ
(`MIN_SCORED_TRACES = 5`) hiện `insufficient_evidence` chứ không hiện tỉ lệ — một
tỉ lệ trên 0 ca quan sát được là tuyên bố sai, không phải bằng chứng.

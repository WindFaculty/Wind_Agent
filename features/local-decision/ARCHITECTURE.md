# Local Decision Model — ARCHITECTURE

## Dependency direction

```text
apps/desktop-app (AppCore, 8 decision_* commands)
        │  wind-runtime
        ▼
runtime/wind-runtime::decision  (composition root: mở storage, ghép repo + service)
        │                         │
        │ wind-adapters           │ wind-decision
        ▼                         ▼
persistence/decision.rs      domain/ + ports/ + runtimes/ + decision.rs + safety/
(SQLite, migration 0018)     (serde + thiserror + serde_json + reqwest)
```

`wind-decision` không import SQLite, process hay platform API. Nó **có** nói HTTP
tới một `llama-server` trên loopback (`safety/llama.rs`) — client đó bị nhốt trong
một module, từ chối mọi URL không phải localhost, và không để reqwest xuất hiện
trên bất kỳ chữ ký `pub` nào. Nợ kiến trúc được ghi ở `architecture-debt.toml`
(`dependency_debt` + `forbidden_import_debt`), cả hai đều có `remove_by_phase`.

Engine (`desktop/15`) và repository SQL vẫn implement port của nó mà không kéo
theo nhau.

## 3 tầng an toàn

```text
llama-server ──(GBNF, greedy, seed 42)──► LabelDistribution
                                              │
                            ┌─────────────────┴─────────────────┐
                            │                                   │
                    TẦNG 1 contract.rs                TẦNG 2 policy.rs
                    ConfidenceGate                    PreExecutionApprovalGate
                    resolve_local_search              ErrorRecoveryStateMachine
                            │                                   │
                            └─────────────────┬─────────────────┘
                                              ▼
                            final_effective_decision
                                              │
                                              ▼
                    TẦNG 3 shadow.rs — ShadowTraceRecord (JSONL UTF-8)
                                              │
                                              ▼
                    aggregate_readiness ──► CLI readiness
```

| Việc | Nơi có quyền |
|---|---|
| Tham số sampling, grammar, chuẩn hóa phân phối | `wind_decision::safety::contract` |
| Ngưỡng tin cậy theo capability | `wind_decision::safety::ConfidenceGate` |
| Transport `llama-server` (loopback-only) | `wind_decision::safety::llama` |
| Chặn hành động tác động, ép `ask_approval` | `wind_decision::safety::PreExecutionApprovalGate` |
| Quyết định `abort` vs `retry` | `wind_decision::safety::ErrorRecoveryStateMachine` |
| Bù đắt `execute`/`abort`/`inspect`/`wait` | `wind_decision::safety::policy` |
| Ghi trace, tổng hợp readiness | `wind_decision::safety::shadow` |

## Authority

| Việc | Nơi có quyền |
|---|---|
| Định nghĩa request/response/telemetry/vòng đời | `wind-decision::ports`, `wind-decision::domain` |
| Chọn runtime + fallback + ghi trace | `wind-decision::decision::LocalDecisionService` |
| **Quyết định cuối cùng có tác động** | `wind-decision::safety` (Tầng 1 + Tầng 2) |
| SQL + bảng trace | `wind-adapters::persistence::decision` (qua `wind-platform::database`) |
| Migration | `wind-platform` `MIGRATIONS` + `migrations/sqlite/0018_*.sql` |
| Chọn engine nào được đăng ký | `wind-runtime::decision::open_local_decision` (chỉ `UnavailableRuntime`) |
| Persist tên runtime đã chọn | `apps/desktop-app` `desktop-app.json` (`decision_runtime`) |

## Invariants

1. **No fake inference.** Production chỉ đăng ký `UnavailableRuntime`;
   `ScriptedRuntime` là test double, không bao giờ được composition root đăng ký.
2. **Honest states.** `configured=false` khi engine không available;
   `not_configured`/`unloaded` luôn kèm `reason`; telemetry không đo được là
   `null`, không bao giờ `0`.
3. **No silent success.** `decide` khi runtime chưa `ready` (hoặc engine lỗi)
   ghi record `fallback=true` + `fallbackReason` + `result=unknown` và trả
   `DecisionOutcome::Fallback`. Không có nhánh "thành công im lặng".
4. **Durable trước khi trả lời.** Record và log được commit vào SQLite trước
   khi outcome trả về; lỗi store trả `DecisionError::Store`, không bị nuốt.
5. **Một writer.** Trace dùng `wind-platform::database::Storage` (single-writer,
   WAL) trên DB app-local `<app data>/local-decision/state/wind.db`; không đụng
   DB của host.
6. **Frozen wire.** DTO serialize `camelCase` khớp
   `apps/desktop-app/src/shared/types/localDecision.ts`; 8 lệnh giữ đúng arity
   Foundation.
7. **Rust quyết định, model gợi ý.** Mỗi tầng chỉ *thu hẹp* đề xuất của model.
   Không tầng nào biến một lệnh từ chối thành hành động thi hành.
8. **Fail-closed.** Phân phối lỗi (NaN, âm, tổng 0, nhãn ngoài candidate set),
   response thiếu `top_logprobs`, và lỗi không phân loại đều là `PolicyError`, không
   bao giờ được vá lặng để thành quyết định.
9. **Loopback-only.** `LlamaServerConfig::validate` từ chối mọi host không phải
   localhost, tại lúc khởi tạo chứ không tại lúc gọi.
10. **Đo trước sampling.** Client gửi `post_sampling_probs = false`. Đọc phân phối
    sau khi `temperature = 0` sẽ cho `p_top1 = 1.0` mọi lần và biến
    `ConfidenceGate` thành hàm no-op.
11. **Candidate set là hợp đồng.** Mỗi capability có một tập nhãn riêng, và grammar
    GBNF gửi lên server lấy đúng tập đó. `ask_approval` phải có mặt trong mọi tập
    sinh hành động, nếu không luật `p(ask_approval) >= 0.15` của Tầng 2 là code chết.
12. **Trace là UTF-8 JSONL append-only.** Ghi qua byte, không qua codepage Windows.
    Record không có ground truth thì không tính vào tỉ lệ nào — chưa biết không
    phải là đồng ý.
13. **Không tuyên bố thiếu bằng chứng.** `aggregate_readiness` trả
    `EvidenceStatus::InsufficientEvidence` khi `scored < MIN_SCORED_TRACES`, và
    `None` (không phải `0.0`) cho tỉ lệ khi không ca nào được quan sát.

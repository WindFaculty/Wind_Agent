# G03 final verdict — Model Gateway và Chat đơn Agent

Ngày: 2026-09-12. Commit nền: `03b8385` (G02). Commit G03 và SHA được pin trong
[`evidence/g03/run.json`](../../../evidence/g03/run.json) bởi commit tài liệu kế tiếp.
Evidence: [`evidence/g03/`](../../../evidence/g03/README.md).

```text
G03 — MODEL GATEWAY & SINGLE-AGENT CHAT
=======================================

Canonical Contracts        PASS
Secret Isolation           PASS
Model Catalog              PASS
Scripted Adapter           PASS
Real MVP Adapter           PASS
Capability Validation      PASS
Provider Option Validation PASS
Context Budget             PASS
Direct Agent Strategy      PASS
Streaming                  PASS
Cancellation               PASS
Timeout Handling           PASS
Bounded Buffers            PASS
Stream Commitment          PASS
Fallback Semantics         PASS
Fallback Option Protocol   PASS
Bounded Concurrency        PASS
Usage Persistence          PASS
History Persistence        PASS
G02 Regression             PASS

Critical invariants:
Credential leakage           NONE
Stream stitching             NONE
Capability bypass            NONE
Runtime hang                 NONE
Unbounded stream buffer      NONE
Unbounded provider workers   NONE
Arbitrary option passthrough NONE
Duplicate terminal state     NONE
History corruption           NONE

FINAL VERDICT:
READY_FOR_G04

Blocking issues:
- none

Evidence:
- Commit SHA: 03b8385 (G02 base) + commit G03 (pin trong evidence/g03/run.json)
- CI run: local full suite `cargo test --workspace --locked --all-features` → 284 pass / 0 fail / 1 ignored (live smoke)
- Scripted provider report: evidence/g03/test-run.txt (scripted matrix + gateway pipeline)
- Live provider smoke: evidence/g03/live-smoke.txt (OpenRouter openai/gpt-4o-mini, key redacted,
  usage/cost/history persist; nhánh thiếu key fail với BLOCKED)
- Security/redaction report: evidence/g03/secret-scan.txt (0 plaintext occurrences)
- Streaming report: evidence/g03/test-run.txt (§streaming/commitment tests)
- Cancellation report: evidence/g03/demo-run.txt + test-run.txt
- Bounded concurrency (adapter không hợp tác): test-run.txt
  (§gateway_pipeline::non_cooperative_adapter_cannot_exceed_bounded_concurrency)
```

## Ghi chú verdict

1. **Provider authority**: mọi request model đi qua `wind-model-gateway`; agent runtime và CLI
   không có đường gọi provider trực tiếp. `ModelGatewayService` là cửa duy nhất, adapter được
   đăng ký theo protocol và credential chỉ được resolve bên trong pipeline.
2. **Credential isolation**: config chỉ chứa `secret://`/`env://`; `SecretValue` zeroize khi drop,
   `Debug/Display` là `[REDACTED]`, giá trị resolve được đăng ký với redactor. DB/event/log/CLI
   scan 0 xuất hiện.
3. **Commitment**: commit khi token đầu tiên hiển thị (hoặc external action ở G04); sau commit
   không retry/fallback. Test đếm provider call = 1 sau commit.
4. **ToolCall boundary**: G03 parse/validate/persist/display; không tồn tại executor trong
   runtime nên không thể execute. `model_tool_calls` là bàn giao cho G04.
5. **Crash honesty**: crash A/B/C đều reconcile thành `INTERRUPTED`; không có response
   `COMPLETED` nào được tạo nếu thiếu receipt.
6. **G02 regression**: toàn bộ suite G02 (storage, session, event, artifact, crash recovery,
   backup/restore, CLI) vẫn PASS; runtime không giữ SQLite transaction trong lúc stream.
7. **Bounded concurrency với adapter không hợp tác**: permit được giữ bởi `PermitReaper` cho tới
   khi provider worker thực sự kết thúc. Test `non_cooperative_adapter_cannot_exceed_bounded_concurrency`
   dùng adapter cố tình bỏ qua `CancelToken`, chứng minh request thứ hai bị chặn trước dispatch
   (provider call = 0) trong khi worker cũ còn sống, và slot chỉ được trả sau khi worker kết thúc
   (peak live worker = 1). Đánh đổi được ghi nhận: worker treo vĩnh viễn giữ permit vĩnh viễn
   thay vì cho phép vượt bound.
8. **Provider option protocol cho fallback**: `provider_options` chỉ được truyền cho instance
   cùng protocol; fallback khác protocol bị loại trước dispatch và ghi `AttemptRecord`
   (`fallback_with_mismatched_provider_options_is_rejected`). Không còn clone options của primary
   sang fallback.
9. **Live smoke trung thực**: thiếu/empty `OPENROUTER_API_KEY` → test fail với `BLOCKED`, không
   silent-pass; khi có key, test assert outcome `COMPLETED`, usage (input/output/total), cost có
   source `openrouter-usage`, và history/usage persist qua restart (`live-smoke.txt`). Adapter
   OpenRouter gửi `usage.include=true` để cost được trả về trong chunk cuối.

## Điều kiện chuyển G04

Các contract G04 cần đã ổn định và có test: `ModelRequest`, `ModelResponse`, `ToolCall`,
`ModelStreamEvent`, `ProviderError`, `Usage`, turn lifecycle, cancellation, stream commitment,
context builder, provider capability. Điểm dừng G03 đúng boundary:

```text
model -> ToolCall -> validate + persist -> STOP
```

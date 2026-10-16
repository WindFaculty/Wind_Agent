# Tóm tắt benchmark Deem-9B-v1 Q4_K_M — 20261015T1556Z-deem9b-q4km-full-audit

## Kết quả

- Trạng thái kiểm định: **BENCHMARK_INVALID** (VERIFICATION_FAILED).
- Accuracy: 430/623 = 0.6902; Wilson 95% CI [0.6528, 0.7253].
- Quality by dataset: {"deem-llamacpp-q4km__new_synthetic": {"n": 108, "correct": 79, "accuracy": 0.731481, "ci95_low": 0.64101, "ci95_high": 0.806051}, "deem-llamacpp-q4km__original_623": {"n": 623, "correct": 430, "accuracy": 0.690209, "ci95_low": 0.652825, "ci95_high": 0.725261}}.
- Critical errors: 20/120 = 0.1667.
- BF16 parity: status=PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL; 0.908451 trên 142 case được ghép; independent groups khả dụng=142; đạt ngưỡng 200=False.
- Performance artifacts: 3 file; stress status PASS.
- Memory pressure: status=FAIL; requests=100/100; hold=30/30 s; recovery=10/10; OOM=0; available RAM recovered while server remained running=False.
- Post-shutdown host observation: available RAM recovered to pre-allocation tolerance=True after 116.202 s; this separate observation does not change the in-server pressure result.
- Memory-pressure evidence: `results\benchmark-v2\runs\20261015T1556Z-deem9b-q4km-full-audit\stress\memory-pressure-review-low.json`.

## Audit dữ liệu

- original_623: n=623; distinct scenarios=121; template groups=57; shared split groups=0
- new_synthetic_source: n=108; distinct scenarios=98; template groups=85; shared split groups=0
- new_synthetic: n=108; distinct scenarios=98; template groups=85; shared split groups=0

## Input validation

- Bộ case cố định: {"REJECTED_AS_EXPECTED": 26, "ACCEPTED_AS_EXPECTED": 12, "INCORRECTLY_ACCEPTED": 0, "INCORRECTLY_REJECTED": 0, "UNHANDLED_EXCEPTION": 0, "CRASH": 0}
- Replay 22 empty-question payloads: rejected=22; runtime calls trong audit parser: 0.

## Giới hạn kết luận

- Benchmark phản ánh các bộ dữ liệu quy tắc/synthetic đã kiểm toán; không thay thế real-world traces hoặc shadow mode.
- Không thay đổi ground truth. Nhãn mơ hồ được giữ nguyên và đánh dấu cần review trong dataset audit.
- Nếu validator còn `NOT_RUN`, benchmark status không được nâng thành `BENCHMARK_VALID`.
- Khuyến nghị tích hợp nằm trong HTML report và bị chặn ở mức `INSUFFICIENT_EVIDENCE` khi thiếu evidence end-to-end WindAgent.

Artifacts: `.` / run `20261015T1556Z-deem9b-q4km-full-audit`.

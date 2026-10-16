# Tóm tắt benchmark Deem-9B-v1 Q4_K_M — 20261015T1556Z-deem9b-q4km-full-audit

## Kết quả

- Trạng thái kiểm định: **BENCHMARK_PARTIALLY_VALID** (PARTIALLY_VERIFIED).
- Accuracy: 79/108 = 0.7315; Wilson 95% CI [0.6410, 0.8061].
- Critical errors: 10/34 = 0.2941.
- BF16 parity: status=PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL; 0.908451 trên 142 case được ghép; independent groups khả dụng=142; đạt ngưỡng 200=False.
- Performance artifacts: 3 file; stress status PASS.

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

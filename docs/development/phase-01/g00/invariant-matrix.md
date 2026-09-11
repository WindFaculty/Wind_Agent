# Invariant Matrix — G00-08

Trạng thái: hoàn thành tại G00-08. Bảng đầy đủ 100 dòng: [invariant-traceability](../../architecture/invariant-traceability.md). Nguồn invariant gốc: [docs/14-production-invariants.md](../../14-production-invariants.md).

## 1. Schema theo dõi

Mỗi invariant có đủ: `invariant_id`, `statement`, `owner`, `phase`, `enforcement`, `test_type`, `test_id` (case ID), `evidence`, `status`, `notes`. Không dùng `TBD` cho evidence location ở thời điểm đóng G00.

| Trạng thái | Ý nghĩa | Số lượng |
|---|---|---:|
| `evidence` | Có evidence thật từ spike G00 (SP-01..SP-06) | 25 |
| `planned` | Đã gán owner/phase/case; kiểm chứng ở phase tương ứng | 71 |
| `review-required` | Cần đặc tả case/policy trước khi kiểm chứng (65, 66, 70, 71) | 4 |
| **Tổng** | | **100** |

## 2. Kết quả test G00-08

| Test | Yêu cầu | Kết quả |
|---|---|---|
| INV-01 Coverage | 100/100 invariant có owner | PASS |
| INV-02 Phase assignment | 100/100 có implementation/verification phase | PASS |
| INV-03 Verification classification | 100/100 có ≥1 verification strategy phù hợp | PASS |
| INV-04 Evidence location | Không `TBD` khi đóng G00 | PASS |
| INV-05 No false PASS | Chưa chạy test → `planned`/`review-required`, không PASS | PASS (4 review-required, 71 planned) |

## 3. Phân bổ phase

| Nhóm | ID | Ghi chú |
|---|---|---|
| G00 | 1, 2 | Authority/advisory; phần lớn kiểm ở G04/G05 |
| G01 | 65, 66, 86–90 | Config/log/redaction/dependency/canonical path |
| G02 | 3, 7–9, 30–41, 99 | Session/storage/event/recovery |
| G03 | 5, 6, 20–29 | Gateway/credential/stream/task-agent model |
| G04 | 10–19, 49–64, 72–93 | Authority/policy/tool/verification/side effect |
| G05 | 2, 41–48, 94–98, 100 | Python IPC/advisory/fallback |
| G09/G11/G12 | 67–71, 84, 85 | MCP/plugin/browser/desktop/recording |

Quy ước case: `INV-<ID>-<slug>`; evidence lưu theo `docs/operations/evidence/<UC-ID>/` hoặc thư mục test tương ứng.

## 4. Không false PASS

- 25 invariant `evidence` đều truy vết được tới `spikes/SP-*/evidence/run.json` hoặc báo cáo SP tương ứng.
- Recording: không invariant nào của G12 được đánh dấu đạt (SP-07 capture deferred).
- 4 invariant `review-required` phải có đặc tả redaction (G01) và UI-action/recording policy (G11/G12) trước khi kiểm chứng.

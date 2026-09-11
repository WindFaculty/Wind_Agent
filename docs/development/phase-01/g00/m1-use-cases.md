# M1 Use Cases — Mapping và traceability

Trạng thái: khóa tại G00-01. Nguồn canonical: [mvp-acceptance](../../operations/mvp-acceptance.md) §3 (UC-01..UC-12). File này map UC ↔ scenario M1-A ↔ authority owner ↔ stage.

## 1. Actor và authority

| Actor | Vai trò | Authority |
|---|---|---|
| Người dùng (CLI) | Gửi command, trả lời approval | Input only — không commit state |
| Rust runtime | Execute authority: state, permission, model request, side effect | Duy nhất |
| Python worker (G05) | Advisory plan/review | Không authority |
| Provider | Model transport | Không authority nội bộ |

## 2. UC → M1-A → stage

| UC | M1-A | Use case | Authority owner chính | Stage |
|---|---|---|---|---|
| UC-01 | M1-A01 | Tạo session cho repository hợp lệ | `wind-session-runtime` + `wind-storage` | G02 |
| UC-02 | M1-A03 (một phần) | Chat với model, token dần | `wind-model-gateway` + `wind-session-runtime` | G03 |
| UC-03 | M1-A02/A03/A04/A05/A06 | Agent đọc code, sửa lỗi, chạy test, xem diff | `wind-agent-runtime` + `wind-tool-runtime` | G03/G04 |
| UC-04 | M1-A07/A08 | Duyệt/từ chối/hết hạn thao tác | `wind-policy` + `wind-approval` | G04 |
| UC-05 | M1-A04 (escape) | Ghi ngoài workspace bị chặn | `wind-workspace` + `wind-policy` | G04 |
| UC-06 | M1-A09 | Hủy shell command có process con | `wind-tool-runtime` + `wind-sandbox` | G04 |
| UC-07 | M1-A10 | Runtime restart + resume | `wind-app` + `wind-storage` | G02/G04 |
| UC-08 | M1-A11 | Provider lỗi sau token đầu | `wind-model-gateway` | G03 |
| UC-09 | M1-A04/A12 | Người dùng sửa file trước khi apply patch | `wind-workspace` + `wind-tool-runtime` | G04 |
| UC-10 | (contract) | Idempotency key dùng lại | `wind-command-runtime` | G02 |
| UC-11 | M1-A05/A12 | Model báo xong nhưng test còn lỗi | `wind-agent-runtime` verification | G04 |
| UC-12 | (toàn bộ) | Chạy không có Python | `wind-app` | G04/G05 |

Ghi chú traceability: mọi UC đều dựa trên nền tảng **G01** (workspace build, schema generation, config, logging, CLI bootstrap, test harness); các stage G02–G04 ở bảng trên là nơi capability được implement và nghiệm thu.

## 3. Use case ngoài M1

Multi-agent/delegation, browser/desktop action, recording, MCP/plugin, memory/retrieval, daemon/API/Desktop — xem [m1-scope §3](m1-scope.md).

## 4. Chi tiết scenario

Mỗi M1-A có precondition, input, authority, command/event, transition, artifact, failure behavior và acceptance criteria tại [m1-acceptance-scenarios.md](m1-acceptance-scenarios.md). Test ID và evidence: [g00-test-report.md](g00-test-report.md).

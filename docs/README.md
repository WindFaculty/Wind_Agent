# WindAgent Architecture Docs

Tài liệu kiến trúc WindAgent, được phân loại từ [doc.md](../doc.md) thành các file theo chủ đề.

## Product architecture baseline (P00)

For the current product roadmap, use [Plan_v1.md](../Plan_v1.md) for phase
order and gates, and [the P00 desktop/runtime contract](architecture/desktop-runtime.md)
as the normative architecture index. Its seven linked contracts define the
Mission, Capability, Policy, Broker/Audit, Router, Computer Action, and Recorder
boundaries. The older WA00–WA10 and target-v1 material below is retained as
prior design/evidence; it is not proof that those features are wired or a
replacement for the P00 product contracts.

## Kế hoạch kiến trúc đích v1 — WA00–WA10

[Bắt đầu tại mục lục kế hoạch](development/target-v1/README.md): 11 kế hoạch triển khai theo phase, dựa trên [kiến trúc đích v1](../WindAgent_Target_Architecture_v1.md). Mỗi kế hoạch có đầu vào, bản đồ file/ownership, đầu việc, đầu ra, gate kiểm thử và rollback; mục lục chứa quy ước cho AI, mẫu bàn giao và truy vết 16 scenario nghiệm thu. Trạng thái hiện tại là kế hoạch, chưa phải báo cáo triển khai.

## Tài liệu kiến trúc nguồn

| # | File | Nội dung |
|---|------|----------|
| 01 | [01-authority-boundary.md](01-authority-boundary.md) | Ranh giới quyền hạn Rust/Python, IPC, tiến trình Python worker |
| 02 | [02-turn-execution.md](02-turn-execution.md) | Luồng thực thi một lượt hội thoại (turn) end-to-end |
| 03 | [03-agent-and-task-model.md](03-agent-and-task-model.md) | Mô hình đa agent, state machine của agent và task |
| 04 | [04-storage-model.md](04-storage-model.md) | SQLite, bảng quyền hạn, filesystem authority, concurrency |
| 05 | [05-event-model.md](05-event-model.md) | Danh mục sự kiện (event model) |
| 06 | [06-context-architecture.md](06-context-architecture.md) | Kiến trúc context và thứ tự ưu tiên |
| 07 | [07-model-gateway.md](07-model-gateway.md) | Model gateway, stream commitment |
| 08 | [08-tool-execution.md](08-tool-execution.md) | Pipeline thực thi tool call |
| 09 | [09-workspace-authority.md](09-workspace-authority.md) | Workspace authority, worktree model |
| 10 | [10-recovery-model.md](10-recovery-model.md) | Recovery model, xử lý Python worker failure |
| 11 | [11-recording-architecture.md](11-recording-architecture.md) | Kiến trúc ghi hình (recording) |
| 12 | [12-security-boundaries.md](12-security-boundaries.md) | Ranh giới bảo mật với Python, provider, plugin, MCP |
| 13 | [13-dependency-model.md](13-dependency-model.md) | Hướng phụ thuộc crate và các phụ thuộc bị cấm |
| 14 | [14-production-invariants.md](14-production-invariants.md) | 100 bất biến (invariants) của hệ thống |

## Kế hoạch phát triển

[Kế hoạch tổng](../windagent_development_plan.md) chia kiến trúc đích thành G00–G13.

| Giai đoạn | Tài liệu | Nội dung | Trạng thái |
|---|---|---|---|
| G00 | [Kiến trúc và hợp đồng](development/phase-01/g00-architecture-and-contracts.md) | MVP use cases, ADR, quyền sở hữu, contracts và mẫu kiểm chứng | **Đã thực hiện** — [báo cáo](development/phase-01/g00-delivery-report.md), [test report](development/phase-01/g00/g00-test-report.md), [verdict](development/phase-01/g00/g00-final-verdict.md) |
| G01 | [Nền tảng và CI](development/phase-01/g01-foundation-and-ci.md) | Workspace, schema, config, logging, CLI, test harness và build | **Đã thực hiện** |
| G02 | [Durable runtime](development/phase-01/g02-durable-runtime.md) | Storage, session lifecycle, command/event, artifacts và recovery | **Đã thực hiện** — [test report](development/phase-01/g02/g02-test-report.md), [verdict](development/phase-01/g02/g02-final-verdict.md), [evidence](../evidence/g02/README.md) |
| G03 | [Model gateway và chat](development/phase-01/g03-model-gateway-and-chat.md) | Provider, secrets, context, streaming, budget và direct agent loop | Kế hoạch |
| G04 | [Tools và coding MVP](development/phase-01/g04-tools-and-coding-mvp.md) | Policy/approval/sandbox, tool execution, reconciliation và acceptance | Kế hoạch |
| sau G04 | [Benchmark OpenRouter](development/phase-01/post-g04-benchmark-openrouter.md) | Benchmark kỹ thuật so sánh với OpenCode/Codex CLI/Claude Code | Kế hoạch |

## Hợp đồng và quyết định G00

| Nhóm | File | Nội dung |
|---|---|---|
| ADR | [ADR-001..014](adr/) | Authority/dependency, lifecycle, state/event, durability, artifact, workspace, tool side effect, stream, IPC, Windows sandbox, bootstrap, schema, verification, technology baseline |
| Kiến trúc | [authority-boundaries.md](architecture/authority-boundaries.md) | Ownership matrix và luồng quyền hạn đã chốt |
| Kiến trúc | [lifecycle-contracts.md](architecture/lifecycle-contracts.md) | Transition table session/turn/task/agent/tool attempt, event catalog |
| Kiến trúc | [protocol-v1.md](architecture/protocol-v1.md) | DTO, envelope, version, error, idempotency, IPC v1 |
| Kiến trúc | [invariant-traceability.md](architecture/invariant-traceability.md) | 100 invariants → owner/phase/case/evidence/status |
| Kiến trúc | [storage.md](architecture/storage.md) | G02: schema/migration/pragma, writer queue, repository, backup |
| Kiến trúc | [session-runtime.md](architecture/session-runtime.md) | G02: session lifecycle, idempotency, event, snapshot |
| Kiến trúc | [recovery.md](architecture/recovery.md) | G02: startup recovery, artifact reconciliation, backup/restore |
| Vận hành | [mvp-acceptance.md](operations/mvp-acceptance.md) | UC-01..UC-12, fixture, máy chuẩn, ngưỡng quality/cost/latency |
| Vận hành | [g00-delivery-report.md](development/phase-01/g00-delivery-report.md) | Báo cáo G00-01..G00-10, review G01–G04, issue/PR split, bàn giao G01 |
| Hợp đồng | [docs/contracts/](contracts/) | identifiers, commands, events, errors, idempotency, state-machines, ipc-v1 |
| Schema | [schemas/](../schemas/README.md) | 4 JSON Schema v1 + contract test G00-03 T01–T06 |
| Deliverables | [g00/](development/phase-01/g00/README.md) | M1 scope/use-cases/scenarios, reference environment, authority matrix, báo cáo spike, test report, final verdict |
| Evidence | [evidence/g00/](../evidence/g00/README.md) | Index bằng chứng G00 (contract/windows/storage/ipc/recording) |

## Spike G00 (evidence chạy thật)

| Spike | Nội dung | Kết quả | Báo cáo |
|---|---|---|---|
| SP-01 | Windows sandbox: canonical path, ACL, AppContainer | 6/6 pass | [SP-01](architecture/spikes/SP-01-windows-sandbox.md) |
| SP-02 | Process tree, job object, cleanup | 5/5 pass | [SP-02](architecture/spikes/SP-02-process-tree.md) |
| SP-03 | SQLite durability, crash/reopen, idempotency | 7/7 pass | [SP-03](architecture/spikes/SP-03-sqlite-durability.md) |
| SP-04 | Artifact atomic write, orphan reconciliation | 7/7 pass | [SP-04](architecture/spikes/SP-04-artifact-atomic-write.md) |
| SP-05 | Python IPC, version/timeout/crash/env isolation | 9/9 pass | [SP-05](architecture/spikes/SP-05-python-ipc.md) |
| SP-06 | Provider live (OpenRouter) streaming/tool/reasoning/error | 7/7 pass | [SP-06](architecture/spikes/SP-06-provider.md) |
| SP-07 | Recording hardware matrix (NVENC/audio/WGC) | Matrix; capture deferred | [SP-07](architecture/spikes/SP-07-recording.md) |

Mã spike và evidence JSON: [`spikes/`](../spikes/). Fixture dùng cho acceptance: [`fixtures/`](../fixtures/).

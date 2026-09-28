# WindAgent — tài liệu

Tài liệu kiến trúc WindAgent sau khi cây thư mục được chuyển lại theo 6 vùng
(`apps/ core/ runtime/ agent/ services/ infrastructure/ integrations/ features/`).

## Bắt đầu ở đâu

| Bạn muốn | Đọc |
|---|---|
| Hiểu repo nói chung | [../README.md](../README.md) |
| Bản đồ + ownership + gate | [../ARCHITECTURE.md](../ARCHITECTURE.md) |
| Cây thư mục chi tiết | [../cây_thư_mục.md](../cây_thư_mục.md) |
| Sửa code, cần biết đọc file nào | [architecture/ai-navigation.md](architecture/ai-navigation.md) |
| Vì sao thiết kế thế này | [adr/](adr/) |
| Hình dạng dữ liệu trên wire | [contracts/](contracts/) |
| Cài/chạy/vận hành | [operations/](operations/) |
| Tình trạng thật của từng capability | [../SUPPORT_MATRIX.md](../SUPPORT_MATRIX.md) |

## Chủ đề

| # | File | Nội dung |
|---|------|----------|
| — | [desktop-ui-plan.md](desktop-ui-plan.md) | Kế hoạch xây giao diện desktop: 5 trang, command mới, gate P04 |
| — | [agent-optimization-plan.md](agent-optimization-plan.md) | Kế hoạch tối ưu agent bản v2: liveness trước năng lực, dựa trên dữ liệu Terminal-Bench 2.1 |
| 01 | [01-authority-boundary.md](01-authority-boundary.md) | Ranh giới quyền hạn Rust/UI/worker, tiến trình nào giữ quyền gì |
| 02 | [02-turn-execution.md](02-turn-execution.md) | Luồng một lượt hội thoại (turn) end-to-end |
| 03 | [03-agent-and-task-model.md](03-agent-and-task-model.md) | Mô hình đa agent, state machine của turn/task/agent |
| 04 | [04-storage-model.md](04-storage-model.md) | SQLite, migration 0001–0010, nhóm bảng và writer |
| 05 | [05-event-model.md](05-event-model.md) | Danh mục event, durable vs transient |
| 06 | [06-context-architecture.md](06-context-architecture.md) | Thứ tự ưu tiên context, token budget, pack |
| 07 | [07-model-gateway.md](07-model-gateway.md) | Model gateway, stream commitment, catalog |
| 08 | [08-tool-execution.md](08-tool-execution.md) | Pipeline thực thi tool call |
| 09 | [09-workspace-authority.md](09-workspace-authority.md) | Canonical root, protected path, resource lease |
| 10 | [10-recovery-model.md](10-recovery-model.md) | Startup recovery, artifact reconciliation, backup/restore |
| 11 | [11-recording-architecture.md](11-recording-architecture.md) | Kiến trúc ghi hình |
| 12 | [12-security-boundaries.md](12-security-boundaries.md) | Ranh giới bảo mật với provider, plugin, MCP |
| 13 | [13-dependency-model.md](13-dependency-model.md) | Hướng phụ thuộc crate và phụ thuộc bị cấm |
| 14 | [14-production-invariants.md](14-production-invariants.md) | 100 bất biến của hệ thống và file thực thi |

## Kiến trúc

Nguồn chuẩn cho ranh giới sản phẩm: [architecture/desktop-runtime.md](architecture/desktop-runtime.md).

| File | Nội dung |
|---|---|
| [architecture/authority-boundaries.md](architecture/authority-boundaries.md) | Ma trận ownership và luồng quyền hạn |
| [architecture/desktop-renderers.md](architecture/desktop-renderers.md) | **Renderer nào thật sự ship** — `apps/desktop-app` (Tauri/React); `apps/desktop/src/features/` là struct không có producer |
| [architecture/mission-contract.md](architecture/mission-contract.md) | Mission — đơn vị công việc người dùng thấy |
| [architecture/capability-api.md](architecture/capability-api.md) | API capability dùng chung |
| [architecture/execution-broker.md](architecture/execution-broker.md) | Broker/audit cho mọi side effect |
| [architecture/computer-use.md](architecture/computer-use.md) | Computer use — desktop/browser |
| [architecture/router-contract.md](architecture/router-contract.md) | Hợp đồng router service (ADR-017) |
| [architecture/security-boundary.md](architecture/security-boundary.md) | Trust zone, approval, grant |
| [architecture/beta-trust-boundaries.md](architecture/beta-trust-boundaries.md) | Beta zone và promotion authority |
| [architecture/lifecycle-contracts.md](architecture/lifecycle-contracts.md) | Bảng transition của session/turn/task/agent/tool |
| [architecture/protocol-v1.md](architecture/protocol-v1.md) | DTO, envelope, version, error, idempotency, IPC v1 |
| [architecture/session-runtime.md](architecture/session-runtime.md) | Session lifecycle, idempotency, snapshot |
| [architecture/storage.md](architecture/storage.md) | Schema, migration, pragma, writer queue, backup |
| [architecture/recovery.md](architecture/recovery.md) | Startup recovery, orphan reconciliation |
| [architecture/recording.md](architecture/recording.md) | Recording pipeline |
| [architecture/shim-registry.md](architecture/shim-registry.md) | Registry shim/compatibility |
| [architecture/invariant-traceability.md](architecture/invariant-traceability.md) | Invariant → owner → evidence |
| [architecture/ai-navigation.md](architecture/ai-navigation.md) | **Contract điều hướng cho AI** (được gate kiểm tra) |
| [architecture/spikes/](architecture/spikes/) | Báo cáo SP-01 … SP-07 |
| `architecture/capability-catalog.json` | Catalog sinh từ `CAPABILITY.toml` (20 capability) |

## Quyết định kiến trúc (ADR)

[adr/](adr/) — ADR-001 … ADR-021. Tóm tắt:

| ADR | Quyết định |
|---|---|
| 001 | Authority boundary + hướng phụ thuộc |
| 002 | Lifecycle session/turn/task/agent |
| 003 | State, event, idempotency |
| 004 | SQLite durability + writer |
| 005 | Filesystem artifact |
| 006 | Workspace identity |
| 007 | Tool execution + side effect |
| 008 | Stream commitment + budget |
| 009 | Rust ↔ Python protocol |
| 010 | Windows process + sandbox |
| 011 | Bootstrap + deployment |
| 012 | Schema + migration lifecycle |
| 013 | Verification + controller ownership |
| 014 | Technology + capability baseline |
| 015 | Provider reliability routing |
| 016 | Model cost / access policy |
| 017 | Router thành service độc lập |
| 018 | Baseline target v1 (chương trình đã hoàn tất) |
| 019 | Production release + installer |
| 020 | Desktop shell Tauri |
| 021 | Desktop renderer React + TypeScript + Vite (sửa §2.1/§3/§4 của ADR-020) |

## Hợp đồng

[contracts/](contracts/): [cli](contracts/cli.md) ·
[commands](contracts/commands.md) · [errors](contracts/errors.md) ·
[events](contracts/events.md) · [idempotency](contracts/idempotency.md) ·
[identifiers](contracts/identifiers.md) · [ipc-v1](contracts/ipc-v1.md) ·
[state-machines](contracts/state-machines.md)

Schema máy đọc: [../schemas/](../schemas/README.md) — nguồn chuẩn là Rust,
`cargo run -p wind-cli -- schema check` chặn drift.

## Vận hành

[operations/](operations/): [development-setup](operations/development-setup.md) ·
[installation](operations/installation.md) · [mvp-acceptance](operations/mvp-acceptance.md) ·
[router-configuration](operations/router_configuration.md) ·
[router-migration-and-rollback](operations/router_migration_and_rollback.md) ·
[router-live-smoke](operations/router_live_smoke.md)

## Spike (evidence chạy thật)

| Spike | Nội dung | Báo cáo |
|---|---|---|
| SP-01 | Windows sandbox: canonical path, ACL, AppContainer | [SP-01](architecture/spikes/SP-01-windows-sandbox.md) |
| SP-02 | Process tree, job object, cleanup | [SP-02](architecture/spikes/SP-02-process-tree.md) |
| SP-03 | SQLite durability, crash/reopen, idempotency | [SP-03](architecture/spikes/SP-03-sqlite-durability.md) |
| SP-04 | Artifact atomic write, orphan reconciliation | [SP-04](architecture/spikes/SP-04-artifact-atomic-write.md) |
| SP-05 | Python IPC, version/timeout/crash/env isolation | [SP-05](architecture/spikes/SP-05-python-ipc.md) |
| SP-06 | Provider live streaming/tool/reasoning/error | [SP-06](architecture/spikes/SP-06-provider.md) |
| SP-07 | Recording hardware matrix | [SP-07](architecture/spikes/SP-07-recording.md) |

Mã spike: [`../spikes/`](../spikes/) — workspace Cargo riêng, không thuộc
workspace chính. Fixture cho acceptance: [`../fixtures/`](../fixtures/).

## Audit

[audit/](audit/) — quy trình soi một capability tree, dùng được cho cả 20
capability chứ không riêng `features`.

| File | Nội dung |
|---|---|
| [audit/README.md](audit/README.md) | Sáu bước, cách gọi ở Claude Code / Codex / WindAgent |
| [audit/checklist.md](audit/checklist.md) | 9 mục soi, dạng câu hỏi kèm cách lấy bằng chứng |
| [audit/correction-log.md](audit/correction-log.md) | Kỷ luật rút lại tuyên bố sai, kèm sáu lần rút lại thật |
| [audit/report-template.html](audit/report-template.html) | Mẫu báo cáo; mọi số đến từ một khối JSON duy nhất |
| [audit/inventory.py](audit/inventory.py) | Script suy ra số liệu: crate, LOC, test, state machine |

Báo cáo audit đặt theo thư mục ngày: `audit/YYYY-MM-DD/`.

| Đợt | Nội dung |
|---|---|
| [2026-09-26](audit/2026-09-26/) | Sáu báo cáo HTML: core-agent, runtime-services, infrastructure-data, agent-subsystems, apps-integrations-features, quality-docs-roadmap |
| [2026-09-26 — features](audit/2026-09-26/07-features-audit-and-toolkit.md) | Audit sâu `features`, bảy hạng mục đã sửa, và việc dựng bộ quy trình audit |

## Lịch sử chương trình đã xong

Các chương trình G00–G13, WA00–WA10 và chuỗi refactor P00–P19 đã kết thúc. Tài
liệu kế hoạch và ledger của chúng đã bị xoá khỏi repo; lịch sử đầy đủ còn trong
git history. Nguồn chuẩn còn lại: [../ARCHITECTURE.md](../ARCHITECTURE.md) cho
bản đồ, [../SUPPORT_MATRIX.md](../SUPPORT_MATRIX.md) cho phần đã nghiệm thu,
[../Plan_v1.md](../Plan_v1.md) cho lộ trình sản phẩm.

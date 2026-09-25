# Identifiers v1

Trạng thái: chốt ở G00-03. Nguồn ngữ nghĩa đầy đủ: [protocol-v1](../architecture/protocol-v1.md) §2; ví dụ ID trong [schemas](../../schemas/README.md). Prefix/độ dài ID do `core/kernel/wind-kernel/src/identity.rs` khai báo (`ID_SPECS`).

## 1. Canonical ID types

| ID | Owner | Prefix gợi ý | Ghi chú |
|---|---|---|---|
| `PrincipalId` | workspace resolver | `prn_` | Người/hệ thống sở hữu request |
| `WorkspaceId` | workspace resolver | `wsp_` | Đăng ký workspace |
| `RepositoryId` | workspace resolver | `repo_` | Repository trong workspace |
| `SessionId` | session runtime | `ses_` | Durable execution boundary |
| `TurnId` | session runtime | `trn_` | Ranh giới conversational atomic |
| `TaskId` | task runtime | `tsk_` | Đơn vị công việc schedulable |
| `TaskAttemptId` | task runtime | `tatt_` | Một lần claim/attempt của task (protocol-v1: `AttemptId` scoped task) |
| `AgentId` | agent runtime/orchestrator | `agt_` | Actor, không phải persistence authority |
| `AgentRunId` | agent runtime | `arun_` | Một lần chạy agent trong turn (protocol-v1: `RunId` scoped agent) |
| `CommandId` | command runtime | `cmd_` | Một command đã gửi |
| `EventId` | event runtime | `evt_` | Một durable/transient event |
| `ArtifactId` | artifact store | `art_` | Metadata trỏ file đã finalize |
| `SnapshotId` | session runtime | `snp_` | Snapshot dẫn xuất; không bao giờ là authority |
| `OperationId` | tool runtime | `op_` | Operation gắn approval/tool call |
| `ToolCallId` | tool runtime | `tl_` | Canonical call do Rust tạo |
| `CorrelationId` | runtime | `corr_` | Giá trị xuyên chuỗi xử lý (không phải entity ID) |
| `RequestId` | IPC | `req-` | JSON-RPC id, chỉ trong phạm vi worker generation |

## 2. Quy tắc bất biến

1. ID là **opaque**: không suy ra quyền, workspace hay role từ định dạng/prefix.
2. ID do model, client hoặc Python gửi **không** là authority ID; Rust tạo/canonicalize ID trước khi dùng.
3. Định dạng gợi ý UUIDv7 hoặc `<prefix>_<ULID>` (sắp theo thời gian); đổi định dạng không được đổi ngữ nghĩa.
4. `CorrelationId` xuyên suốt command → event → model/tool attempt; `causation_id` trỏ về command/event gây ra.
5. `ToolCallId` không bao giờ lấy từ provider; ID provider gửi chỉ là metadata.
6. ID terminal không tái sử dụng; session fork nhận ID mới + lineage.

# Invariant Traceability — 100 invariants (G00)

Trạng thái: lập ở G00 (G00-08). Mỗi invariant có owner, giai đoạn, loại kiểm chứng, case ID đề xuất, nơi lưu evidence và trạng thái. **Không đánh dấu đạt nếu chưa có evidence thật.**

Nguồn: [100 invariants](../14-production-invariants.md), các [spike G00](spikes/). Bảng `owned_tables`/`owned_state_machines` hiện hành: `capability-catalog.json`.

## 1. Trạng thái

| Nhãn | Nghĩa |
|---|---|
| `evidence` | Đã có evidence thật từ spike G00 (cột Evidence ghi rõ SP và case). |
| `planned` | Đã gán owner/giai đoạn/case nhưng chưa có evidence; kiểm chứng ở giai đoạn tương ứng. |
| `review-required` | Cần thiết kế case/policy trước khi kiểm chứng (chưa đủ đặc tả tại G00). |

## 2. Tổng hợp

| Trạng thái | Số lượng |
|---|---:|
| evidence | 31 |
| planned | 65 |
| review-required | 4 |
| **Tổng** | **100** |

| Nhóm giai đoạn | ID | Ghi chú |
|---|---|---|
| G00 | 1, 2 | Authority/advisory; phần còn lại kiểm ở phase sau |
| G02 | 3, 7–9, 30–41, 99 | Session/storage/event/recovery |
| G03 | 20–29, 5, 6 | Gateway/credential/stream; task/agent model bổ sung |
| G04 | 10–19, 49–64, 72–93 | Authority/policy/tool/verification/side effect |
| G05 | 2, 41–48, 94–98, 100 | Python IPC/advisory/fallback |
| G01 | 65, 66, 86–90 | Config/log/redaction/dependency/canonical path |
| G09/G11/G12 | 67–71, 84, 85 | MCP/plugin/browser/desktop/recording |

## 3. Bảng traceability

| ID | Nội dung chính | Owner | Phase | Loại kiểm chứng | Case ID đề xuất | Evidence dự kiến | Trạng thái |
|---|---|---|---|---|---|---|---|
| 1 | Rust Core là execution authority duy nhất | wind-app + mọi runtime | G00→G04 | Component/integration + security | INV-001-single-execution-authority | docs/architecture/authority-boundaries.md; tests/rust/security/ | planned |
| 2 | Python Intelligence chỉ advisory | wind-agent-runtime + wind-ipc | G05 | Component/integration | INV-002-python-advisory-only | tests/ipc/; docs/architecture/spikes/SP-05-python-ipc.md | planned |
| 3 | Session là durable execution boundary | wind-session-runtime + wind-storage | G02 | Component/integration + recovery | INV-003-session-durable-boundary | runtime/wind-runtime/tests/durable_runtime.rs (scenario 01, restart); apps/cli/tests/crash_recovery.rs; evidence/g02/run.json | evidence |
| 4 | Turn là ranh giới conversational atomic | wind-session-runtime | G02 | Unit/contract | INV-004-turn-atomic-boundary | agent/session/wind-session/src/domain/state.rs (tests); infrastructure/platform/wind-platform/tests/migrations.rs (một non-terminal turn/session); execution đầy đủ ở G03 | evidence |
| 5 | Task là đơn vị công việc schedulable | wind-task-runtime | G02→G07 | Unit/contract | INV-005-task-schedulable-unit | tests/rust/unit/ | planned |
| 6 | Agent là actor, không phải persistence authority | wind-agent-runtime + wind-storage | G02→G07 | Component/integration | INV-006-agent-not-persistence-authority | tests/rust/component/ | planned |
| 7 | Mỗi agent thuộc đúng một session | wind-orchestrator + wind-storage | G02→G07 | Unit/contract | INV-007-agent-single-session | tests/rust/unit/ | planned |
| 8 | Mỗi agent run có workspace authority immutable | wind-workspace + wind-agent-runtime | G02→G04 | Component/integration | INV-008-immutable-workspace-authority | tests/rust/security/; docs/architecture/spikes/SP-01-windows-sandbox.md | planned |
| 9 | Workspace authority resolve đúng một lần | wind-workspace | G02→G04 | Unit/contract | INV-009-resolve-once | runtime/workspace/wind-workspace/src/lib.rs (canonical root + principal scope tests); runtime/wind-runtime/tests/durable_runtime.rs | evidence |
| 10 | Request body không override workspace authority | wind-workspace + wind-session-runtime | G04 | Security/integration | INV-010-request-body-no-override | tests/rust/security/; docs/operations/evidence/UC-05/ | planned |
| 11 | Query params không override authority | wind-workspace | G04 | Security/integration | INV-011-query-no-override | tests/rust/security/ | planned |
| 12 | Headers không override authority | wind-workspace | G04 | Security/integration | INV-012-header-no-override | tests/rust/security/ | planned |
| 13 | Python không override workspace authority | wind-ipc + wind-workspace | G04/G05 | Security/integration | INV-013-python-no-override | tests/security/; docs/operations/evidence/UC-05/ | planned |
| 14 | Mọi tool call mutating qua Policy Engine | wind-tool-runtime + wind-policy | G04 | Component/integration | INV-014-policy-pipeline | tests/rust/security/; docs/operations/evidence/UC-04/ | planned |
| 15 | Policy Engine không thực thi tool | wind-policy | G04 | Unit/contract | INV-015-policy-no-execution | tests/rust/unit/ | planned |
| 16 | Approval Engine không thực thi tool | wind-approval | G04 | Unit/contract | INV-016-approval-no-execution | tests/rust/unit/; docs/operations/evidence/UC-04/ | planned |
| 17 | Sandbox không quyết định authorization | wind-sandbox + wind-policy | G04 | Component/integration | INV-017-sandbox-not-authorizer | tests/rust/security/ | planned |
| 18 | Executor chỉ chạy operation đã authorize | wind-tool-runtime | G04 | Security/integration | INV-018-executor-pre-authorized-only | tests/rust/security/; docs/operations/evidence/UC-05/ | planned |
| 19 | Python không thực thi tool trực tiếp | wind-ipc + wind-tool-runtime | G04/G05 | Security/integration | INV-019-python-no-tool-exec | tests/security/ | planned |
| 20 | Python không sở hữu provider credentials | wind-ipc + wind-secrets | G05 | Security/integration | INV-020-python-no-credentials | docs/architecture/spikes/SP-05-python-ipc.md (IPC-08); spikes/SP-05-ipc/evidence/run.json | evidence |
| 21 | Agent Runtime không sở hữu credentials | wind-agent-runtime + wind-model-gateway | G03 | Security/integration | INV-021-agent-no-credentials | tests/security/ | planned |
| 22 | Provider secrets chỉ ở Gateway/Secret Store | wind-secrets + wind-model-gateway | G03 | Security/integration | INV-022-secrets-behind-gateway | docs/architecture/spikes/SP-05-python-ipc.md (IPC-08/09) + docs/architecture/spikes/SP-06-provider.md | evidence |
| 23 | Agent Runtime không gọi provider SDK trực tiếp | wind-agent-runtime | G03 | Dependency/contract | INV-023-no-direct-sdk | tests/rust/contracts/; scripts/dependency-check | planned |
| 24 | Python không gọi provider thay runtime | wind-ipc + wind-model-gateway | G05 | Security/integration | INV-024-python-no-provider-call | tests/ipc/; docs/architecture/spikes/SP-05-python-ipc.md (IPC-09) | planned |
| 25 | Model Gateway không thực thi tool | wind-model-gateway | G03 | Unit/contract | INV-025-gateway-no-tools | tests/rust/unit/ | planned |
| 26 | Provider-specific fields được schema validate | wind-model-gateway + wind-providers | G03 | Unit/contract | INV-026-provider-field-schema | tests/rust/providers/ | planned |
| 27 | Passthrough provider field tùy ý bị cấm mặc định | wind-model-gateway | G03 | Unit/contract | INV-027-no-arbitrary-passthrough | tests/rust/contracts/ | planned |
| 28 | Fallback chỉ trước visible stream commitment | wind-model-gateway | G03 | Component/integration | INV-028-fallback-before-commit | tests/rust/providers/; docs/operations/evidence/UC-08/ | planned |
| 29 | Không stitch provider stream sau token đầu | wind-model-gateway | G03 | Component/integration | INV-029-no-stream-stitching | tests/rust/providers/; docs/architecture/spikes/SP-06-provider.md (C6) | planned |
| 30 | SQLite authoritative cho structured state | wind-storage | G02 | Component/integration | INV-030-sqlite-authoritative | docs/architecture/spikes/SP-03-sqlite-durability.md (T1–T6); spikes/SP-03-sqlite/evidence/run.json | evidence |
| 31 | Filesystem authoritative cho binary payload lớn | wind-artifacts + wind-storage | G02 | Component/integration | INV-031-filesystem-authoritative | docs/architecture/spikes/SP-04-artifact-atomic-write.md (T1/T4); spikes/SP-04-artifact/evidence/run.json | evidence |
| 32 | SQLite lưu path/hash/metadata artifact | wind-artifacts | G02 | Component/integration | INV-032-artifact-metadata | docs/architecture/spikes/SP-04-artifact-atomic-write.md (T1/T6) | evidence |
| 33 | WAL mode bật | wind-storage | G02 | Component/integration | INV-033-wal-enabled | docs/architecture/spikes/SP-03-sqlite-durability.md (cấu hình; T1–T6) | evidence |
| 34 | Foreign key enforcement bật | wind-storage | G02 | Component/integration | INV-034-fk-enabled | docs/architecture/spikes/SP-03-sqlite-durability.md | evidence |
| 35 | Durable writes transactional | wind-storage + wind-command-runtime | G02 | Recovery/chaos | INV-035-transactional-writes | docs/architecture/spikes/SP-03-sqlite-durability.md (T1–T3); infrastructure/platform/wind-platform/tests/transactions.rs; apps/cli/tests/crash_recovery.rs (A1–A4) | evidence |
| 36 | Artifact ghi bằng atomic rename | wind-artifacts | G02 | Recovery/chaos | INV-036-atomic-rename | docs/architecture/spikes/SP-04-artifact-atomic-write.md (T1–T4) | evidence |
| 37 | Mọi durable mutation hỗ trợ idempotency | wind-command-runtime + wind-storage | G02 | Component/integration | INV-037-idempotency | docs/architecture/spikes/SP-03-sqlite-durability.md (T4); runtime/wind-runtime/tests/durable_runtime.rs; apps/cli/tests/crash_recovery.rs (A4 retry) | evidence |
| 38 | Events append-only | wind-event-runtime | G02 | Unit/contract | INV-038-events-append-only | docs/architecture/spikes/SP-03-sqlite-durability.md (T3/T6); infrastructure/adapters/wind-adapters/tests/event_sequence.rs | evidence |
| 39 | Event sequence đơn điệu theo session | wind-event-runtime | G02 | Component/integration | INV-039-sequence-monotonic | docs/architecture/spikes/SP-03-sqlite-durability.md (T6); infrastructure/adapters/wind-adapters/tests/event_sequence.rs (monotonic + parallel) | evidence |
| 40 | Snapshots là derived state | wind-storage + wind-session-runtime | G02 | Recovery/chaos | INV-040-snapshot-derived | runtime/wind-runtime/tests/durable_runtime.rs (snapshot corruption rebuild); docs/architecture/session-runtime.md | evidence |
| 41 | Recovery tái dựng state không cần Python memory | wind-app + wind-storage | G02/G05 | Recovery/chaos | INV-041-recovery-without-python | runtime/wind-runtime/tests/durable_runtime.rs (recovery hold); apps/cli/tests/crash_recovery.rs; evidence/g02/run.json | evidence |
| 42 | Python worker failure không phá session state | wind-ipc + wind-session-runtime | G05 | Recovery/chaos | INV-042-worker-failure-state-safe | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06/07); spikes/SP-05-ipc/evidence/run.json | evidence |
| 43 | Python worker failure không corrupt tool execution | wind-ipc + wind-tool-runtime | G05 | Recovery/chaos | INV-043-worker-failure-tools-safe | tests/ipc/ | planned |
| 44 | Python workers restart độc lập | wind-ipc | G05 | Component/integration | INV-044-worker-restart | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06/07) | evidence |
| 45 | Python outputs được validate trước khi dùng | wind-agent-runtime + wind-ipc | G05 | Unit/contract | INV-045-validate-python-output | tests/ipc/ | planned |
| 46 | Plan Python non-authoritative tới khi Rust accept | wind-agent-runtime | G05 | Component/integration | INV-046-plan-non-authoritative | tests/ipc/ | planned |
| 47 | Model recommendation Python non-authoritative | wind-model-gateway | G05/G08 | Unit/contract | INV-047-recommendation-advisory | tests/rust/providers/ | planned |
| 48 | Memory candidate Python non-authoritative | wind-memory-core | G06 | Unit/contract | INV-048-memory-candidate-advisory | tests/rust/component/ | planned |
| 49 | Child agent quyền không vượt parent delegated | wind-orchestrator | G07 | Security/integration | INV-049-child-authority-subset | tests/rust/orchestration/ | planned |
| 50 | Child budget không vượt delegated budget | wind-orchestrator | G07 | Unit/contract | INV-050-child-budget-subset | tests/rust/orchestration/ | planned |
| 51 | Recursive delegation có max depth rõ | wind-orchestrator | G07 | Unit/contract | INV-051-delegation-max-depth | tests/rust/orchestration/ | planned |
| 52 | Agent concurrency có giới hạn rõ | wind-orchestrator | G07 | Component/integration | INV-052-agent-concurrency-limit | tests/rust/concurrency/ | planned |
| 53 | Tool concurrency có giới hạn rõ | wind-tool-runtime | G04 | Component/integration | INV-053-tool-concurrency-limit | tests/rust/concurrency/ | planned |
| 54 | Model concurrency có giới hạn rõ | wind-model-gateway | G03 | Component/integration | INV-054-model-concurrency-limit | tests/rust/concurrency/ | planned |
| 55 | Python intelligence concurrency có giới hạn | wind-ipc | G05 | Component/integration | INV-055-ipc-concurrency-limit | tests/ipc/ | planned |
| 56 | Parallel coding agents dùng workspace isolation | wind-workspace | G07 | Security/integration | INV-056-workspace-isolation | tests/rust/orchestration/ | planned |
| 57 | Git worktrees mặc định cho parallel mutating agents | wind-workspace | G07 | Component/integration | INV-057-worktree-default | tests/rust/orchestration/ | planned |
| 58 | Task không COMPLETED trước verification pass | wind-agent-runtime + wind-task-runtime | G04 | E2E/acceptance | INV-058-no-complete-without-pass | docs/operations/evidence/UC-11/ | planned |
| 59 | Verification fail → repair/replan/escalation/failure | wind-agent-runtime | G04 | Component/integration | INV-059-verification-fail-paths | tests/rust/recovery/; docs/operations/evidence/UC-11/ | planned |
| 60 | External side effects được audit | wind-tool-runtime + wind-observability | G04 | Component/integration | INV-060-side-effect-audit | tests/rust/security/ | planned |
| 61 | Tool call IDs unique | wind-tool-runtime | G04 | Unit/contract | INV-061-tool-call-id-unique | tests/rust/unit/ | planned |
| 62 | Mỗi ToolResult tham chiếu đúng một ToolCall | wind-tool-runtime + wind-storage | G04 | Unit/contract | INV-062-result-references-call | tests/rust/unit/ | planned |
| 63 | Mỗi approval tham chiếu operation cụ thể | wind-approval | G04 | Unit/contract | INV-063-approval-operation-bound | tests/rust/security/; docs/operations/evidence/UC-04/ | planned |
| 64 | Approval scope không tự mở rộng | wind-approval | G04 | Security/integration | INV-064-approval-scope-fixed | tests/rust/security/ | planned |
| 65 | Secrets không vào standard event payload | wind-observability + wind-event-runtime | G01/G03 | Unit/contract | INV-065-no-secrets-in-events | tests/rust/security/redaction | review-required |
| 66 | Logs redact credentials tự động | wind-observability | G01 | Unit/contract | INV-066-log-redaction | tests/rust/security/redaction | review-required |
| 67 | MCP tools qua cùng policy pipeline | wind-mcp + wind-policy | G09 | Security/integration | INV-067-mcp-policy-pipeline | tests/rust/security/ | planned |
| 68 | Plugin tools qua cùng policy pipeline | wind-plugin-runtime + wind-policy | G09 | Security/integration | INV-068-plugin-policy-pipeline | tests/rust/security/ | planned |
| 69 | Browser actions cùng authority model như tools | wind-browser-runtime + wind-policy | G11 | Security/integration | INV-069-browser-authority | tests/rust/browser/ | planned |
| 70 | Desktop actions theo UI-action policy rõ | wind-desktop-runtime + wind-policy | G11 | Security/integration | INV-070-desktop-ui-policy | tests/rust/desktop/ | review-required |
| 71 | Recording không bypass desktop automation policy | wind-recording + wind-policy | G12 | Security/integration | INV-071-recording-policy-bypass | tests/rust/recording/ | review-required |
| 72 | Cancellation propagate parent→child trừ detached | wind-agent-runtime + wind-tool-runtime | G04 | Recovery/chaos | INV-072-cancel-propagation | docs/architecture/spikes/SP-02-process-tree.md (T1/T3); spikes/SP-02-process-tree/evidence/run.json | evidence |
| 73 | Parent completion chờ child resolution policy | wind-orchestrator | G07 | Unit/contract | INV-073-parent-waits-children | tests/rust/orchestration/ | planned |
| 74 | Detached agents vẫn durable và observable | wind-orchestrator + wind-storage | G07 | Component/integration | INV-074-detached-durable | tests/rust/orchestration/ | planned |
| 75 | Lease ownership dùng fencing tokens | wind-orchestrator + wind-storage | G07 | Concurrency/recovery | INV-075-lease-fencing | tests/rust/concurrency/ | planned |
| 76 | Expired local leases recover an toàn | wind-orchestrator + wind-storage | G07 | Recovery/chaos | INV-076-expired-lease-recovery | tests/rust/recovery/ | planned |
| 77 | Restart không nhân bản external side effects | wind-tool-runtime + wind-command-runtime | G04/G13 | Recovery/chaos | INV-077-no-duplicate-side-effects | docs/operations/evidence/UC-07/; tests/rust/recovery/ | planned |
| 78 | Tool side effects có idempotency metadata khi có thể | wind-tool-runtime | G04 | Unit/contract | INV-078-side-effect-idempotency-meta | tests/rust/unit/ | planned |
| 79 | Context compaction không mutate authoritative state | wind-context-core | G06 | Unit/contract | INV-079-compaction-read-only | tests/rust/component/ | planned |
| 80 | Memory không cấp permission | wind-memory-core + wind-policy | G06 | Security/integration | INV-080-memory-no-permission | tests/rust/security/ | planned |
| 81 | Model output không cấp permission | wind-agent-runtime | G04 | Security/integration | INV-081-model-no-permission | tests/rust/security/ | planned |
| 82 | Python output không cấp permission | wind-ipc + wind-policy | G05 | Security/integration | INV-082-python-no-permission | tests/ipc/; docs/architecture/spikes/SP-05-python-ipc.md | planned |
| 83 | Skills không cấp permission | wind-skill-runtime | G09 | Security/integration | INV-083-skills-no-permission | tests/rust/security/ | planned |
| 84 | Plugins không mở rộng authority thiếu cấu hình rõ | wind-plugin-runtime | G09 | Security/integration | INV-084-plugin-authority-explicit | tests/rust/security/ | planned |
| 85 | Hooks không bypass Policy Engine | wind-hook-runtime + wind-policy | G09 | Security/integration | INV-085-hooks-no-bypass | tests/rust/security/ | planned |
| 86 | Provider adapters chỉ dịch transport | wind-providers | G03/G08 | Unit/contract | INV-086-adapter-transport-only | tests/rust/providers/ | planned |
| 87 | Canonical request/response types thuộc Wind Agent | wind-contracts + wind-model-gateway | G03 | Unit/contract | INV-087-canonical-types | tests/rust/contracts/; docs/architecture/protocol-v1.md | planned |
| 88 | SQLite implementation không rò vào Domain | wind-domain + wind-storage | G01 | Dependency/contract | INV-088-domain-purity | scripts/dependency-check; tests/rust/contracts/ | planned |
| 89 | Paths canonicalize trước authorization | wind-workspace + wind-tool-runtime | G04 | Security/integration | INV-089-canonical-before-authz | docs/architecture/spikes/SP-01-windows-sandbox.md (T1); spikes/SP-01-sandbox/evidence/run.json | evidence |
| 90 | Symlink traversal checked trước mutation | wind-workspace + wind-sandbox | G04 | Security/integration | INV-090-reparse-check-before-mutation | docs/architecture/spikes/SP-01-windows-sandbox.md (T1) | evidence |
| 91 | Process spawning do Rust kiểm soát | wind-tool-runtime + wind-sandbox | G04 | Security/integration | INV-091-rust-controlled-spawn | docs/architecture/spikes/SP-02-process-tree.md (spawn suspended + assign job) | evidence |
| 92 | Process cleanup bảo đảm khi cancellation | wind-tool-runtime | G04 | Recovery/chaos | INV-092-cleanup-on-cancel | docs/architecture/spikes/SP-02-process-tree.md (T1/T2/T4) | evidence |
| 93 | Child processes không sống sót session cancellation trừ detached | wind-tool-runtime | G04 | Recovery/chaos | INV-093-no-orphan-processes | docs/architecture/spikes/SP-02-process-tree.md (T2/T5) | evidence |
| 94 | Python process lifecycle do Rust sở hữu | wind-ipc | G05 | Component/integration | INV-094-rust-owns-worker-lifecycle | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06/07) | evidence |
| 95 | Python protocol version phải khớp Rust | wind-ipc | G05 | Unit/contract | INV-095-protocol-version-match | docs/architecture/spikes/SP-05-python-ipc.md (IPC-02) | evidence |
| 96 | IPC messages schema validated | wind-ipc | G05 | Unit/contract | INV-096-ipc-schema-validated | docs/architecture/spikes/SP-05-python-ipc.md (IPC-03/05) | evidence |
| 97 | IPC timeouts bounded | wind-ipc | G05 | Recovery/chaos | INV-097-ipc-timeout-bounded | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06) | evidence |
| 98 | Python stdout protocol tách logs | wind-ipc | G05 | Component/integration | INV-098-stdout-vs-logs | docs/architecture/spikes/SP-05-python-ipc.md (IPC-03) | evidence |
| 99 | Recovery events được persist | wind-event-runtime + wind-storage | G02/G13 | Recovery/chaos | INV-099-recovery-events-persisted | runtime/wind-runtime/tests/durable_runtime.rs::g02_recovery_marks_nonterminal_work_and_preserves_state; evidence/g02/run.json | evidence |
| 100 | Rust Core vẫn hoạt động khi Python unavailable | wind-app + wind-agent-runtime | G05/G13 | E2E/acceptance | INV-100-rust-without-python | docs/operations/evidence/UC-12/ | planned |

## 4. Ghi chú

- Cột **Owner** giữ nguyên **từ vựng owner của G00** (`wind-session-runtime`, `wind-storage`, `wind-agent-runtime`, `wind-ipc`, …) như một bản ghi lịch sử; các crate đó đã được dịch lại theo layout hiện tại. Map sang owner đang chạy: `capability-catalog.json` (`capability_of` + `owned_state_machines`). Cột **Evidence dự kiến** đã cập nhật path theo layout hiện tại.
- 31 invariant có `evidence`: 25 từ SP-01..SP-06 (cơ chế nền) và 6 bổ sung ở G02 (3, 4, 9, 40, 41, 99) với test thật trong `runtime/wind-runtime/tests/durable_runtime.rs`, `infrastructure/platform/wind-platform/tests/*`, `apps/cli/tests/crash_recovery.rs` và `evidence/g02/run.json`. Phần còn lại **chưa** được đánh dấu đạt.
- 4 invariant `review-required`: 65, 66 (cần đặc tả redaction pipeline ở G01), 70, 71 (cần policy UI-action/recording trước G11/G12).
- SP-07 deferred: không invariant nào của recording được đánh dấu đạt; coverage G12 sẽ bổ sung.
- Invariant 100 và UC-12 sẽ được kiểm chứng thật ở G04 khi chạy suite không có Python.
- Mọi case mới phải cập nhật hàng tương ứng (case ID, evidence, trạng thái) trước khi giai đoạn đóng.
- Quy ước đặt tên case: `INV-<ID>-<slug>`; evidence lưu theo `docs/operations/evidence/<UC-ID>/` hoặc thư mục test tương ứng.

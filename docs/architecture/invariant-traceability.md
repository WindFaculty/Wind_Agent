# Invariant Traceability — 100 invariants (G00)

Trạng thái: lập ở G00 (G00-08). Mỗi invariant có owner, giai đoạn, loại kiểm chứng, case ID đề xuất, nơi lưu evidence và trạng thái. **Không đánh dấu đạt nếu chưa có evidence thật.**

Nguồn: [100 invariants](../14-production-invariants.md), các [spike G00](spikes/). Bảng `owned_tables`/`owned_state_machines` hiện hành: `capability-catalog.json`.

> ### Đọc cột "Evidence dự kiến" — đừng tin đường dẫn, hãy tin cột "Trạng thái"
>
> Bảng này lập ở G00, khi kế hoạch còn dự kiến cây test Rust hình thành. **Các
> đường dẫn sau đây KHÔNG tồn tại trong repo** (kiểm bằng `ls` — không có):
>
> ```text
> tests/rust/…      (unit/ security/ contracts/ providers/ component/ recovery/ …)
> tests/ipc/
> tests/security/
> scripts/dependency-check
> ```
>
> Mọi ô trong bảng chứa một trong các đường dẫn trên đều được đánh dấu
> **`[CHƯA CÓ]`**. Đó là **kế hoạch vị trí đặt test**, không phải nơi có test.
> Không dùng chúng làm bằng chứng.
>
> Test Rust thật của repo nằm ở: `tests/architecture/` (gate kiến trúc),
> `tests/system/` (system gate, cần `--features system-gates`),
> `tests/contracts/`, `tests/support/`, và thư mục `tests/` riêng của từng crate
> (`agent/wind-agent/tests/`, `services/router/wind-model/tests/`, …).
>
> Quy tắc của repo: **không đánh dấu `evidence` nếu chưa có evidence thật.**
> Một dòng `planned` là lời hứa, không phải kết quả.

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
| 1 | Rust Core là execution authority duy nhất | wind-runtime | G00→G04 | Component/integration + security | INV-001-single-execution-authority | docs/architecture/authority-boundaries.md; [CHƯA CÓ] tests/rust/security/ | planned |
| 2 | Python Intelligence chỉ advisory | wind-runtime + wind-platform | G05 | Component/integration | INV-002-python-advisory-only | [CHƯA CÓ] tests/ipc/; docs/architecture/spikes/SP-05-python-ipc.md | planned |
| 3 | Session là durable execution boundary | wind-session + wind-adapters | G02 | Component/integration + recovery | INV-003-session-durable-boundary | runtime/wind-runtime/tests/durable_runtime.rs (scenario 01, restart); apps/cli/tests/crash_recovery.rs; evidence/g02/run.json | evidence |
| 4 | Turn là ranh giới conversational atomic | wind-session + wind-platform | G02 | Unit/contract | INV-004-turn-atomic-boundary | agent/session/wind-session/src/domain/state.rs (tests); infrastructure/platform/wind-platform/tests/migrations.rs (một non-terminal turn/session); execution đầy đủ ở G03 | evidence |
| 5 | Task là đơn vị công việc schedulable | wind-agent | G02→G07 | Unit/contract | INV-005-task-schedulable-unit | [CHƯA CÓ] tests/rust/unit/ | planned |
| 6 | Agent là actor, không phải persistence authority | wind-agent | G02→G07 | Component/integration | INV-006-agent-not-persistence-authority | [CHƯA CÓ] tests/rust/component/ | planned |
| 7 | Mỗi agent thuộc đúng một session | wind-agent + wind-workspace | G02→G07 | Unit/contract | INV-007-agent-single-session | [CHƯA CÓ] tests/rust/unit/ | planned |
| 8 | Mỗi agent run có workspace authority immutable | wind-agent + wind-workspace | G02→G04 | Component/integration | INV-008-immutable-workspace-authority | [CHƯA CÓ] tests/rust/security/; docs/architecture/spikes/SP-01-windows-sandbox.md | planned |
| 9 | Workspace authority resolve đúng một lần | wind-workspace | G02→G04 | Unit/contract | INV-009-resolve-once | runtime/workspace/wind-workspace/src/lib.rs (canonical root + principal scope tests); runtime/wind-runtime/tests/durable_runtime.rs | evidence |
| 10 | Request body không override workspace authority | wind-workspace | G04 | Security/integration | INV-010-request-body-no-override | [CHƯA CÓ] tests/rust/security/; docs/operations/evidence/UC-05/ | planned |
| 11 | Query params không override authority | wind-workspace | G04 | Security/integration | INV-011-query-no-override | [CHƯA CÓ] tests/rust/security/ | planned |
| 12 | Headers không override authority | wind-workspace | G04 | Security/integration | INV-012-header-no-override | [CHƯA CÓ] tests/rust/security/ | planned |
| 13 | Python không override workspace authority | wind-workspace + wind-platform | G04/G05 | Security/integration | INV-013-python-no-override | [CHƯA CÓ] tests/security/; docs/operations/evidence/UC-05/ | planned |
| 14 | Mọi tool call mutating qua Policy Engine | wind-security | G04 | Component/integration | INV-014-policy-pipeline | [CHƯA CÓ] tests/rust/security/; docs/operations/evidence/UC-04/ | planned |
| 15 | Policy Engine không thực thi tool | wind-security | G04 | Unit/contract | INV-015-policy-no-execution | [CHƯA CÓ] tests/rust/unit/ | planned |
| 16 | Approval Engine không thực thi tool | wind-security | G04 | Unit/contract | INV-016-approval-no-execution | [CHƯA CÓ] tests/rust/unit/; docs/operations/evidence/UC-04/ | planned |
| 17 | Sandbox không quyết định authorization | wind-security | G04 | Component/integration | INV-017-sandbox-not-authorizer | [CHƯA CÓ] tests/rust/security/ | planned |
| 18 | Executor chỉ chạy operation đã authorize | wind-tooling | G04 | Security/integration | INV-018-executor-pre-authorized-only | [CHƯA CÓ] tests/rust/security/; docs/operations/evidence/UC-05/ | planned |
| 19 | Python không thực thi tool trực tiếp | wind-security + wind-adapters | G04/G05 | Security/integration | INV-019-python-no-tool-exec | [CHƯA CÓ] tests/security/ | planned |
| 20 | Python không sở hữu provider credentials | wind-platform + wind-security | G05 | Security/integration | INV-020-python-no-credentials | docs/architecture/spikes/SP-05-python-ipc.md (IPC-08); spikes/SP-05-ipc/evidence/run.json | evidence |
| 21 | Agent Runtime không sở hữu credentials | wind-runtime + wind-model | G03 | Security/integration | INV-021-agent-no-credentials | [CHƯA CÓ] tests/security/ | planned |
| 22 | Provider secrets chỉ ở Gateway/Secret Store | wind-security + wind-model | G03 | Security/integration | INV-022-secrets-behind-gateway | docs/architecture/spikes/SP-05-python-ipc.md (IPC-08/09) + docs/architecture/spikes/SP-06-provider.md | evidence |
| 23 | Agent Runtime không gọi provider SDK trực tiếp | wind-runtime | G03 | Dependency/contract | INV-023-no-direct-sdk | [CHƯA CÓ] tests/rust/contracts/; [CHƯA CÓ] scripts/dependency-check | planned |
| 24 | Python không gọi provider thay runtime | wind-platform + wind-model | G05 | Security/integration | INV-024-python-no-provider-call | [CHƯA CÓ] tests/ipc/; docs/architecture/spikes/SP-05-python-ipc.md (IPC-09) | planned |
| 25 | Model Gateway không thực thi tool | wind-model | G03 | Unit/contract | INV-025-gateway-no-tools | [CHƯA CÓ] tests/rust/unit/ | planned |
| 26 | Provider-specific fields được schema validate | wind-model + wind-adapters | G03 | Unit/contract | INV-026-provider-field-schema | [CHƯA CÓ] tests/rust/providers/ | planned |
| 27 | Passthrough provider field tùy ý bị cấm mặc định | wind-model + wind-adapters | G03 | Unit/contract | INV-027-no-arbitrary-passthrough | [CHƯA CÓ] tests/rust/contracts/ | planned |
| 28 | Fallback chỉ trước visible stream commitment | wind-model + wind-adapters | G03 | Component/integration | INV-028-fallback-before-commit | [CHƯA CÓ] tests/rust/providers/; docs/operations/evidence/UC-08/ | planned |
| 29 | Không stitch provider stream sau token đầu | wind-model + wind-adapters | G03 | Component/integration | INV-029-no-stream-stitching | [CHƯA CÓ] tests/rust/providers/; docs/architecture/spikes/SP-06-provider.md (C6) | planned |
| 30 | SQLite authoritative cho structured state | wind-platform | G02 | Component/integration | INV-030-sqlite-authoritative | docs/architecture/spikes/SP-03-sqlite-durability.md (T1–T6); spikes/SP-03-sqlite/evidence/run.json | evidence |
| 31 | Filesystem authoritative cho binary payload lớn | wind-adapters | G02 | Component/integration | INV-031-filesystem-authoritative | docs/architecture/spikes/SP-04-artifact-atomic-write.md (T1/T4); spikes/SP-04-artifact/evidence/run.json | evidence |
| 32 | SQLite lưu path/hash/metadata artifact | wind-adapters | G02 | Component/integration | INV-032-artifact-metadata | docs/architecture/spikes/SP-04-artifact-atomic-write.md (T1/T6) | evidence |
| 33 | WAL mode bật | wind-platform | G02 | Component/integration | INV-033-wal-enabled | docs/architecture/spikes/SP-03-sqlite-durability.md (cấu hình; T1–T6) | evidence |
| 34 | Foreign key enforcement bật | wind-platform | G02 | Component/integration | INV-034-fk-enabled | docs/architecture/spikes/SP-03-sqlite-durability.md | evidence |
| 35 | Durable writes transactional | wind-platform | G02 | Recovery/chaos | INV-035-transactional-writes | docs/architecture/spikes/SP-03-sqlite-durability.md (T1–T3); infrastructure/platform/wind-platform/tests/transactions.rs; apps/cli/tests/crash_recovery.rs (A1–A4) | evidence |
| 36 | Artifact ghi bằng atomic rename | wind-platform + wind-adapters | G02 | Recovery/chaos | INV-036-atomic-rename | docs/architecture/spikes/SP-04-artifact-atomic-write.md (T1–T4) | evidence |
| 37 | Mọi durable mutation hỗ trợ idempotency | wind-adapters + wind-runtime | G02 | Component/integration | INV-037-idempotency | docs/architecture/spikes/SP-03-sqlite-durability.md (T4); runtime/wind-runtime/tests/durable_runtime.rs; apps/cli/tests/crash_recovery.rs (A4 retry) | evidence |
| 38 | Events append-only | wind-adapters | G02 | Unit/contract | INV-038-events-append-only | docs/architecture/spikes/SP-03-sqlite-durability.md (T3/T6); infrastructure/adapters/wind-adapters/tests/event_sequence.rs | evidence |
| 39 | Event sequence đơn điệu theo session | wind-adapters | G02 | Component/integration | INV-039-sequence-monotonic | docs/architecture/spikes/SP-03-sqlite-durability.md (T6); infrastructure/adapters/wind-adapters/tests/event_sequence.rs (monotonic + parallel) | evidence |
| 40 | Snapshots là derived state | wind-session | G02 | Recovery/chaos | INV-040-snapshot-derived | runtime/wind-runtime/tests/durable_runtime.rs (snapshot corruption rebuild); docs/architecture/session-runtime.md | evidence |
| 41 | Recovery tái dựng state không cần Python memory | wind-session + wind-adapters | G02/G05 | Recovery/chaos | INV-041-recovery-without-python | runtime/wind-runtime/tests/durable_runtime.rs (recovery hold); apps/cli/tests/crash_recovery.rs; evidence/g02/run.json | evidence |
| 42 | Python worker failure không phá session state | wind-platform + wind-adapters | G05 | Recovery/chaos | INV-042-worker-failure-state-safe | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06/07); spikes/SP-05-ipc/evidence/run.json | evidence |
| 43 | Python worker failure không corrupt tool execution | wind-platform + wind-adapters | G05 | Recovery/chaos | INV-043-worker-failure-tools-safe | [CHƯA CÓ] tests/ipc/ | planned |
| 44 | Python workers restart độc lập | wind-platform | G05 | Component/integration | INV-044-worker-restart | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06/07) | evidence |
| 45 | Python outputs được validate trước khi dùng | wind-platform | G05 | Unit/contract | INV-045-validate-python-output | [CHƯA CÓ] tests/ipc/ | planned |
| 46 | Plan Python non-authoritative tới khi Rust accept | wind-context | G05 | Component/integration | INV-046-plan-non-authoritative | [CHƯA CÓ] tests/ipc/ | planned |
| 47 | Model recommendation Python non-authoritative | wind-model | G05/G08 | Unit/contract | INV-047-recommendation-advisory | [CHƯA CÓ] tests/rust/providers/ | planned |
| 48 | Memory candidate Python non-authoritative | wind-memory | G06 | Unit/contract | INV-048-memory-candidate-advisory | [CHƯA CÓ] tests/rust/component/ | planned |
| 49 | Child agent quyền không vượt parent delegated | wind-agent | G07 | Security/integration | INV-049-child-authority-subset | `runtime/wind-runtime/tests/delegation_sub_agent_worker.rs::m3_a_role_may_only_spawn_when_it_opted_in_and_the_parent_granted_it` (Implementer opt-in nhưng cha không cap `SPAWN_SUBAGENT` thì vẫn không spawn được) | reached |
| 50 | Child budget không vượt delegated budget | wind-agent | G07 | Unit/contract | INV-050-child-budget-subset | `tests/system/delegation/acceptance_e2e.rs::acceptance_budget_containment_and_usage_unknown_hold` + `tests/system/delegation/budget.rs::wa04_t03_a_child_cannot_exceed_the_parent_policy` | reached |
| 51 | Recursive delegation có max depth rõ | wind-agent | G07 | Unit/contract | INV-051-delegation-max-depth | `infrastructure/adapters/wind-adapters/tests/delegation_plan.rs::a_three_hop_delegate_chain_is_refused_at_the_configured_depth` (dắt chuỗi thật, mỗi hop lấy `child_depth` trả về — không chỉ kiểm điều kiện rời rạc) + `agent/wind-agent/src/tasks/dag.rs::depth_overflow_is_rejected` | reached |
| 52 | Agent concurrency có giới hạn rõ | wind-agent | G07 | Component/integration | INV-052-agent-concurrency-limit | `runtime/wind-runtime/tests/delegation_sub_agent_worker.rs::m3_a_full_pool_queues_and_never_rejects` + `agent/wind-agent/src/scheduler/dispatch_tests.rs::two_expiries_wedge_the_pool_until_the_quarantine_deadline` | partial — trần cứng là `SchedulerConfig::max_workers` (mặc định 2) và `DriverConfig::max_dispatch_per_tick`; CHƯA có trần *lifetime* theo cha dùng trong production, xem `runtime/wind-runtime/src/delegation/mod.rs` mục "Honest gaps" |
| 53 | Tool concurrency có giới hạn rõ | wind-tooling | G04 | Component/integration | INV-053-tool-concurrency-limit | [CHƯA CÓ] tests/rust/concurrency/ | planned |
| 54 | Model concurrency có giới hạn rõ | wind-model | G03 | Component/integration | INV-054-model-concurrency-limit | [CHƯA CÓ] tests/rust/concurrency/ | planned |
| 55 | Python intelligence concurrency có giới hạn | wind-platform | G05 | Component/integration | INV-055-ipc-concurrency-limit | [CHƯA CÓ] tests/ipc/ | planned |
| 56 | Parallel coding agents dùng workspace isolation | wind-workspace | G07 | Security/integration | INV-056-workspace-isolation | [CHƯA CÓ] tests/rust/orchestration/ | planned |
| 57 | Git worktrees mặc định cho parallel mutating agents | wind-workspace | G07 | Component/integration | INV-057-worktree-default | [CHƯA CÓ] tests/rust/orchestration/ | planned |
| 58 | Task không COMPLETED trước verification pass | wind-agent | G04 | E2E/acceptance | INV-058-no-complete-without-pass | docs/operations/evidence/UC-11/ | planned |
| 59 | Verification fail → repair/replan/escalation/failure | wind-agent | G04 | Component/integration | INV-059-verification-fail-paths | [CHƯA CÓ] tests/rust/recovery/; docs/operations/evidence/UC-11/ | planned |
| 60 | External side effects được audit | wind-adapters | G04 | Component/integration | INV-060-side-effect-audit | [CHƯA CÓ] tests/rust/security/ | planned |
| 61 | Tool call IDs unique | wind-tooling | G04 | Unit/contract | INV-061-tool-call-id-unique | [CHƯA CÓ] tests/rust/unit/ | planned |
| 62 | Mỗi ToolResult tham chiếu đúng một ToolCall | wind-tooling | G04 | Unit/contract | INV-062-result-references-call | [CHƯA CÓ] tests/rust/unit/ | planned |
| 63 | Mỗi approval tham chiếu operation cụ thể | wind-security + wind-tooling | G04 | Unit/contract | INV-063-approval-operation-bound | [CHƯA CÓ] tests/rust/security/; docs/operations/evidence/UC-04/ | planned |
| 64 | Approval scope không tự mở rộng | wind-security | G04 | Security/integration | INV-064-approval-scope-fixed | [CHƯA CÓ] tests/rust/security/ | planned |
| 65 | Secrets không vào standard event payload | wind-platform | G01/G03 | Unit/contract | INV-065-no-secrets-in-events | [CHƯA CÓ] tests/rust/security/redaction | review-required |
| 66 | Logs redact credentials tự động | wind-platform | G01 | Unit/contract | INV-066-log-redaction | [CHƯA CÓ] tests/rust/security/redaction | review-required |
| 67 | MCP tools qua cùng policy pipeline | wind-integration-mcp | G09 | Security/integration | INV-067-mcp-policy-pipeline | [CHƯA CÓ] tests/rust/security/ | planned |
| 68 | Plugin tools qua cùng policy pipeline | wind-integration-host | G09 | Security/integration | INV-068-plugin-policy-pipeline | [CHƯA CÓ] tests/rust/security/ | planned |
| 69 | Browser actions cùng authority model như tools | wind-integration-browser | G11 | Security/integration | INV-069-browser-authority | tests/system/integration_gate/browser.rs | planned |
| 70 | Desktop actions theo UI-action policy rõ | wind-integration-desktop | G11 | Security/integration | INV-070-desktop-ui-policy | tests/system/integration_gate/desktop.rs | review-required |
| 71 | Recording không bypass desktop automation policy | wind-capture | G12 | Security/integration | INV-071-recording-policy-bypass | tests/system/recording/gates.rs | review-required |
| 72 | Cancellation propagate parent→child trừ detached | wind-agent | G04 | Recovery/chaos | INV-072-cancel-propagation | docs/architecture/spikes/SP-02-process-tree.md (T1/T3); spikes/SP-02-process-tree/evidence/run.json | evidence |
| 73 | Parent completion chờ child resolution policy | wind-agent | G07 | Unit/contract | INV-073-parent-waits-children | [CHƯA CÓ] tests/rust/orchestration/ | planned |
| 74 | Detached agents vẫn durable và observable | wind-agent + wind-session | G07 | Component/integration | INV-074-detached-durable | [CHƯA CÓ] tests/rust/orchestration/ | planned |
| 75 | Lease ownership dùng fencing tokens | wind-workspace | G07 | Concurrency/recovery | INV-075-lease-fencing | [CHƯA CÓ] tests/rust/concurrency/ | planned |
| 76 | Expired local leases recover an toàn | wind-workspace | G07 | Recovery/chaos | INV-076-expired-lease-recovery | [CHƯA CÓ] tests/rust/recovery/ | planned |
| 77 | Restart không nhân bản external side effects | wind-tooling | G04/G13 | Recovery/chaos | INV-077-no-duplicate-side-effects | docs/operations/evidence/UC-07/; [CHƯA CÓ] tests/rust/recovery/ | planned |
| 78 | Tool side effects có idempotency metadata khi có thể | wind-tooling | G04 | Unit/contract | INV-078-side-effect-idempotency-meta | [CHƯA CÓ] tests/rust/unit/ | planned |
| 79 | Context compaction không mutate authoritative state | wind-context | G06 | Unit/contract | INV-079-compaction-read-only | [CHƯA CÓ] tests/rust/component/ | planned |
| 80 | Memory không cấp permission | wind-memory | G06 | Security/integration | INV-080-memory-no-permission | [CHƯA CÓ] tests/rust/security/ | planned |
| 81 | Model output không cấp permission | wind-model | G04 | Security/integration | INV-081-model-no-permission | [CHƯA CÓ] tests/rust/security/ | planned |
| 82 | Python output không cấp permission | wind-platform | G05 | Security/integration | INV-082-python-no-permission | [CHƯA CÓ] tests/ipc/; docs/architecture/spikes/SP-05-python-ipc.md | planned |
| 83 | Skills không cấp permission | wind-skills | G09 | Security/integration | INV-083-skills-no-permission | [CHƯA CÓ] tests/rust/security/ | planned |
| 84 | Plugins không mở rộng authority thiếu cấu hình rõ | wind-integration-host | G09 | Security/integration | INV-084-plugin-authority-explicit | [CHƯA CÓ] tests/rust/security/ | planned |
| 85 | Hooks không bypass Policy Engine | wind-integration-host | G09 | Security/integration | INV-085-hooks-no-bypass | [CHƯA CÓ] tests/rust/security/ | planned |
| 86 | Provider adapters chỉ dịch transport | wind-adapters + wind-model | G03/G08 | Unit/contract | INV-086-adapter-transport-only | [CHƯA CÓ] tests/rust/providers/ | planned |
| 87 | Canonical request/response types thuộc Wind Agent | wind-model + wind-adapters | G03 | Unit/contract | INV-087-canonical-types | [CHƯA CÓ] tests/rust/contracts/; docs/architecture/protocol-v1.md | planned |
| 88 | SQLite implementation không rò vào Domain | wind-kernel | G01 | Dependency/contract | INV-088-domain-purity | [CHƯA CÓ] scripts/dependency-check; [CHƯA CÓ] tests/rust/contracts/ | planned |
| 89 | Paths canonicalize trước authorization | wind-workspace | G04 | Security/integration | INV-089-canonical-before-authz | docs/architecture/spikes/SP-01-windows-sandbox.md (T1); spikes/SP-01-sandbox/evidence/run.json | evidence |
| 90 | Symlink traversal checked trước mutation | wind-workspace | G04 | Security/integration | INV-090-reparse-check-before-mutation | docs/architecture/spikes/SP-01-windows-sandbox.md (T1) | evidence |
| 91 | Process spawning do Rust kiểm soát | wind-platform | G04 | Security/integration | INV-091-rust-controlled-spawn | docs/architecture/spikes/SP-02-process-tree.md (spawn suspended + assign job) | evidence |
| 92 | Process cleanup bảo đảm khi cancellation | wind-platform | G04 | Recovery/chaos | INV-092-cleanup-on-cancel | docs/architecture/spikes/SP-02-process-tree.md (T1/T2/T4) | evidence |
| 93 | Child processes không sống sót session cancellation trừ detached | wind-platform | G04 | Recovery/chaos | INV-093-no-orphan-processes | docs/architecture/spikes/SP-02-process-tree.md (T2/T5) | evidence |
| 94 | Python process lifecycle do Rust sở hữu | wind-platform | G05 | Component/integration | INV-094-rust-owns-worker-lifecycle | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06/07) | evidence |
| 95 | Python protocol version phải khớp Rust | wind-platform + wind-protocol | G05 | Unit/contract | INV-095-protocol-version-match | docs/architecture/spikes/SP-05-python-ipc.md (IPC-02) | evidence |
| 96 | IPC messages schema validated | wind-platform + wind-protocol | G05 | Unit/contract | INV-096-ipc-schema-validated | docs/architecture/spikes/SP-05-python-ipc.md (IPC-03/05) | evidence |
| 97 | IPC timeouts bounded | wind-platform | G05 | Recovery/chaos | INV-097-ipc-timeout-bounded | docs/architecture/spikes/SP-05-python-ipc.md (IPC-06) | evidence |
| 98 | Python stdout protocol tách logs | wind-platform | G05 | Component/integration | INV-098-stdout-vs-logs | docs/architecture/spikes/SP-05-python-ipc.md (IPC-03) | evidence |
| 99 | Recovery events được persist | wind-adapters | G02/G13 | Recovery/chaos | INV-099-recovery-events-persisted | runtime/wind-runtime/tests/durable_runtime.rs::g02_recovery_marks_nonterminal_work_and_preserves_state; evidence/g02/run.json | evidence |
| 100 | Rust Core vẫn hoạt động khi Python unavailable | wind-runtime | G05/G13 | E2E/acceptance | INV-100-rust-without-python | docs/operations/evidence/UC-12/ | planned |

## 3b. Bảng traceability — invariant theo ADR (ROUTER/COST/P35/P37)

Đăng ký 2026-09-26 (Phase 3 §4.1). 26 invariant này có ID theo ADR, **không** thuộc
số 1–100 của G00, nên tách bảng riêng thay vì renumber bảng trên. Nguồn: `ROUTER-01..10`
(ADR-017 §6), `COST-01..12` (ADR-016 §6), `P35 (a)(b)(c)`
(`services/router/wind-model/ARCHITECTURE.md:89-91`), `P37` (ADR-016 §9). Cột
**Evidence dự kiến** ở bảng này mang **tên test thật** (`path::test_name`) — test
đã assert invariant đó, không phải đường dẫn thư mục dự kiến. Cột **Phase** ghi
`G03` cho cả bảng vì §2 xếp capability `router` vào G03; mốc P35/P36/P37 và
ADR-017 Phase 7 nằm ở cột ID. Ô `—` nghĩa là **không test nào assert** invariant.

| ID | Nội dung chính | Owner | Phase | Loại kiểm chứng | Case ID đề xuất | Evidence dự kiến | Trạng thái |
|---|---|---|---|---|---|---|---|
| ROUTER-01 | Một logical request chỉ có đúng một committed outcome | wind-router | G03 | Component/integration | INV-101-router-01-one-committed-outcome | services/router/wind-router/tests/router_phase7_integration.rs::cancel_and_completion_stress_keeps_one_consistent_outcome (24 request tranh cancel: mỗi request kết thúc ở đúng `Succeeded` hoặc `Cancelled`, `Cancelled` không mang response, đọc lại không đổi kết quả); tests/router_persistence_and_recovery.rs::restart_after_commit_fails_interrupted_and_marks_attempt_unknown (worker generation cũ bị fence nên không commit được sau recovery) | evidence |
| ROUTER-02 | Chỉ một tầng sở hữu retry/fallback (router service) | wind-router | G03 | Unit/contract | INV-102-router-02-single-retry-owner | services/router/wind-router/tests/router_production_config.rs::validation_rejects_gateway_retry_knobs + ::validation_rejects_gateway_fallback (config có retry/fallback ở tầng gateway bị reject; `retry_max_attempts = 1` là giá trị được chấp nhận); ::router_backed_gateway_opens_exactly_the_router_attempt_budget (mỗi router attempt mở đúng một physical attempt) | evidence |
| ROUTER-03 | Client không giữ credential/secret của provider | wind-router | G03 | Security/integration | INV-103-router-03-client-holds-no-credentials | services/router/wind-router/tests/router_quota_pool.rs::audit_trail_exposes_only_credential_id (store + audit chỉ có `credential_id`/`quota_group`, không có secret material). **Chưa phủ:** không test nào gửi field credential lên wire để chứng minh `CreateRequest` từ chối nó | evidence |
| ROUTER-04 | Client không thể nới quyền paid qua payload | wind-router + wind-model | G03 | Security/integration | INV-104-router-04-client-cannot-widen-paid-auth | services/router/wind-router/tests/router_phase7_integration.rs::paid_route_under_free_only_is_never_physically_dispatched (client chỉ nêu `model_id`; policy FREE_ONLY của service deny, 0 physical dispatch, attempt ledger ghi `PaidNotAuthorized`). **Chưa phủ:** nửa `#[serde(deny_unknown_fields)]` của `protocol.rs::CreateRequest` — không test nào post field lạ lên `/v1/model-requests` | evidence |
| ROUTER-05 | Reconnect không tạo attempt mới cho cùng logical request | wind-router | G03 | Component/integration | INV-105-router-05-reconnect-no-new-attempt | services/router/wind-router/tests/router_contract.rs::reconnect_resumes_from_after_seq_without_a_new_attempt (hai lần đọc nối tiếp, `adapter.call_count() == 1`, seq không lặp, delta nhận đúng một lần) | evidence |
| ROUTER-06 | Lỗi sau commitment là terminal; không stitch stream | wind-router + wind-model | G03 | Component/integration | INV-106-router-06-post-commitment-terminal | services/router/wind-router/tests/router_phase7_integration.rs::post_commitment_failure_is_terminal_interrupted + ::truncated_tool_call_stream_is_terminal_interrupted (committed → `final_response` rỗng, đúng 1 attempt, không có event `Completed`); tests/router_persistence_and_recovery.rs::restart_after_commit_fails_interrupted_and_marks_attempt_unknown (crash giữa stream → `StreamInterrupted`, attempt = `Unknown`) | evidence |
| ROUTER-07 | Cancel hiệu lực khi queued, chờ quota, hoặc đang stream | wind-router | G03 | Recovery/chaos | INV-107-router-07-cancel-effective-everywhere | services/router/wind-router/tests/router_dispatch_wait.rs::cancel_interrupts_a_cooldown_wait_immediately (chờ quota 30s → `Cancelled` trong <3s); tests/router_persistence_and_recovery.rs::cancel_while_queued_survives_restart_without_dispatch (queued, 0 dispatch, bền qua restart); tests/router_contract.rs::cancel_transitions_to_cancelled_and_ends_the_stream (streaming, idempotent) | evidence |
| ROUTER-08 | Restart không sinh hai kết quả cuối cho một request | wind-router | G03 | Recovery/chaos | INV-108-router-08-restart-one-final-outcome | services/router/wind-router/tests/router_persistence_and_recovery.rs::restart_while_succeeded_returns_stored_result_without_new_attempt (kết quả đọc từ đĩa, 0 dispatch lần hai) + ::restart_after_commit_fails_interrupted_and_marks_attempt_unknown; tests/router_phase7_integration.rs::restart_while_streaming_marks_unknown_and_interrupts | evidence |
| ROUTER-09 | Chờ quota không tiêu physical-attempt budget | wind-router | G03 | Component/integration | INV-109-router-09-quota-wait-free-budget | services/router/wind-router/tests/router_stream_timeouts.rs::quota_wait_without_viable_budget_expires_without_an_attempt (`attempts_count == 0`, 0 provider call); tests/p02_provider_process.rs::p02_a04_cancel_while_waiting_for_quota_ends_promptly (một lần chờ đã mở đúng 1 attempt, không mở thêm); tests/router_dispatch_wait.rs::rate_limit_switches_key_waits_and_then_succeeds (3 dispatch = 3 attempt, lần chờ không cộng) | evidence |
| ROUTER-10 | Deadline bắt đầu lúc accept và không reset khi retry | wind-router | G03 | Recovery/chaos | INV-110-router-10-absolute-deadline | services/router/wind-router/tests/router_dispatch_wait.rs::deadline_expires_while_waiting_for_cooldown (ngân sách 1,2s, 2 attempt, `Expired`, không mở attempt thứ 3 sau deadline); tests/router_persistence_and_recovery.rs::waiting_retry_past_deadline_expires_on_recovery (deadline đã qua vẫn hiệu lực sau restart) | evidence |
| COST-01 | Routing mode mặc định là FREE_ONLY | wind-model | G03 | Unit/contract | INV-111-cost-01-default-free-only | services/router/wind-model/tests/model_access_policy.rs::cost01_default_mode_is_free_only_and_denies_paid_and_unknown + ::cost01_builtin_catalog_classes_are_canonical | evidence |
| COST-02 | Model paid không dispatch khi chưa có authorization tường minh | wind-model | G03 | Security/integration | INV-112-cost-02-paid-needs-auth | services/router/wind-model/tests/model_access_policy.rs::cost02_default_gateway_dispatches_free_and_denies_paid_without_network + ::cost02_free_routes_exhaust_then_paid_is_skipped + ::cost07_paid_fallback_requires_explicit_authorization + ::cost02_revoked_authorization_applies_to_new_requests | evidence |
| COST-03 | Cost unknown không dispatch theo mặc định | wind-model | G03 | Security/integration | INV-113-cost-03-unknown-denied | services/router/wind-model/tests/model_access_policy.rs::cost03_unknown_cost_is_denied_without_network_dispatch (0 network call, skip reason `UnknownModelCost`) | evidence |
| COST-04 | Fallback không bypass paid authorization | wind-model | G03 | Security/integration | INV-114-cost-04-fallback-cannot-bypass | services/router/wind-model/tests/model_access_policy.rs::cost04_reliability_failures_cannot_reach_an_unauthorized_paid_route + ::cost04_free_candidate_succeeds_so_paid_stays_unused + ::authorized_paid_never_precedes_a_free_candidate | evidence |
| COST-05 | Retry không bypass paid authorization | wind-model | G03 | Security/integration | INV-115-cost-05-retry-cannot-bypass | services/router/wind-model/tests/model_access_policy.rs::cost04_reliability_failures_cannot_reach_an_unauthorized_paid_route (`retry_attempts: 3`; paid route 0 dispatch). **Chưa phủ riêng:** không có test `cost05_*`; assertion nằm chung với COST-04 và chưa tách chiều retry | evidence |
| COST-06 | Circuit breaker không bypass paid authorization | wind-model | G03 | Security/integration | INV-116-cost-06-circuit-cannot-bypass | services/router/wind-model/tests/model_access_policy.rs::cost06_circuit_open_cannot_reach_an_unauthorized_paid_route | evidence |
| COST-07 | Paid authorization có phạm vi provider+model | wind-model | G03 | Unit/contract | INV-117-cost-07-provider-model-scoped | services/router/wind-model/tests/model_access_policy.rs::cost07_authorization_is_provider_and_model_scoped + ::cost07_paid_fallback_requires_explicit_authorization | evidence |
| COST-08 | Access policy được snapshot theo từng logical request | wind-model | G03 | Component/integration | INV-118-cost-08-policy-snapshot | services/router/wind-model/tests/model_access_policy.rs::cost08_policy_is_snapshotted_per_logical_request (request đang chạy giữ revision 1, revision 2 chỉ áp cho request sau) | evidence |
| COST-09 | Catalog chuyển FREE→PAID cần authorization tường minh | wind-model | G03 | Component/integration | INV-119-cost-09-free-to-paid-transition | services/router/wind-model/tests/model_access_policy.rs::cost09_free_to_paid_catalog_transition_requires_authorization | evidence |
| COST-10 | Thêm provider không cần sửa routing core | wind-model | G03 | Unit/contract | INV-120-cost-10-new-provider-no-core-change | services/router/wind-model/tests/model_access_policy.rs::cost10_third_provider_needs_no_core_change | evidence |
| COST-11 | Candidate paid bị skip không tiêu physical-attempt budget | wind-model | G03 | Component/integration | INV-121-cost-11-skip-consumes-no-budget | services/router/wind-model/tests/model_access_policy.rs::cost11_skipped_paid_candidates_do_not_consume_attempt_budget (`attempt == 0`, `skipped == true`, đúng 1 physical dispatch) | evidence |
| COST-12 | Access diagnostic không chứa credential/secret | wind-model | G03 | Security/integration | INV-122-cost-12-no-secret-in-diagnostics | services/router/wind-model/tests/model_access_policy.rs::cost12_access_diagnostics_never_contain_credentials (quét `bearer`/`api_key`/`sk-`/`authorization:` trong error đã serialize) | evidence |
| P35 (a) | Tool-call emission cấm retry và cấm stitch | wind-model | G03 | Component/integration | INV-123-p35-tool-call-forbids-retry-stitch | services/router/wind-model/tests/provider_reliability.rs::tool_call_emission_makes_stream_failure_terminal (`FailurePhase::ToolCallEmitted`, 0 retry, 0 fallback) | evidence |
| P35 (b) | Rate limit/outage không bắn provider liên tục | wind-model | G03 | Component/integration | INV-124-p35-never-hammer-provider | services/router/wind-model/tests/provider_reliability.rs::rate_limit_cooldown_is_shared_across_requests + ::circuit_breaker_bounds_a_provider_outage (10 worker đồng thời, call count đóng băng sau khi circuit mở) | evidence |
| P35 (c) | Exhaustion là một failure xác định và bounded | wind-model | G03 | Component/integration | INV-125-p35-one-deterministic-bounded-failure | services/router/wind-model/tests/provider_reliability.rs::exhausted_routes_return_a_deterministic_failure + ::routing_budget_bounds_total_attempts | evidence |
| P37 | Pricing freshness fail-closed + hardening addendum | wind-model | G03 | Component/integration | INV-126-p37-pricing-freshness-hardening | services/router/wind-model/tests/model_access_policy.rs::p37_fresh_free_is_allowed_and_stale_free_is_denied_without_network + ::p37_unknown_cost_is_denied_even_when_authorized + ::p37_incompatible_tool_model_is_skipped_before_network_dispatch + ::p37_worker_b_skips_account_after_worker_a_receives_429 + ::p37_free_only_invariant_counters_stay_zero; src/routing/health.rs::adaptive_rate_limit_cooldown_escalates_without_a_hint_and_is_capped; src/domain/access.rs::routing_mode_and_unknown_policy_roundtrip | evidence |

| Trạng thái | Số lượng |
|---|---:|
| evidence | 26 |
| planned | 0 |
| review-required | 0 |
| **Tổng** | **26** |

## 4. Ghi chú

- Cột **Owner** giữ nguyên **từ vựng owner của G00** (`wind-session-runtime`, `wind-storage`, `wind-agent-runtime`, `wind-ipc`, …) như một bản ghi lịch sử; các crate đó đã được dịch lại theo layout hiện tại. Map sang owner đang chạy: `capability-catalog.json` (`capability_of` + `owned_state_machines`). Cột **Evidence dự kiến** đã cập nhật path theo layout hiện tại.
  - **Ngoại lệ 2026-09-26:** `wind-model-gateway` đã bị xoá như crate (`services/router/wind-model/ARCHITECTURE.md:70-72`), nên 11 hàng ghi owner đó (21, 22, 24–29, 47, 54, 87) đã đổi thành `wind-model` (`services/router/wind-model/`). Giữ tên crate đã xoá thì hàng không còn resolve được, nên ở đây nguyên tắc "giữ từ vựng G00" bị phá có chủ đích.
- 31 invariant có `evidence`: 25 từ SP-01..SP-06 (cơ chế nền) và 6 bổ sung ở G02 (3, 4, 9, 40, 41, 99) với test thật trong `runtime/wind-runtime/tests/durable_runtime.rs`, `infrastructure/platform/wind-platform/tests/*`, `apps/cli/tests/crash_recovery.rs` và `evidence/g02/run.json`. Phần còn lại **chưa** được đánh dấu đạt.
- 4 invariant `review-required`: 65, 66 (cần đặc tả redaction pipeline ở G01), 70, 71 (cần policy UI-action/recording trước G11/G12).
- SP-07 deferred: không invariant nào của recording được đánh dấu đạt; coverage G12 sẽ bổ sung.
- Invariant 100 và UC-12 sẽ được kiểm chứng thật ở G04 khi chạy suite không có Python.
- Mọi case mới phải cập nhật hàng tương ứng (case ID, evidence, trạng thái) trước khi giai đoạn đóng.
- Quy ước đặt tên case: `INV-<ID>-<slug>`; evidence lưu theo `docs/operations/evidence/<UC-ID>/` hoặc thư mục test tương ứng.
- Mục **3b** là bảng riêng cho invariant có ID theo ADR (`ROUTER-*`, `COST-*`, `P35`, `P37`) — 26 invariant, không nằm trong số 1–100 của G00. Case ID tiếp tục từ `INV-101` để không trùng `INV-001..INV-100`. Không sửa bảng 1–100 và các đếm ở mục 2.
- Ở 3b, ô **Evidence dự kiến** mang **tên test thật** ở dạng `path::test_name`, và mỗi test được nêu đã assert invariant của hàng đó. Ô `—` dành cho invariant chưa có test nào; hiện 3b không có ô `—` nào, nhưng 3 hàng ghi rõ phần **chưa** phủ và phần đó không tính là coverage:
  - `ROUTER-03` — mới assert phía service (store/audit không chứa secret material); chưa test nào gửi field credential lên wire.
  - `ROUTER-04` — mới assert policy của service quyết định quyền paid; chưa test nào post field lạ để chứng minh `CreateRequest` (`deny_unknown_fields`) từ chối nó.
  - `COST-05` — chưa có test `cost05_*`; assertion đang nằm chung trong `cost04_reliability_failures_cannot_reach_an_unauthorized_paid_route` và chưa tách riêng chiều retry.
- Các suite chứa test của 3b (`wind-model`, `wind-router`) đã chạy xanh tại `cargo test -p wind-model -p wind-router --locked` (334 passed, 3 ignored) — kết quả lịch sử, cần chạy lại suite để xác nhận bản checkout hiện tại.

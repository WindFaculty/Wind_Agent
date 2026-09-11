# Authority Matrix — G00-02

Trạng thái: chốt tại G00-02. Nguồn canonical: [authority-boundaries](../../architecture/authority-boundaries.md) (ownership matrix + dependency rules), [ADR-001](../../adr/ADR-001-authority-and-dependency.md). Không có hai component cùng commit một state.

## 1. Ma trận authority (theo G00-02 §5.1)

| Resource/Decision | Authority (duy nhất) | Các thành phần khác | Chokepoint |
|---|---|---|---|
| Session state | `wind-session-runtime` | Client gửi command; UI chỉ projection | `SessionStore` + command port |
| Turn state | `wind-session-runtime` | Agent nhận execution scope | CommandEnvelope |
| Task state | `wind-task-runtime` | MVP local handler; scheduler G07 | `TaskStore` |
| Agent state | `wind-agent-runtime` | Provider/Python trả output | Agent loop |
| DB transaction | `wind-storage` writer | Runtime gửi mutation batch, không SQL trực tiếp | UnitOfWork/commit batch |
| Event commit | `wind-event-runtime` | Subscriber chỉ đọc sau commit | `EventStore` append |
| Tool dispatch | `wind-tool-runtime` | Model chỉ đề xuất tool call | `ToolExecutor` + authorization ticket |
| Approval | `wind-approval` | Policy quyết allow/ask/deny; approval chỉ quyết định người dùng | `ApprovalStore` |
| Workspace | `wind-workspace` authority | Agent/tool nhận context immutable | `ResolvedWorkspaceContext` |
| Provider credential | `wind-secrets` + `wind-model-gateway` boundary | Agent/Python/tool không thấy key | `SecretStore` |
| Model request | `wind-model-gateway` | Adapter dịch transport; Python đề xuất advisory | `ModelGateway` |
| Python recommendation | Python worker | Chỉ advisory; Rust validate + quyết định | `IntelligenceClient` (IPC) |
| Artifact finalization | `wind-artifacts`/artifact runtime | Tool ghi temp; chỉ metadata commit sau finalize | atomic write + metadata tx |
| UI state | Projection only | UI không ghi authority DB | event stream |
| Client request | Input only | Principal do runtime gắn, không tin client | command validation |

## 2. Single Authority Test (G00-02 T01)

| Mutation | Owner duy nhất | Không được là owner |
|---|---|---|
| create session | `wind-session-runtime` | CLI, UI, Python |
| start turn | `wind-session-runtime` | agent runtime trực tiếp ghi DB |
| commit tool attempt | `wind-tool-runtime` ghi qua storage writer | model, Python, shell process |
| approve operation | `wind-approval` | policy (chỉ ask/deny), client |
| request model | `wind-model-gateway` | agent gọi SDK, Python gọi provider |
| write artifact | artifact runtime sau finalize | tool ghi thẳng metadata, UI |

Không circular ownership: mỗi mũi tên quyền đi một chiều; scheduler readiness (task runtime) ≠ actor assignment (orchestrator) ≠ agent loop (agent runtime).

## 3. Dependency rules (G00-02 §5.3, thực thi ở G01)

```text
domain/contracts
       ↑
application/runtime
       ↑
adapters/infrastructure
       ↑
composition root (wind-app)
       ↑
CLI / API / Desktop
```

Cấm: `domain → SQLite`; `domain → provider SDK`; `runtime → concrete Python`; `Python → authority DB`; `UI → authority DB`; `agent → provider credential`; `policy → executor`; `model-gateway → tool execution`; `storage → agent strategy`.

- Python privilege review (T03): worker **không** nhận provider API key, không write authority DB, không execute tool trực tiếp, không write workspace ngoài scratch/snapshot được cấp. Evidence: SP-05 IPC-08/09.
- Client authority review (T04): CLI/Desktop/API chỉ gửi command; principal do runtime gắn; UI không ghi SQLite. Evidence: contract `CommandEnvelope.principal` + ADR-001.

## 4. Map ADR theo chủ đề G00-02 §5.2

| Chủ đề g00.md | ADR hiện có |
|---|---|
| Rust Authority / Python Advisory | ADR-001, ADR-009 |
| Session-Turn Transaction Boundary | ADR-002, ADR-003 |
| State + Durable Event Atomicity | ADR-003 |
| External Side Effect Ledger | ADR-007 |
| Scheduler Ownership | ADR-002, ADR-007 (scheduler G07 trong kế hoạch) |
| Python Model Mediation | ADR-009 |
| Python Process Isolation | ADR-010, ADR-009 |
| Single Runtime Writer | ADR-004, ADR-001 |
| Immutable Workspace Authority | ADR-006 |
| Schema/Migration Ownership | ADR-012 |
| Verification Ownership | ADR-013 |
| Contract Ports / Dependency Direction | ADR-001 §3.8, `docs/13-dependency-model.md` |

14 ADR đã accepted (một số có điều kiện G03/G04) tại [docs/adr](../../adr/).

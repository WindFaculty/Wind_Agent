RUST / PYTHON AUTHORITY BOUNDARY

                         RUST CORE
                            │
                            │ owns
                            ▼
              ┌─────────────────────────┐
              │ Session authority       │
              │ Task authority          │
              │ Workspace authority     │
              │ Agent lifecycle         │
              │ Tool execution          │
              │ Provider credentials    │
              │ Model requests          │
              │ Policy                  │
              │ Approval                │
              │ Sandbox                 │
              │ Storage                 │
              │ Events                  │
              │ Recovery                │
              │ External side effects   │
              └────────────┬────────────┘
                           │
                           │ typed IPC request
                           ▼
              ┌─────────────────────────┐
              │ Python Intelligence     │
              │                         │
              │ advisory decisions only │
              └────────────┬────────────┘
                           │
                           │ PlanDecision
                           │ RankingResult
                           │ ReviewResult
                           │ SummaryResult
                           │ RetrievalResult
                           ▼
                         RUST
                           │
                           ▼
                  validates decision
                           │
                           ▼
                     executes action


PYTHON MUST NOT:

✕ directly execute shell commands
✕ directly edit workspace files
✕ directly use provider API keys
✕ directly mutate SQLite authority state
✕ directly approve tool calls
✕ directly bypass sandbox
✕ directly create authoritative agent state
✕ directly change workspace authority
✕ directly commit external side effects
PYTHON INTELLIGENCE IPC

Rust Agent Runtime
       │
       │
       ▼
Intelligence Client
       │
       ├── health()
       ├── classify_task()
       ├── choose_strategy()
       ├── create_plan()
       ├── replan()
       ├── rank_context()
       ├── summarize_context()
       ├── review_result()
       ├── semantic_verify()
       └── consolidate_memory()
       │
       ▼
wind-ipc
       │
       ├── stdio JSON-RPC
       └── Windows Named Pipe
       │
       ▼
Python Worker Process
       │
       ▼
wind_intelligence
IPC PROCESS MODEL

wind-agent.exe
│
├── Rust Main Runtime
│
├── Rust SQLite
│
├── Rust Model Gateway
│
├── Rust Tool Runtime
│
├── Rust Browser Runtime
│
├── Rust Recording Runtime
│
│
└── PythonProcessManager
      │
      ├── spawn python worker
      │
      ├── handshake
      │
      ├── protocol version check
      │
      ├── health check
      │
      ├── heartbeat
      │
      ├── request timeout
      │
      ├── kill hung process
      │
      ├── restart crashed process
      │
      └── graceful shutdown
              │
              ▼
       Python Intelligence
TURN EXECUTION

User
 │
 ▼
Rust Session Runtime
 │
 ├── resolve session
 ├── resolve workspace
 ├── create turn
 └── persist turn
 │
 ▼
Rust Agent Runtime
 │
 ├── load agent definition
 ├── load state
 ├── load budget
 └── select strategy
 │
 ▼
Need planning?
 │
 ├── NO ─────────────────────────────┐
 │                                   │
 └── YES                             │
      │                              │
      ▼                              │
Python Planner                       │
      │                              │
      ▼                              │
PlanDecision                         │
      │                              │
      ▼                              │
Rust validates plan                  │
      │                              │
      └──────────────────────────────┘
                      │
                      ▼
              Rust Context Core
                      │
             ┌────────┴────────┐
             │                 │
             ▼                 ▼
       deterministic       Python intelligence
       context             ranking/summarize
             │                 │
             └────────┬────────┘
                      ▼
              Final ModelContext
                      │
                      ▼
              Rust Model Gateway
                      │
                      ▼
                   Model
                      │
             ┌────────┴─────────┐
             │                  │
             ▼                  ▼
          Text               Tool Call
             │                  │
             │                  ▼
             │           Rust Tool Runtime
             │                  │
             │                  ▼
             │            Schema Validate
             │                  │
             │                  ▼
             │             Policy Engine
             │                  │
             │         ┌────────┼─────────┐
             │         │        │         │
             │       ALLOW     ASK       DENY
             │         │        │         │
             │         │        ▼         │
             │         │    Approval      │
             │         │        │         │
             │         └────────┼─────────┘
             │                  │
             │                  ▼
             │               Sandbox
             │                  │
             │                  ▼
             │               Execute
             │                  │
             │                  ▼
             │              Tool Result
             │                  │
             └──────────────┬───┘
                            ▼
                    Continue agent loop
                            │
                            ▼
                    Candidate Complete
                            │
                            ▼
                Rust Verification Core
                            │
                 ┌──────────┴──────────┐
                 │                     │
                 ▼                     ▼
       deterministic checks     Python semantic review
                 │                     │
                 └──────────┬──────────┘
                            ▼
                     Final Verdict
                ┌───────────┼───────────┐
                │           │           │
              PASS        REPAIR       FAIL
                │           │           │
                │           ▼           ▼
                │       Recovery      Replan
                │
                ▼
          Commit Turn
                │
                ▼
          Persist Events
                │
                ▼
            Response
MULTI-AGENT MODEL

                          Root Agent
                              │
                    Rust Supervisor
                              │
             ┌────────────────┼────────────────┐
             │                │                │
             ▼                ▼                ▼
      Explorer Agent     Coder Agent      Tester Agent
             │                │                │
             │                │                │
             ▼                ▼                ▼
      Own AgentState     Own AgentState    Own AgentState
      Own Budget         Own Budget        Own Budget
      Own Context        Own Context       Own Context
      Own Task           Own Task          Own Task
             │                │                │
             └────────────────┼────────────────┘
                              │
                        Rust Event Bus
                              │
                              ▼
                      Rust Supervisor
                              │
                              ▼
                        Root Agent


Agent A
  │
  └── spawn Agent A1
          │
          └── spawn Agent A2

Maximum depth:
Rust Agent Orchestrator enforcement

Python cannot create authoritative child agents directly.
AGENT STATE MACHINE

CREATED
   │
   ▼
READY
   │
   ▼
RUNNING
   │
   ├──────► WAITING_MODEL
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_TOOL
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_APPROVAL
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_CHILD
   │             │
   │             ▼
   │          RUNNING
   │
   ├──────► WAITING_INTELLIGENCE
   │             │
   │             ├── response
   │             │      ↓
   │             │   RUNNING
   │             │
   │             └── Python failure
   │                    ↓
   │                RECOVERING
   │
   ├──────► PAUSED
   │
   ├──────► RECOVERING
   │             │
   │        ┌────┴─────┐
   │        │          │
   │      RUNNING    FAILED
   │
   ├──────► COMPLETED
   ├──────► CANCELLED
   └──────► FAILED
TASK STATE MACHINE

PENDING
   │
   ▼
QUEUED
   │
   ▼
CLAIMED
   │
   ▼
RUNNING
   │
   ├──► BLOCKED
   │      │
   │      ▼
   │    READY
   │      │
   │      ▼
   │   RUNNING
   │
   ├──► WAITING_APPROVAL
   │      │
   │      ▼
   │   RUNNING
   │
   ├──► WAITING_CHILDREN
   │      │
   │      ▼
   │   RUNNING
   │
   ├──► VERIFYING
   │      │
   │   ┌──┴───────┐
   │   │          │
   │ PASS       REPAIR
   │   │          │
   │   ▼          ▼
   │ COMPLETED  RUNNING
   │
   ├──► RETRY_PENDING
   │        │
   │        ▼
   │      QUEUED
   │
   ├──► FAILED
   └──► CANCELLED
SQLITE STORAGE

.wind/
│
├── wind.db
├── wind.db-wal
├── wind.db-shm
│
├── artifacts/
│   ├── sessions/
│   ├── tasks/
│   ├── agents/
│   └── generated/
│
├── snapshots/
│   ├── sessions/
│   ├── workspaces/
│   └── recovery/
│
├── checkpoints/
│
├── logs/
│   ├── runtime/
│   ├── agents/
│   ├── tools/
│   ├── providers/
│   └── audit/
│
├── screenshots/
│
├── recordings/
│   ├── segments/
│   ├── final/
│   └── recovery/
│
├── browser/
│   ├── profiles/
│   └── downloads/
│
├── cache/
│   ├── context/
│   ├── model/
│   ├── code-index/
│   └── retrieval/
│
├── python/
│   ├── worker.pid
│   ├── worker.sock
│   └── logs/
│
└── backups/
SQLITE AUTHORITY TABLES

wind.db

principals
workspaces
repositories

sessions
session_snapshots
turns

tasks
task_dependencies
task_attempts

agents
agent_runs
agent_relationships
agent_messages

plans
plan_steps

tool_calls
tool_results

approvals

events

artifact_metadata

model_requests
model_usage

provider_instances
provider_health

leases
heartbeats

checkpoints

memories
memory_links

skills
plugins
mcp_servers

idempotency_keys

audit_entries

schema_versions
FILESYSTEM AUTHORITY

SQLite:
    authoritative metadata

Filesystem:
    authoritative bytes

Example:

artifacts table
──────────────────────────────────────────
artifact_id
session_id
kind
path
sha256
size
created_at
version
provenance


.wind/artifacts/
──────────────────────────────────────────
a7/
  a7f9.../
      artifact.bin


DB commit order:

1. write temp file
2. fsync temp file
3. atomic rename
4. SQLite transaction
5. insert metadata
6. commit

On failure:
orphan scanner cleans unreferenced files.
SQLITE CONCURRENCY MODEL

SQLite
 │
 ├── WAL mode
 ├── foreign_keys = ON
 ├── synchronous = NORMAL
 ├── busy_timeout
 └── bounded writer authority
          │
          ▼
     Storage Writer
          │
          ├── Session mutations
          ├── Task mutations
          ├── Event append
          ├── Agent mutations
          └── Approval mutations


Multiple Rust async tasks
          │
          ▼
Command Channel
          │
          ▼
SQLite Writer
          │
          ▼
Single authoritative commit ordering


Readers:
multiple concurrent read connections
EVENT MODEL

session.created
session.started
session.resumed
session.forked
session.paused
session.cancelled
session.completed
session.failed

turn.created
turn.started
turn.completed
turn.failed

task.created
task.queued
task.claimed
task.started
task.blocked
task.retrying
task.completed
task.failed

agent.created
agent.spawned
agent.started
agent.message.sent
agent.waiting
agent.resumed
agent.completed
agent.failed
agent.cancelled

plan.requested
plan.received
plan.validated
plan.rejected
plan.updated

intelligence.started
intelligence.requested
intelligence.completed
intelligence.timeout
intelligence.crashed
intelligence.restarted

model.request.started
model.stream.started
model.token.received
model.tool_call.received
model.request.completed
model.request.failed

tool.call.requested
tool.call.validated
tool.call.approval_required
tool.call.started
tool.call.completed
tool.call.failed

approval.requested
approval.granted
approval.denied
approval.expired

workspace.created
workspace.checkpoint.created
workspace.diff.created
workspace.rollback.completed

artifact.created
artifact.updated
artifact.finalized

verification.started
verification.passed
verification.failed

recovery.started
recovery.retry
recovery.replan
recovery.rollback
recovery.escalated
recovery.completed
recovery.failed
CONTEXT ARCHITECTURE

                  Rust Context Core
                         │
             ┌───────────┼────────────┐
             │           │            │
             ▼           ▼            ▼
       Instructions    Session     Workspace
             │           │            │
             │           │            │
             └───────────┼────────────┘
                         │
                         ▼
                  Context Candidates
                         │
                         ▼
                Python Intelligence
                         │
                 rank / rerank /
                 summarize / compress
                         │
                         ▼
                    Suggestions
                         │
                         ▼
                  Rust Context Core
                         │
                    validate scope
                         │
                  enforce token budget
                         │
                    provenance
                         │
                         ▼
                  Final Context
CONTEXT PRIORITY

1. Hard runtime policy
2. Security policy
3. Sandbox policy
4. Platform system instructions
5. Wind global instructions
6. Workspace WIND.md
7. AGENTS.md compatibility instructions
8. CLAUDE.md compatibility instructions
9. Directory-scoped instructions
10. Agent definition
11. Skill instructions
12. Current task
13. Current turn
14. Session history
15. Retrieved source code
16. Tool outputs
17. Memory
18. Python ranking/summarization suggestions
MODEL GATEWAY

Agent Runtime
      │
      ▼
Canonical ModelRequest
      │
      ▼
Rust Model Gateway
      │
      ├── Model ID resolution
      ├── Capability validation
      ├── Provider selection
      ├── Provider instance selection
      ├── API key resolution
      ├── Provider request validation
      ├── Pricing
      ├── Quota
      ├── Rate limit
      ├── Retry
      ├── Health
      └── Fallback
             │
             ▼
        Provider Adapter
             │
             ▼
         Provider API


Python may provide:

ModelRecommendation {
    preferred_model,
    preferred_capabilities,
    quality_score,
    rationale
}

Rust Gateway remains final authority.
MODEL STREAM COMMITMENT

Request
  │
  ▼
Provider A
  │
  ├── error before first visible token
  │
  ▼
Fallback allowed
  │
  ▼
Provider B


BUT:


Provider A
  │
  ▼
first visible token
  │
  ▼
STREAM COMMITTED
  │
  ├── continue Provider A
  │
  └── failure → terminate stream


NO:

Provider A tokens
+
Provider B tokens
TOOL EXECUTION

Model ToolCall
     │
     ▼
Canonical ToolCall
     │
     ▼
Tool Registry
     │
     ▼
Schema Validator
     │
     ▼
Workspace Authority Check
     │
     ▼
Policy Engine
     │
 ┌───┼────────────┐
 │   │            │
 ▼   ▼            ▼
ALLOW ASK         DENY
 │    │
 │    ▼
 │ Approval
 │    │
 └────┘
     │
     ▼
Sandbox Resolver
     │
     ▼
Tool Executor
     │
     ▼
Result Normalizer
     │
     ▼
Artifact handling
     │
     ▼
Audit Event
     │
     ▼
Agent Runtime
WORKSPACE AUTHORITY

Incoming Request
      │
      ▼
Authentication
      │
      ▼
Principal
      │
      ▼
Workspace Resolver
      │
      ▼
ResolvedWorkspaceContext
      │
      ├── workspace_id
      ├── canonical_root
      ├── repository_id
      ├── principal
      ├── permissions
      ├── allowed_paths
      ├── network_policy
      └── sandbox_profile
              │
              ▼
          immutable
              │
    ┌─────────┼──────────┐
    ▼         ▼          ▼
 Session    Agent       Tool
 Runtime    Runtime     Runtime


Forbidden independent authority:

request body workspace
query workspace
header workspace
agent supplied workspace
tool supplied workspace
Python supplied workspace
WORKTREE MODEL

Repository
   │
   ├── Main Workspace
   │
   ├── Agent A Worktree
   │       └── task-a
   │
   ├── Agent B Worktree
   │       └── task-b
   │
   └── Agent C Worktree
           └── task-c


Rust Workspace Runtime owns:

create
assign
lock
checkpoint
diff
merge
rollback
cleanup
RECOVERY MODEL

Process crash
     │
     ▼
Rust Bootstrap
     │
     ▼
Open SQLite
     │
     ▼
Integrity check
     │
     ▼
Load unfinished sessions
     │
     ▼
Load unfinished agents
     │
     ▼
Load unfinished tasks
     │
     ▼
Inspect leases
     │
     ▼
Recover tool state
     │
     ▼
Recover workspace state
     │
     ▼
Recover Python worker
     │
     ▼
Resume eligible tasks


Recovery never depends on Python memory.
PYTHON FAILURE MODEL

Python Worker
    │
    X crash
    │
    ▼
Rust detects EOF/process exit
    │
    ▼
mark intelligence unavailable
    │
    ▼
persist event
    │
    ▼
restart worker
    │
    ├── success
    │      │
    │      ▼
    │   retry advisory call
    │
    └── failure
           │
           ▼
    deterministic Rust fallback


Agent runtime remains alive.
Session remains durable.
Tools remain operational.
RECORDING ARCHITECTURE

Video Intelligence — Python
          │
          │ storyboard / scene plan
          ▼
Rust Video Controller
          │
          ├── Desktop Action Runtime
          │
          ├── IDE Automation
          │
          ├── Browser Automation
          │
          └── Presentation Automation
          │
          ▼
Recording State Machine
          │
   ┌──────┼───────────┐
   ▼      ▼           ▼
  WGC   WASAPI       Input
   │      │           │
   ▼      ▼           ▼
 D3D11   Audio      Events
   │      │           │
   └──────┼───────────┘
          ▼
       NVENC
          │
          ▼
     FFmpeg / libav
          │
          ▼
     MKV Segments
          │
          ▼
      Filesystem
          │
          ▼
      MP4 Remux
SECURITY BOUNDARIES

Python Intelligence
        │
        │ untrusted advisory output
        ▼
Rust Validation
        │
        ▼
Rust Policy
        │
        ▼
Rust Approval
        │
        ▼
Rust Sandbox
        │
        ▼
Rust Executor


Model Provider
        │
        │ untrusted model output
        ▼
Rust Tool Parser
        │
        ▼
Rust Validation
        │
        ▼
Security Pipeline


Plugin
        │
        ▼
Plugin Boundary
        │
        ▼
Policy


MCP Server
        │
        ▼
MCP Boundary
        │
        ▼
Policy
DEPENDENCY DIRECTION

wind-domain
     ▲
     │
wind-contracts
     ▲
     │
 ┌───┼───────────────────────────────┐
 │   │                               │
 │   ├── wind-session-runtime        │
 │   ├── wind-agent-runtime          │
 │   ├── wind-task-runtime           │
 │   ├── wind-workspace              │
 │   ├── wind-policy                 │
 │   ├── wind-approval               │
 │   └── wind-storage                │
 │                                   │
 └─────────────┬─────────────────────┘
               │
               ▼
       wind-orchestrator
               │
               ▼
           wind-app
               │
       ┌───────┼────────┐
       ▼       ▼        ▼
      CLI     TUI     Desktop/API


wind-providers
       │
       ▼
wind-model-gateway contracts


Python
       │
       ▼
IPC contracts only


Python MUST NOT import Rust internal architecture semantics
except through generated protocol schemas.
FORBIDDEN DEPENDENCIES

wind-domain
    ✕ SQLite
    ✕ filesystem implementation
    ✕ HTTP
    ✕ provider SDK
    ✕ Python
    ✕ desktop
    ✕ browser

wind-agent-runtime
    ✕ direct provider API
    ✕ direct SQLite queries
    ✕ Python implementation modules

wind-model-gateway
    ✕ tool execution
    ✕ workspace mutations

wind-policy
    ✕ executor implementation

wind-storage
    ✕ agent strategy

wind-providers
    ✕ agent runtime internals

Python intelligence
    ✕ SQLite direct writes
    ✕ Rust internal storage
    ✕ provider credentials
    ✕ sandbox bypass
    ✕ shell authority
PRODUCTION INVARIANTS

01. Rust Core is the sole execution authority.

02. Python Intelligence is advisory only.

03. Session is the durable execution boundary.

04. Turn is the atomic conversational execution boundary.

05. Task is the schedulable unit of work.

06. Agent is an execution actor, not persistence authority.

07. Every agent belongs to exactly one session.

08. Every agent run has an immutable workspace authority.

09. Workspace authority is resolved exactly once per execution scope.

10. Request body cannot override resolved workspace authority.

11. Query parameters cannot override resolved workspace authority.

12. Headers cannot override resolved workspace authority.

13. Python cannot override workspace authority.

14. Every mutating tool call passes Rust Policy Engine.

15. Policy Engine never executes tools.

16. Approval Engine never executes tools.

17. Sandbox never decides authorization.

18. Tool Executor executes only pre-authorized operations.

19. Python never executes agent tools directly.

20. Python never owns provider credentials.

21. Agent Runtime never owns provider credentials.

22. Provider secrets remain behind Model Gateway / Secret Store.

23. Agent Runtime never calls provider SDK directly.

24. Python Intelligence never calls provider APIs on behalf of authoritative runtime.

25. Model Gateway never executes tools.

26. Provider-specific request fields are schema validated.

27. Arbitrary provider passthrough fields are forbidden by default.

28. Model fallback is allowed only before visible stream commitment.

29. Provider streams are never stitched after first visible token.

30. SQLite is authoritative for structured durable state.

31. Filesystem is authoritative for large binary payloads.

32. SQLite stores paths, hashes and metadata for filesystem artifacts.

33. SQLite WAL mode is enabled.

34. Foreign key enforcement is enabled.

35. Durable writes are transactional.

36. Artifact filesystem writes use atomic rename.

37. Every durable mutation supports idempotency.

38. Events are append-only.

39. Event sequence is monotonic per session.

40. Snapshots are derived state.

41. Recovery can reconstruct authoritative state without Python memory.

42. Python worker failure cannot destroy session state.

43. Python worker failure cannot corrupt tool execution.

44. Python workers may be restarted independently.

45. Python outputs are validated before use.

46. Python-generated plans are non-authoritative until accepted by Rust.

47. Python-generated model recommendations are non-authoritative.

48. Python-generated memory candidates are non-authoritative.

49. Child agent authority cannot exceed parent delegated authority.

50. Child budget cannot exceed delegated budget.

51. Recursive delegation has explicit maximum depth.

52. Agent concurrency has explicit limits.

53. Tool concurrency has explicit limits.

54. Model concurrency has explicit limits.

55. Python intelligence concurrency has explicit limits.

56. Parallel coding agents use workspace isolation.

57. Git worktrees are the default isolation mechanism for parallel mutating agents.

58. A task cannot become COMPLETED before verification passes.

59. Verification failure triggers repair, replan, escalation or failure.

60. External side effects are audited.

61. Tool call IDs are unique.

62. Every ToolResult references exactly one ToolCall.

63. Every approval references a concrete operation.

64. Approval scope cannot silently expand.

65. Secrets never enter standard event payloads.

66. Logs redact credentials automatically.

67. MCP tools use the same policy pipeline as native tools.

68. Plugin tools use the same policy pipeline as native tools.

69. Browser actions use the same authority model as tools.

70. Desktop actions use explicit UI-action policy.

71. Recording cannot bypass desktop automation policy.

72. Cancellation propagates parent → child unless explicitly detached.

73. Parent completion waits for child resolution policy.

74. Detached agents remain durable and observable.

75. Lease ownership uses fencing tokens.

76. Expired local leases can be recovered safely.

77. Restart must not duplicate external side effects.

78. Tool side effects must expose idempotency metadata where possible.

79. Context compaction cannot mutate authoritative state.

80. Memory cannot grant permissions.

81. Model output cannot grant permissions.

82. Python output cannot grant permissions.

83. Skills cannot grant permissions.

84. Plugins cannot expand authority without explicit configuration.

85. Hooks cannot bypass Policy Engine.

86. Provider adapters translate transport semantics only.

87. Canonical request/response types belong to Wind Agent.

88. SQLite implementation never leaks into Domain.

89. Filesystem paths are canonicalized before authorization.

90. Symlink traversal is checked before filesystem mutation.

91. Process spawning is controlled by Rust.

92. Process cleanup is guaranteed on cancellation.

93. Child processes cannot survive session cancellation unless explicitly detached.

94. Python process lifecycle is owned by Rust.

95. Python protocol version must match Rust protocol version.

96. IPC messages are schema validated.

97. IPC timeouts are bounded.

98. Python stdout protocol and logs use separate channels.

99. Recovery events are persisted.

100. Rust Core remains operational when Python Intelligence is unavailable.
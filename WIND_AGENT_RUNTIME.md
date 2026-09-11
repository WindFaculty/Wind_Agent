                           WIND AGENT RUNTIME

┌─────────────────────────────────────────────────────────────────────────────┐
│                                  CLIENTS                                    │
│                                                                             │
│ CLI              TUI              Desktop               Web/API             │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                          RUST APPLICATION CORE                              │
│                                                                             │
│ Command Runtime                                                             │
│ Event Runtime                                                               │
│ API                                                                         │
│ Authentication                                                              │
│ Workspace Authority                                                         │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                          RUST SESSION RUNTIME                               │
│                                                                             │
│ Session                                                                     │
│ Turn                                                                        │
│ Resume                                                                      │
│ Fork                                                                        │
│ Pause                                                                       │
│ Cancel                                                                      │
│ Snapshot                                                                    │
│ Recovery                                                                    │
│ Compaction                                                                  │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                           RUST AGENT RUNTIME                                │
│                                                                             │
│ Turn Controller                                                             │
│ Agent State Machine                                                         │
│ Strategy Controller                                                         │
│ Budget Authority                                                            │
│ Verification                                                                │
│ Recovery                                                                    │
│ Termination                                                                 │
└──────────────┬───────────────────────┬───────────────────────┬───────────────┘
               │                       │                       │
               ▼                       ▼                       ▼
┌─────────────────────────┐ ┌─────────────────────┐ ┌─────────────────────────┐
│ RUST ORCHESTRATOR       │ │ RUST MODEL GATEWAY  │ │ RUST CONTEXT CORE       │
│                         │ │                     │ │                         │
│ Supervisor              │ │ Router              │ │ Context Builder         │
│ Parent/Child            │ │ Providers           │ │ Instructions            │
│ Delegation              │ │ Credentials         │ │ Token Budget            │
│ Scheduling              │ │ Streaming           │ │ Provenance              │
│ Messaging               │ │ Fallback            │ │ Context Scope           │
│ Concurrency             │ │ Retry               │ │                         │
│ Lease                   │ │ Usage               │ │                         │
│ Recovery                │ │ Pricing             │ │                         │
└────────────┬────────────┘ └──────────┬──────────┘ └────────────┬────────────┘
             │                         │                         │
             │                         │                         │
             │                         │                         ▼
             │                         │             ┌─────────────────────────┐
             │                         │             │ PYTHON INTELLIGENCE     │
             │                         │             │                         │
             │                         │             │ Planner                 │
             │                         │             │ Replanner               │
             │                         │             │ Ranking                 │
             │                         │             │ Retrieval               │
             │                         │             │ Summarization           │
             │                         │             │ Reviewer                │
             │                         │             │ Semantic Verification   │
             │                         │             │ Embeddings              │
             │                         │             │ Evaluation              │
             │                         │             └────────────┬────────────┘
             │                         │                          │
             │                         │                 JSON-RPC / IPC
             │                         │                          │
             └─────────────────────────┼──────────────────────────┘
                                       │
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                           RUST TOOL RUNTIME                                 │
│                                                                             │
│ Tool Registry                                                               │
│ Tool Schema Validation                                                      │
│ Tool Dispatcher                                                             │
│ Process Management                                                          │
│ Cancellation                                                                │
│ Timeout                                                                     │
│ Result Normalization                                                        │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
                                       ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                       RUST SECURITY PIPELINE                                │
│                                                                             │
│ Policy                                                                      │
│    ↓                                                                        │
│ Approval                                                                    │
│    ↓                                                                        │
│ Sandbox                                                                     │
│    ↓                                                                        │
│ Executor                                                                    │
└──────────────────────────────────────┬──────────────────────────────────────┘
                                       │
                 ┌─────────────────────┼─────────────────────────┐
                 │                     │                         │
                 ▼                     ▼                         ▼
       ┌────────────────┐    ┌────────────────────┐   ┌────────────────────┐
       │ Workspace      │    │ Browser / Desktop  │   │ Recording Runtime  │
       │                │    │                    │   │                    │
       │ Filesystem     │    │ Chromium           │   │ WGC                │
       │ Git            │    │ Accessibility      │   │ D3D11              │
       │ Worktree       │    │ Mouse              │   │ WASAPI             │
       │ Checkpoint     │    │ Keyboard           │   │ NVENC              │
       │ Rollback       │    │ Screen             │   │ FFmpeg             │
       └────────┬───────┘    └────────────────────┘   └────────────────────┘
                │
                ▼
┌─────────────────────────────────────────────────────────────────────────────┐
│                          RUST STORAGE CORE                                  │
│                                                                             │
│ SQLite                                      Filesystem                      │
│ ──────                                      ──────────                      │
│ Sessions                                    Artifacts                       │
│ Turns                                       Screenshots                     │
│ Tasks                                       Recordings                      │
│ Agents                                      Logs                            │
│ Events                                      Large tool outputs              │
│ Approvals                                   Backups                         │
│ Tool calls                                  Exported reports                │
│ Leases                                                                      │
│ Model usage                                                                 │
│ Memory metadata                                                             │
└─────────────────────────────────────────────────────────────────────────────┘
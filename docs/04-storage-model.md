# Storage Model

## SQLite Storage

```text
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
```

## SQLite Authority Tables

```text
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
```

## Filesystem Authority

```text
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
```

## SQLite Concurrency Model

```text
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
```

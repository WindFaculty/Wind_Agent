# wind-platform — architecture

## Authority

Capability owner: `platform` → `wind-platform`
(`infrastructure/platform/CAPABILITY.toml`).

| Decision | Owner |
|---|---|
| Is a process spec complete and valid to launch? | `process/spec.rs` + launcher validation |
| Which OS confinement applies? | caller-provided `ProcessSandbox`; launcher enforces or refuses |
| How is the process tree owned/killed? | `os/windows/launcher.rs` (Job Object) |
| Which environment reaches a child? | `process/env.rs` |
| Is AppContainer available/enforceable? | `os/windows/sandbox.rs` (fail closed) |
| Which kernel mechanisms exist on this host? | `os/capabilities.rs` (raw probe only) |
| Is a process still alive? | `os/windows/process.rs` (query-only probe) |
| How are bytes read/replaced safely? | `filesystem/handle_relative.rs` + `filesystem/atomic.rs` |
| How are credential blobs read/written? | `os/windows/credentials.rs` (`CredReadW`/`CredWriteW`/`CredDeleteW`) |
| Which pragmas/durability apply to a connection? | `database/connection.rs` (verified, never assumed) |
| Is a unit of work atomic? | `database/transaction.rs` (`BEGIN IMMEDIATE` on one writer thread) |
| Which migrations are applied and valid? | `database/migration.rs` (embedded static schema, checksum-frozen) |
| Who owns the storage root? | `database/ownership.rs` (OS-level exclusive lock) |
| When is a subscriber notified? | `messaging/bus.rs` (strictly after commit) |
| What is a committed event reference? | `messaging/pointer.rs` |
| How do host and isolated process exchange frames? | `ipc/{frame,pipe,peer}.rs` (length-prefixed, peer-identified) |
| Is an isolated child trustworthy, and which profile applies? | `isolation/{profile,trust}.rs` |
| How is an isolated child spawned and talked to? | `isolation/{broker,channel}.rs` |
| May a backup/restore proceed? | `backup/` + `restore/` + `database/hash.rs` (verify before overwrite) |

The platform is deliberately ignorant of tool, policy, approval and workspace
semantics — and of `Turn`/`Session`/`ToolCall`/model rows. Capability crates
translate their intent into a `ProcessSpec`, a validated root path, or a SQL
statement executed through a repository; the platform executes it or returns a
`PlatformError` / `FileOperationError` / `StorageError`.

## Target module groups (WA02)

The target groups `platform/{windows,storage,observability}` are kept as
modules inside this single crate (WA02 allows "modules tương ứng"):

| Target group | Modules here |
|---|---|
| `platform/windows` | `process/`, `os/` (`windows`, `portable`, `capabilities`, `terminal`), `ipc/`, `isolation/`, `launch/` |
| `platform/storage` | `database/`, `filesystem/`, `messaging/`, `backup/`, `restore/` |
| `platform/observability` | `observability/` |
| (support) | `configuration/` |

Splitting into separate crates is not required and would add churn without a
navigation win; the dependency policy already keeps this crate free of
capability imports.

## Invariants

1. **Fail closed** — a requested sandbox that cannot be enforced aborts the
   launch; there is no silent fallback to an unrestricted spawn. Database
   open fails closed on ownership conflict, corrupt database, invalid root or
   checksum mismatch.
2. **No orphans** — `KILL_ON_JOB_CLOSE` guarantees the tree dies with the
   owning runtime generation.
3. **Bounded output** — captured stdout/stderr are capped and flagged
   (`CapturedOutput::truncated`), never unbounded.
4. **No secrets in children** — the environment is an allowlist plus explicit
   caller overrides; provider keys are never inherited.
5. **No capability imports** — dependency policy restricts this crate to
   `wind-kernel` internally and `windows-sys`/`rusqlite` externally.
6. **Handle-relative only** — `filesystem` never follows a reparse point and
   never trusts a pathname after validation; a swapped directory is refused,
   not followed.
7. **One writer** — every mutation goes through the single writer thread in
   one `BEGIN IMMEDIATE` transaction; readers only observe committed state.
8. **Migrations are immutable** — an applied checksum mismatch stops startup
   instead of silently repairing history; a schema newer than the binary
   stops startup.
9. **Publish after commit** — the bus never delivers uncommitted state;
   delivery is at-least-once and consumers dedup by event identity.
10. **Isolation is a boundary, not a setting** — `isolation/` spawns the
    broker out-of-process and every host↔broker message is a framed, identified
    message over `ipc/`. Trust is derived from the profile, never requested by
    the child.

## Dependency position

```text
apps/cli ──► wind-runtime (facades) ──► core capabilities (ports)
                                              ▲
                                              │ implemented by
infrastructure/adapters/wind-adapters ──► wind-platform ─────┘
        │                        │
        └──► wind-kernel         └──► wind-kernel

runtime/workspace/wind-workspace ◄── owns path authority; platform owns bytes
```

`wind-platform` never imports `wind-tooling`, `wind-agent`, `wind-model`,
`wind-adapters`, `wind-security` or `wind-workspace`; the reverse edge is the
only direction. The `database` module owns the SQLite schema as embedded static
data (the official "migration/static schema" exception) but never interprets
domain semantics. P13 moved `configuration` and `observability` here and
removed the last compatibility bridges (`wind-storage`, `wind-event-runtime`,
`wind-config`, `wind-observability`, `wind-tool-runtime`).

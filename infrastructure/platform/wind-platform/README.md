# wind-platform

Platform primitives (Core V2, P06; extended in P09/P10/P13): managed process
execution, filesystem mechanics, SQLite database mechanics, messaging
primitives, OS-specific launchers and raw host probes, plus configuration
loading and observability. The crate owns infrastructure mechanics that
capabilities must not embed; it depends only on `wind-kernel` and never imports
capability business types.

On Windows the launcher uses Job Objects with `KILL_ON_JOB_CLOSE`, suspended
start/assign/resume and optional AppContainer security capabilities. On other
platforms a `std::process` launcher is used; requesting AppContainer there
fails the launch instead of degrading to an unrestricted spawn.

P09 adds:

* `filesystem` — handle-relative read/write/verify and atomic replacement
  (moved from `wind-workspace`);
* `os::detect_sandbox_capabilities` — raw job-object/AppContainer probes
  (moved from `wind-sandbox`);
* `os::windows::credentials` — Windows Credential Manager primitives (moved
  from `wind-secrets`).

P10 adds:

* `database` — SQLite bootstrap, pragmas, single-writer queue, reader pool,
  forward-only migrations, ownership lock, crash-injection points, hashing and
  the `Storage` handle (moved from `wind-storage`). Platform owns the schema as
  embedded static data; it never knows what a `Turn`, `Session`, `ToolCall` or
  model request is.
* `messaging` — `EventBus`/`EventSubscription` fan-out and the committed
  `EventPointer` (moved from `wind-event-runtime`).
* `os::process_alive` — process liveness probe used by orphan scanners
  (moved from `wind-artifacts`).

P13 adds:

* `configuration` — load → merge → validate → effective config, including
  provider config discovery (moved from `wind-config`, tests `config_contract`).
* `observability` — structured logging, correlation, redaction (moved from
  `wind-observability`, tests `log_contract`).

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Process spec / outcome / status vocabulary | `src/process/spec.rs` |
| Managed process ownership, start observer, kill/stdin | `src/process/managed.rs` |
| Child environment allowlist (secrets never pass) | `src/process/env.rs` |
| Sandbox policy data (`ProcessSandbox`, `AppContainerPolicy`) | `src/process/sandbox.rs` |
| Win32 launch (suspended start, Job Object, pipes, quoting) | `src/os/windows/launcher.rs` |
| AppContainer identity, ACL grants, attribute list | `src/os/windows/sandbox.rs` |
| Host sandbox probes (job object / AppContainer availability) | `src/os/capabilities.rs` |
| Windows Credential Manager read/write/delete | `src/os/windows/credentials.rs` |
| Process liveness probe (orphan scans) | `src/os/windows/process.rs` |
| Handle-relative file access (TOCTOU-safe) | `src/filesystem/handle_relative.rs` |
| Atomic file replacement | `src/filesystem/atomic.rs` |
| Free-space probe trước khi ghi artifact lớn | `src/filesystem/space.rs` |
| Portable launcher (non-Windows) | `src/os/portable/launcher.rs` |
| Interactive terminal handle / console mode | `src/os/terminal.rs` |
| Job Object handle + kill-on-close | `src/os/windows/job.rs` |
| SQLite connection / pragmas | `src/database/connection.rs` |
| Unit-of-work transaction & single writer | `src/database/transaction.rs` |
| Read pool | `src/database/reader.rs` |
| Migrations / static schema | `src/database/migration.rs` |
| Integrity check / storage inspection | `src/database/integrity.rs` |
| Database content hash (backup verification) | `src/database/hash.rs` |
| Storage root layout / ownership lock | `src/database/{paths,ownership}.rs` |
| Storage handle (open/commit/read) | `src/database/store.rs` |
| Storage error taxonomy | `src/database/error.rs` |
| Crash injection points | `src/database/fault.rs` |
| Event bus (post-commit fan-out) | `src/messaging/bus.rs` |
| `EventPointer` (committed event reference) | `src/messaging/pointer.rs` |
| Named-pipe frame codec (length-prefixed) | `src/ipc/frame.rs` |
| Named-pipe transport + server/client | `src/ipc/pipe.rs` |
| Peer identity / handshake | `src/ipc/peer.rs` |
| Isolation profile + trust level | `src/isolation/profile.rs`, `src/isolation/trust.rs` |
| Isolation broker (handshake, spawn isolated child) | `src/isolation/broker.rs` |
| Isolation channel (host ↔ broker message contract) | `src/isolation/channel.rs` |
| Managed launch façade (spec → launcher) | `src/launch/mod.rs` |
| Backup verification primitive | `src/backup/mod.rs` |
| Restore primitive (verify trước khi ghi đè) | `src/restore/mod.rs` |
| Config load / merge / validate | `src/configuration/` (`provider/` cho provider config) |
| Secret-bearing config values (redacted) | `src/configuration/secret.rs` |
| Logging / correlation / redaction | `src/observability/` |
| Platform error taxonomy | `src/error.rs` |
| Config contract regression | `tests/config_contract.rs` |
| Logging/redaction contract regression | `tests/log_contract.rs` |
| Migration + checksum regression | `tests/migrations.rs` |
| Transaction/durability regression | `tests/transactions.rs` |

## Ownership

- The platform never decides policy: it receives a fully specified
  `ProcessSpec` including the sandbox policy and either enforces it or fails.
- A process is always owned: the Job Object closes on drop, so no child
  survives the runtime generation.
- Output is capped (`DEFAULT_OUTPUT_CAP_BYTES`/`MAX_OUTPUT_CAP_BYTES`) and
  timeouts/cancellation terminate the whole tree.
- Toolchains need `ProgramData`/`ProgramFiles`; provider credentials never
  enter the child environment.
- Filesystem operations trust the caller-supplied root: path authority
  (which root is valid) is validated by `runtime/workspace`; this crate only
  guarantees that every component is opened relative to a verified parent and
  that a reparse-point swap is refused.
- Credential primitives take an opaque target name and bytes; naming policy,
  secret schemes and error taxonomy stay in `wind-adapters::secrets`.
- Database mechanics trust the caller's SQLite root and migrations: the schema
  is static data, and *validity* of a state transition belongs to the
  capability state machine. Repositories (in `wind-adapters`) own SQL; this
  crate owns connections, transactions, locking and durability.
- The event bus only notifies after commit; delivery is at-least-once and the
  consumer dedups, so the platform never claims exactly-once.

## Compatibility

P13 removed the compatibility bridges: `wind-tool-runtime`, `wind-storage`,
`wind-event-runtime`, `wind-config` and `wind-observability` no longer exist.
Callers import platform modules directly (`wind_platform::filesystem::*`,
`wind_platform::database::*`, `wind_platform::messaging::*`,
`wind_platform::configuration::*`, `wind_platform::observability::*`).

## Chạy test

```text
cargo test -p wind-platform --locked        # process, database, config, logging, filesystem
cargo test -p wind-platform --test handle_relative   # component validation + TOCTOU race
cargo test -p wind-adapters               # sandbox acceptance + persistence adapters
cargo test -p wind-architecture-tests     # Windows APIs/SQLite only under platform/adapters
```

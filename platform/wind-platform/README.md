# wind-platform

Platform primitives (Core V2, P06; extended in P09): managed process execution,
filesystem mechanics, OS-specific launchers and raw host probes. The crate owns
infrastructure mechanics that capabilities must not embed; it depends only on
`wind-kernel` and never imports capability business types.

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
| Handle-relative file access (TOCTOU-safe) | `src/filesystem/handle_relative.rs` |
| Atomic file replacement | `src/filesystem/atomic.rs` |
| Portable launcher (non-Windows) | `src/os/portable/launcher.rs` |
| Platform error taxonomy | `src/error.rs` |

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
  (which root is valid) is validated by `core/workspace`; this crate only
  guarantees that every component is opened relative to a verified parent and
  that a reparse-point swap is refused.
- Credential primitives take an opaque target name and bytes; naming policy,
  secret schemes and error taxonomy stay in `wind-secrets`.

## Compatibility

`wind-tool-runtime` re-exports the process vocabulary (`ProcessManager`,
`ProcessSpec`, `ProcessSandbox`, `windows_sandbox`, ...) so pre-P06 callers
keep compiling; the filesystem ops are imported as
`wind_platform::filesystem::*` since P09. P10 extends this crate with
`database` mechanics; P13 completes the adapter migration.

## Test

```text
cargo test -p wind-platform               # exit codes, cap, timeout/cancel, stdin, env
cargo test -p wind-platform --test handle_relative   # component validation + TOCTOU race
cargo test -p wind-tool-runtime           # sandbox acceptance runs a real AppContainer
cargo test -p wind-architecture-tests     # Windows APIs only under wind-platform
```

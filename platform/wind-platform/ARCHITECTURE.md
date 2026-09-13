# wind-platform — architecture

## Authority

| Decision | Owner |
|---|---|
| Is a process spec complete and valid to launch? | `process/spec.rs` + launcher validation |
| Which OS confinement applies? | caller-provided `ProcessSandbox`; launcher enforces or refuses |
| How is the process tree owned/killed? | `os/windows/launcher.rs` (Job Object) |
| Which environment reaches a child? | `process/env.rs` |
| Is AppContainer available/enforceable? | `os/windows/sandbox.rs` (fail closed) |

The platform is deliberately ignorant of tool, policy, approval and workspace
semantics. Capability crates translate their intent into a `ProcessSpec`; the
platform executes it or returns a `PlatformError`.

## Invariants

1. **Fail closed** — a requested sandbox that cannot be enforced aborts the
   launch; there is no silent fallback to an unrestricted spawn.
2. **No orphans** — `KILL_ON_JOB_CLOSE` guarantees the tree dies with the
   owning runtime generation.
3. **Bounded output** — captured stdout/stderr are capped and flagged
   (`CapturedOutput::truncated`), never unbounded.
4. **No secrets in children** — the environment is an allowlist plus explicit
   caller overrides; provider keys are never inherited.
5. **No capability imports** — dependency policy restricts this crate to
   `wind-kernel` internally and `windows-sys` externally.

## Dependency position

```text
wind-cli / wind-app ──► wind-tool-runtime ──► wind-platform ──► wind-kernel
                                  │
                                  └──► wind-tooling (core semantics)
```

`wind-platform` never imports `wind-tooling`, `wind-agent`, `wind-model`,
`wind-storage` or `wind-policy`; the reverse edge is the only direction.

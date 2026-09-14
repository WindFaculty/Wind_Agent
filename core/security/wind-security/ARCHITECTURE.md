# wind-security — architecture

## Authority

| Decision | Owner |
|---|---|
| Is an operation allowed, asked or denied? | `policy::engine` (`PolicyEngine::evaluate`) |
| Which rule matched, and in which precedence order? | `policy::engine` + `policy::config` |
| Does an approval bind to this exact operation? | `approval::runtime` (`vet_in_tx`) |
| May an approved grant be consumed? | `approval::runtime` (one-shot CAS in the caller's transaction) |
| Is a sandbox profile enforceable on this host? | `sandbox::preflight` (`SandboxService::evaluate*`) |
| Which isolation mechanisms does an operation get? | `sandbox::preflight::SandboxPlan` |
| Do the kernel mechanisms exist at all? | `wind-platform::os::detect_sandbox_capabilities` (probe only) |

Precedence is locked by contract tests:

```text
hard constraint (outside workspace / sandbox unavailable)
    > explicit DENY
    > highest-priority matching rule (specific > broad)
    > default by side-effect class
```

## Invariants

1. **DENY is terminal** — the policy engine has no reference to an executor; a denied operation can never run.
2. **Missing rules never silently allow** — defaults are `ALLOW` for read-only, `ASK` for mutation/process, `DENY` for external side effects.
3. **Approvals bind one operation** — tool id, version, arguments hash, principal and workspace must all match; a denied approval is terminal.
4. **Redemption is atomic and one-shot** — `vet_in_tx` runs in the same transaction as the dispatch marker; a second redemption fails.
5. **Sandbox fails closed** — an unsupported profile returns `SandboxError::Unsupported`; `FullAccess` requires explicit configuration; OS isolation is only claimed when the mechanism is actually in the plan.
6. **No mechanics** — no `windows_sys`, no filesystem implementation, no process creation in this crate. Enforced by `tests/architecture/forbidden_imports.rs` and the workspace dependency policy.

## Dependency position

```text
wind-kernel + wind-protocol + wind-tooling
        ▲
        │  (semantics)
   wind-security
        ▲                         wind-platform
        │  read by                     ▲  probes/mechanics
adapters/wind-adapters/src/tools   platform/wind-platform
(runtime injects probes at composition)
```

Policy/approval contracts are owned by this crate since P11 (`policy::contract`,
`approval::contract`). P13 removed the `wind-contracts` bridge and moved the
approval port + rows here (`ports/approval_store.rs`, `approval/rows.rs`);
`SqliteApprovalStore` lives in `wind-adapters`. `sandbox` has no persistence.

## Tests

| Evidence | File |
|---|---|
| Policy precedence, hard constraints, reproducibility | `tests/policy.rs` |
| Sandbox fail-closed, explicit opt-in, capability derivation | `tests/sandbox_preflight.rs` |
| Approval binding, tampering, expiry, one-shot, concurrent decisions | `adapters/wind-adapters/tests/approval_flow.rs` |
| Webhook/tool-pipeline integration (protected paths, ASK flow) | `adapters/wind-adapters/tests/tool_pipeline.rs` |

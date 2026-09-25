# Security Boundaries

## Python Intelligence Boundary

```text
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
```

## Model Provider Boundary

```text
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
```

## Plugin Boundary

```text
Plugin
        │
        ▼
wind-integration-host::gate      (grant + resource lease)
        │
        ▼
Policy
```

## MCP Server Boundary

```text
MCP Server
        │
        ▼
wind-integration-mcp             (protocol.rs + adapter.rs)
        │
        ▼
Policy
```

## Sandbox Boundary

```text
Tool Operation
      │
      ▼
wind-security::sandbox::preflight        (fail-closed capability check)
      │
      ▼
wind-platform::process::sandbox          (Win32 AppContainer / Job Object)
      │
      ▼
wind-platform::os::windows::job          (containment + cleanup)
```

## Where the pipeline lives

| Stage | Module |
|---|---|
| Grant / resource lease | `runtime/security/wind-security/src/grants/contract.rs`, `runtime/workspace/wind-workspace/src/resources/lease.rs` |
| Policy decision | `runtime/security/wind-security/src/policy/engine.rs` |
| Approval lifecycle | `runtime/security/wind-security/src/approval/` |
| Capability broker (file/process/network/audit) | `runtime/security/wind-security/src/broker/` |
| Sandbox preflight | `runtime/security/wind-security/src/sandbox/preflight.rs` |
| Secret store | `infrastructure/adapters/wind-adapters/src/secrets/` |
| Log redaction | `infrastructure/platform/wind-platform/src/observability/redact.rs` |
| Credential masking | `runtime/security/wind-security/tests/credential_masking.rs` |

Chi tiết: [security-boundary.md](architecture/security-boundary.md),
[beta-trust-boundaries.md](architecture/beta-trust-boundaries.md).

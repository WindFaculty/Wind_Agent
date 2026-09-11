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
Plugin Boundary
        │
        ▼
Policy
```

## MCP Server Boundary

```text
MCP Server
        │
        ▼
MCP Boundary
        │
        ▼
Policy
```

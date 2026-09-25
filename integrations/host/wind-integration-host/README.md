# wind-integration-host

The single execution gate and plugin host (WA05.P2). Every integration call
goes through `ExecutionGate`; there is no API to reach an adapter directly.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Gate pipeline and phases | `src/gate.rs` |
| Operation/receipt store port | `src/store.rs` |
| Plugin manifest, lazy start, crash state | `src/plugin.rs` |
| Framed RPC transport and limits | `src/transport.rs` |
| Host dispatch surface | `src/host.rs` |
| In-process/out-of-process plugin health | `src/process_plugin.rs` |
| Plugin launch spec | `src/launcher.rs` |
| Client side of the framed RPC | `src/rpc.rs` |
| Fault injection points for tests | `src/fault.rs` |

## Pipeline

```text
validate -> persist -> resolve identity -> authorize -> lease -> revalidate
-> PREPARED/DISPATCHING -> invoke -> receipt -> verify -> evidence -> invalidate
```

A failure still persists a receipt and releases the lease (except a long-running
effect, which keeps its occupancy). A crashed plugin is marked unhealthy; the
host survives and restarts it lazily on the next dispatch.

## Test entrypoint

```powershell
cargo test -p wind-integration-host --locked
```

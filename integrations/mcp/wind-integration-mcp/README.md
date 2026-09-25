# wind-integration-mcp

MCP integration slice (WA05.P2.T5): validate the protocol version and every
tool schema at deployment, then route calls through the same execution gate as
every other integration. There is no direct path from a planner/renderer to the
MCP server.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Adapter over the MCP port | `src/adapter.rs` |
| Deployment manifest and schema validation | `src/protocol.rs` |
| Deterministic fixture server | `src/fixture.rs` |

## Compatibility matrix

| Protocol | Status |
|---|---|
| MCP protocol v1 (fixture server) | supported, tested |
| external MCP servers | schema/protocol validated at deployment |

## Test entrypoint

```powershell
cargo test -p wind-integration-mcp --locked
```

# wind-integration-vscode

VS Code bridge (WP05, AC08): a minimal extension command allowlist over a
`VscodeBridge` port. `open_file`/`reveal_range`/`select_text`/`get_diagnostics`
are read-only; `apply_edits`/`save_document` carry the buffer revision they were
planned against and are refused with `BUFFER_CONFLICT` when the user changed the
buffer, so the agent never overwrites a dirty editor.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Tools and dispatch | `src/adapter.rs` |
| Bridge port, allowlist and buffer vocabulary | `src/bridge.rs` |
| Presentation worktree and step rehearsal | `src/presentation.rs` |
| Deterministic fixture editor | `src/fixture.rs` |

## Compatibility matrix

| Backend | Status |
|---|---|
| fixture (offline, in-memory editor) | supported, tested |
| real VS Code extension | not implemented; extension package follow-up |

## Test entrypoint

```powershell
cargo test -p wind-integration-vscode --locked
```

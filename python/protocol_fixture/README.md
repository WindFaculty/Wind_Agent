# Protocol fixture worker (G01)

Fixture tooling cho IPC Rust <-> Python (ADR-009). **Không phải** production
intelligence worker.

* stdout: JSON-RPC 2.0 newline-delimited, không log.
* stderr: log/diagnostics.
* methods: `handshake`, `health`, `create_plan`, `shutdown`.
* worker không nhận credential, DB path hay quyền shell.

Chạy:

```powershell
python -m protocol_fixture.worker
```

Test:

```powershell
uv run pytest python/tests -q
```

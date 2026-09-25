# wind-integration-browser

Browser vertical slice (WA05.P3): navigate/observe/interact/download/submit over
a `BrowserBackend` port. The fixture backend models a server-side state oracle
so a lost submit response can be reconciled deterministically.

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Tools and dispatch | `src/adapter.rs` |
| Backend port and selector scope | `src/backend.rs` |
| Deterministic fixture + server oracle | `src/fixture.rs` |
| Observations and payloads | `src/observation.rs` |
| Download path scope and receipt | `src/download.rs` |
| Edge profile ownership / session survival | `src/profile.rs` |
| Untrusted text and secret redaction | `src/security.rs` |
| Submit reconciliation | `src/reconcile.rs` |

## Compatibility matrix

| Backend | Status |
|---|---|
| fixture (offline, oracle-backed) | supported, tested |
| CDP/Playwright (real browser) | not implemented; adapter follow-up |

## Test entrypoint

```powershell
cargo test -p wind-integration-browser --locked
```

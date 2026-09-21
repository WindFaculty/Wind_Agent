# wind-integration-desktop

Windows desktop vertical slice (WA05.P4): an accessibility/API bridge first,
with an explicitly guarded coordinate fallback. The fixture application
("WindPad") models open -> edit -> save -> reopen/verify and the fail-closed
states (hung, closed, protected/UAC).

## IF YOU NEED TO CHANGE

| Area | Path |
|---|---|
| Tools and dispatch | `src/adapter.rs` |
| Bridge port and window identity | `src/bridge.rs` |
| Deterministic fixture app | `src/fixture.rs` |
| Guarded coordinate fallback | `src/fallback.rs` |
| Single interaction lease & takeover | `src/lease.rs` |
| Observations and payloads | `src/observation.rs` |

## Compatibility matrix

| Backend | Status |
|---|---|
| fixture (`WindPad`) | supported, tested |
| UI Automation bridge | not implemented; adapter follow-up |
| raw coordinates | supported only as a guarded fallback |

## Test entrypoint

```powershell
cargo test -p wind-integration-desktop --locked
```

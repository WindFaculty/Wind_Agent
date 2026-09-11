# Architecture fixtures

`metadata.valid.json` and `metadata.violation.json` are synthetic
`cargo metadata --format-version 1 --no-deps` documents used to prove that the
dependency checker (G01-09, DEP-002) detects forbidden edges, forbidden
external crates and missing policies without touching the real workspace.

| Fixture | Expected |
|---|---|
| `metadata.valid.json` | checker PASS |
| `metadata.violation.json` | checker FAIL with `wind-domain -> rusqlite`, `wind-contracts -> wind-storage`, `wind-cli -> rusqlite` |

Run:

```powershell
cargo run -p wind-cli -- deps check --metadata tests/architecture/metadata.violation.json
```

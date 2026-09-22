# P03 handover — production integration dispatch and durable receipts

- **Phase**: P03 (plan `WindAgent_Completion_Plan_Real_Acceptance_v3.md` §7)
- **Run ID**: `20260922T164235Z-bb07246`
- **Source base SHA**: `3d2f43ea472c83840fd3ef292243b6cee8369ef5`
- **Candidate SHA**: `bb07246ff5d4e62d58cdb9ee46d6ee718046ce67`
- **Candidate branch**: `integration/p00-baseline`
- **Candidate dirty state**: clean (only untracked `artifacts/product-completion/P03/`)
- **Verdict**: `PASS` — A01–A06 and the full regression passed on the candidate SHA.

## 1. Production changes in P03

| Change | Path | Type |
|---|---|---|
| Durable integration dispatch + receipts | `adapters/wind-adapters/src/persistence/integration.rs`, `migrations/sqlite/0009_integration_dispatch.sql` | persistence |
| Framed plugin RPC (size cap, correlation, schema version) | `integrations/wind-integration-sdk/src/rpc.rs`, `integrations/wind-integration-host/src/rpc.rs` | protocol |
| Plugin process launcher: digest pin, handshake, watchdog, tree cleanup | `integrations/wind-integration-host/src/{launcher,process_plugin}.rs`, `platform/wind-platform/src/os/windows/job.rs` | native |
| Blender plugin binary and tool surface | `integrations/wind-integration-blender/src/bin/wind-blender-plugin.rs` | capability |
| Composition root registration + control method | `runtime/wind-runtime/src/composition/integrations.rs`, `runtime/wind-runtime/src/control/integration.rs`, `protocol/wind-protocol/src/control.rs` | wiring |
| Host process E2E acceptance | `tests/system/p03_integration_dispatch.rs` | test |

## 2. Acceptance results

| ID | Attribute | Expected | Actual | Verdict | Evidence |
|---|---|---|---|---|---|
| P03-A01 | PROCESS + NATIVE | Real host → real Blender import/export, durable operation/receipt | Plugin HEALTHY (Blender 4.5), operation and receipt persisted | PASS | `runner/p03-native-acceptance/stdout.log` |
| P03-A02 | PROCESS | Kill after effect, before receipt; restart reconciles by output/hash | Reconciled from durable intent; no replay | PASS | same |
| P03-A03 | PROCESS | Wrong digest/protocol/oversize/malformed rejected; host healthy | Four typed UNAVAILABLE rejections; host stayed up | PASS | same |
| P03-A04 | PROCESS | Hung child + grandchild cleaned; no success receipt | Timeout at 3 s → EFFECT_UNKNOWN_REQUIRES_RECONCILE, tree cleaned | PASS | same |
| P03-A05 | PROCESS | One writer; stale owner fenced | Lease/generation fence held | PASS | same |
| P03-A06 | PROCESS | Removed plugin → capability unavailable, no fixture fallback | UNAVAILABLE with typed error | PASS | same |
| P03-REG-FULL | PROCESS | Full regression clean | 1861 passed, 0 failed, 7 ignored (live tests + 1 doctest) | PASS | `runner/p03-full-regression-final/*` |

## 3. Test totals

| Suite | Result |
|---|---|
| `cargo test -p wind-host --test p03_integration_dispatch --locked` | 6 passed, 0 failed, 0 ignored (19.24 s) |
| `cargo test --workspace --locked --all-features` | 1861 passed, 0 failed, 7 ignored |
| Timeouts | none; A04's 3 s adapter timeout is a deliberate fault, not a suite timeout |
| Not run | 6 `#[ignore]` live-provider tests (`BLOCKED_EXTERNAL`: no key needed at P03 scope) and 1 ignored doctest |

## 4. Artifact inventory (which executable executed each operation)

| Operation | Executable | Identity |
|---|---|---|
| Control plane, dispatch, reconcile, lease fencing | `wind-host.exe` | SHA-256 `6C43D134…3E6DF7`, pid + generation in host log |
| Blender import/export/inspect | `wind-blender-plugin.exe` → `blender.exe` 4.5.12 LTS | plugin SHA-256 pinned per workspace (`3ABFCAB4…5F3F53FB` in this build); plugin pid reported in capability status |

## 5. Reproduce

```powershell
# Native acceptance (real host + plugin + Blender)
rtk proxy cargo test -p wind-host --test p03_integration_dispatch --locked -- --nocapture

# Full regression
rtk proxy cargo test --workspace --locked --all-features
```

Runner wrappers and raw logs: `artifacts/product-completion/P03/runner/`.

## 6. Defects

See `defects.md`. Only one intermediate-run issue (stale generated schema), fixed before the candidate commit.

## 7. Known limitations

- P03 accepts the Blender dispatch path; the broader asset/render scope (Unreal, GPU admission, Meshy) remains P10.
- The `NEEDS_RECONCILIATION` outcome is fail-closed; manual reconciliation UX is out of P03 scope.
- Evidence for the intermediate failed rerun is kept (not deleted) to preserve history.

## 8. Decision

**P03 PASS. P04 is unlocked.** Candidate source `bb07246` is committed; this evidence publication is a separate commit.

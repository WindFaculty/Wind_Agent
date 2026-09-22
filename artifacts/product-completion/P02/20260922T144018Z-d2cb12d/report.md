# P02 handover — provider live, credential and durable budget

- **Run ID:** `20260922T144018Z-d2cb12d`
- **Candidate:** `466df5e` on `integration/p00-baseline`
- **Verdict:** **PASS** — A01–A09 all executed, none blocked.

## Outcome

The production host and router now use a live model through the real control
plane and provider path, keep credentials in the Windows Credential Manager,
and cannot lose or overspend a budget reservation across crashes. The
supported live matrix was verified by probes rather than inferred from model
names.

| Scope | Result |
|---|---:|
| P02 process/live acceptance | 9/9 PASS |
| Full `wind-router` suite | 143 passed, 0 failed, 3 ignored (live) |
| Affected regression | 609 passed, 0 failed across 9 suites (752 with the full router suite) |
| Live model | `openrouter/nex-agi/nex-n2.5-pro:free` (text/streaming/tools) |
| Cost | provider-reported `cost_usd = 0.0` (free model) |

## Production changes

- **Durable budget ledger** (`budget_journal.rs`, `budget.rs`,
  `persistence/schema.rs`): `router_budget_reservations` persists
  `Held`/`Settled`/`Unknown`; admission is one atomic `BEGIN IMMEDIATE`
  transaction computed from durable state (shared authority for stable/beta);
  settlement is idempotent; a crashed process's holds recover as conservative
  `Unknown` upper bounds; a provider outcome without a price stays `Unknown`
  instead of inventing a settled amount.
- **Router fault points** (`fault.rs`): `budget_after_reserve`,
  `budget_before_settle`, `budget_after_settle`, inert unless
  `WIND_ROUTER_FAULT_POINT` is set in a test harness.
- **Quota scope** (`quota_scope.rs`, `credential_config.rs`, `pool.rs`):
  `quota_group` is parsed as `family[:account[:project[:key]]]` and validated;
  same canonical scope shares one limiter; the pool policy is reloadable.
- **Policy revision** (`router.rs`, `state.rs`, `persistence.rs`, `http.rs`,
  `production.rs`): the effective revision is pinned per admission in
  `router_request_policy`, exposed on request status and `GET /v1/meta`;
  `POST /v1/admin/reload` re-reads and revalidates the config file and applies
  the quota/budget policy to future admissions.
- **Single cooldown authority** (`production.rs` `reliability_policy`): the
  embedded gateway derives rate-limit/auth cooldowns from the router quota
  layer, so it can no longer veto a router retry with its own longer cooldown.
- **Credential production path** (`protocol/wind-protocol/src/control.rs`,
  `control/handler.rs`, `control/client.rs`, `apps/host/src/lib.rs`):
  `credential_put` / `credential_status` / `credential_delete` over the named
  pipe; the value is write-only and never echoed; startup resolves every
  configured reference and logs only instance id + scheme.
- **No environment fallback for `secret://`** (`secrets/store.rs`): durable
  OS-store guarantees are not silently overridden by ambient variables.

Items 3 (stream parsing) and 4 (empty-completion taxonomy) were verified as
existing production behaviour instead of being rewritten: A03 replays a live
capture through the real adapter (reasoning separate from content, fragmented
tool arguments reassembled, cancelled stream terminal), and the
`g04_stabilization` regression covers the host-level empty/reasoning-only/
truncated taxonomy with bounded nudges.

## Acceptance

| ID | Attribute | Verdict | Evidence |
|---|---|---|---|
| P02-A01 live host coding + verifier | LIVE | PASS | `logs/p02_a01_live_host_coding.log` |
| P02-A02 credential durable + live task after restart | PROCESS + LIVE | PASS | `logs/p02_credential_offline.log`, `logs/p02_a02_live_credential.log` |
| P02-A03 captured stream replay + cancelled stream | PROCESS | PASS | `outputs/captured-stream-live.sse`, `fixtures/p02/captured-stream.sse`, `logs/p02_router_acceptance.log` |
| P02-A04 429→200 retry, cancel while waiting | PROCESS | PASS | `logs/p02_router_acceptance.log` |
| P02-A05 401/403/400 + empty completion | PROCESS | PASS | `logs/p02_router_acceptance.log`, `logs/wind-runtime.log` |
| P02-A06 crash at reserve / before settle / after settle | PROCESS | PASS | `logs/p02_router_acceptance.log` |
| P02-A07 stable/beta shared cap | PROCESS + CONTRACT | PASS | `logs/p02_router_acceptance.log` |
| P02-A08 shared quota scope + reload revision pinning | PROCESS + CONTRACT | PASS | `logs/p02_router_acceptance.log` |
| P02-A09 live capability probes | LIVE | PASS | `outputs/live-probes.json`, `logs/p02_a09_live_probes.log` |

Probe verdicts for the supported model: **text supported, streaming
supported, tools supported, vision not advertised**. The report file contains
provider usage (`input_tokens`, `output_tokens`, `cost_usd`) and the raw error
evidence of the earlier expired-key attempt.

## Reproduce

```powershell
# Offline acceptance
cargo test -p wind-router --test p02_budget_durability --test p02_budget_crash `
  --test p02_provider_process --test p02_quota_scope --locked
cargo test -p wind-host --test p02_credential_durability --locked
cargo test -p wind-host --test p01_execution_lifecycle --locked -- --test-threads=1
cargo test -p wind-architecture-tests --locked

# Live acceptance (OPENROUTER_API_KEY from the environment)
$env:WIND_LIVE_MODEL = "openrouter/nex-agi/nex-n2.5-pro:free"
cargo test -p wind-router --test p02_live_probes --locked -- --ignored --exact `
  p02_a09_live_capability_probes_write_a_report --nocapture
cargo test -p wind-host --test wp03_goal_deliverable --locked -- --ignored --exact `
  fx01_live_host_model_edits_workspace_and_passes_verifier --nocapture
cargo test -p wind-host --test p02_credential_durability --locked -- --ignored --exact `
  p02_a02_live_task_uses_os_store_credential_across_restart --nocapture
```

## Defects

See `defects.md`: D1 P01 dependency-policy debt (fixed), D2 env fallback for
`secret://` (fixed), D3 gateway/pool cooldown mismatch (fixed), D4 file-size
overrun (fixed by extraction). Observational: expired key at first, one 525 and
one mid-stream 504 from the free upstream (capture retries).

## Known limitations and external prerequisites

- Google wire path remains unimplemented and is excluded from the supported
  matrix (scope decision, not a PASS).
- Vision is not advertised for the probed model and was not claimed.
- The router configuration is read once at startup; `POST /v1/admin/reload`
  re-reads it on demand and applies quota/budget policy to future admissions.
  Provider instance/topology changes still require a restart and are not
  claimed as hot-reloaded.
- The paid fallback `xiaomi/mimo-v2.6-flash` is authorized in probe configs but
  unused; no paid spend occurred.

## Decision

**P02 PASS. P03 is unlocked.** Source candidate `466df5e` is committed; this
evidence publication is kept separate from the production-source commit.

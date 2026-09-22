# P02 defects and decisions

## D1 — P01 introduced a dependency-policy violation (regression caught it)

- **Symptom:** `cargo test -p wind-architecture-tests` failed with
  `wind-host -> wind-fixtures (forbidden internal edge)`.
- **Root cause:** commit `d2cb12d` (P01) added `wind-fixtures` to
  `apps/host` dev-dependencies for the acceptance suites but did not extend the
  `wind-host` dependency policy in `apps/cli/src/deps.rs`.
- **Fix:** `wind-fixtures` added to the `wind-host` allowed internal list with
  the existing comment updated (`p01`, `p02` suites).
- **Regression:** `cargo test -p wind-architecture-tests --locked` (16 passed).

## D2 — `secret://` could silently resolve from the environment

- **Symptom:** `LayeredSecretStore` fell back to an ambient environment
  variable when the OS credential store had no entry, even for an explicit
  `secret://name` reference.
- **Impact:** A02's durable OS-store guarantee was unverifiable, and a missing
  credential could silently shadow from a stray environment variable.
- **Fix:** `secret://` and bare names resolve from the Windows Credential
  Manager only; `env://` remains the explicit environment scheme.
- **Regression:** `secret_refs_never_fall_back_to_the_environment`
  (wind-adapters, Windows-gated).

## D3 — embedded gateway route cooldown overrode the configured quota policy

- **Symptom:** after a 429, the router's retry was rejected locally with
  `provider routes exhausted: every compatible route failed or is cooling
  down` because the embedded `wind-model` gateway kept its own default 30s
  rate-limit cooldown while the pool used the configured `Retry-After`.
- **Root cause:** two cooldown authorities (gateway health policy and
  credential pool) with different clamps.
- **Fix:** `reliability_policy` now derives the embedded gateway's
  rate-limit/auth cooldowns from the router `quota` layer (single authority),
  so when the pool says a key is eligible the gateway route is eligible too.
- **Regression:** `p02_a04_rate_limit_then_success_retries_within_policy`.

## D4 — `pool.rs` exceeded the 1000 LOC architecture ceiling

- **Symptom:** `production_file_sizes_respect_policy` failed after the quota
  scope addition (`pool.rs` 1121 LOC).
- **Fix:** credential vocabulary extracted to `credential_config.rs`, scope to
  `quota_scope.rs`; `pool.rs` back to 927 LOC. No behaviour change.

## Observations (not defects)

- `OPENROUTER_API_KEY` in the original environment was **expired**
  (401 `API key expired`). Evidence was recorded (A09 first attempt,
  `outputs/live-probes.json` from the first run under `20260922T104800Z`), then
  the user supplied a valid key (verified through `GET /api/v1/key`:
  limit $5, free-model daily requests 1000 remaining). No key value is stored
  anywhere in the repository.
- The free upstream returned one Cloudflare 525 and one mid-stream 504 during
  capture attempts. The capture harness retries and accepts only a clean
  `[DONE]` stream; the final capture is clean.

## Scope decisions

- **Google wire path stays unimplemented** (plan item 9: "nếu chưa, giữ
  unavailable và chưa đóng phần Google"). `provider = "google"` is still
  rejected at build time and Google is not part of the supported matrix.
- **Vision is not advertised** for the probed model; A09 records
  `not_advertised` and no vision claim is made.
- The paid fallback `xiaomi/mimo-v2.6-flash` is authorized in the probe config
  but was not dispatched; all live acceptance ran on the free model.

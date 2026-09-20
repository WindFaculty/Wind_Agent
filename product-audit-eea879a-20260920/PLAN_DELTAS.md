# PLAN_DELTAS — Adjustments to WP01–WP14 after WP00 audit

Audit baseline `eea879a`. These deltas are grounded in `FINDINGS.md` (FND-01..FND-09), `RUNTIME_WIRING.md`, `CAPABILITY_MATRIX.csv` and `TEST_EVIDENCE.jsonl`. No week estimates are derived from LOC (plan §11.3).

---

## 0. What the audit changed

The plan's own hypothesis (§2.2) that "capabilities live in dev-dependencies" is **confirmed exactly** (FND-01). The bigger structural facts the plan did not yet state:

1. **The desktop/control path cannot execute a coding goal at all** (FND-02) — not merely "unproven". `CodingLoop` runs only from the CLI. This makes WP03 the true M1 critical path, ahead of any UI work (WP04).
2. **The host is single-client** (FND-03) — control responsiveness under a running task is a correctness gap, not a tuning gap.
3. **No real native backend exists for any of browser/desktop/capture/unreal/unity**; all are `fixture_only`. This is expected but confirms WP05/06/09/10/11 start from zero, not from an adapter.
4. **Meshy/Blender/VS Code are wholly absent** (FND-09), so WP05/09/10 are greenfield crates.
5. **Old 168-case evidence is bound to `219a365`, the parent of the baseline** (provenance gap), and contains 33 exit-0/0-test attempts — it cannot be used as baseline acceptance for `eea879a`.

## 1. Revised dependency order

The plan's order (WP00→WP01→WP02→WP03→…) holds, but with these dependency corrections:

| Phase | Plan dependency | Audit correction |
|---|---|---|
| WP01 | WP00 | Unchanged. Note: "baseline = technical baseline only; no usable GUI app exists" (desktop is a contract shell). Record this explicitly. |
| WP02 | WP00; WP01 for secret/budget | Unchanged, but must first resolve FND-08 (multi-instance provider identity) before any role-model live probe. |
| WP03 | WP00–02 | **Promoted as the M1 gate.** Must fix FND-01 (production registration), FND-02 (goal submission control method), FND-03 (bounded multi-client), FND-04 (digest+durable idempotency), FND-06 (OS plugin launcher). |
| WP04 | WP03 | Unchanged, but WP04 is UI on top of a working WP03; do not start before AC01 passes on the control path. |
| WP05 | WP03–04 | Unchanged. Greenfield: new `wind-integration-vscode` crate + Edge backend; fix FND-07 `Type`-content contract first. |
| WP06 | WP01, WP03; UI WP04 | Unchanged. External decode oracle (FFmpeg 8.1.2 + h264_nvenc) is available on this machine; use it. Replace WSEG in the production media path (FND-05). |
| WP07 | WP05–06 | Unchanged. |
| WP08 | WP03–07 | Unchanged. No scheduler crate currently exists; WP08 is greenfield. |
| WP09 | WP02–03 | Greenfield Meshy crate (FND-09). |
| WP10 | WP05, WP09 or local asset | Greenfield Blender crate; Blender 4.5 is installed for probing. |
| WP11 | WP10; WP08 unattended | **BLOCKED_EXTERNAL** on this machine: Unreal is not installed and no Unreal integration exists. Must install/pin Unreal before WP11 acceptance. |
| WP12 | WP01, WP07–08 | Unchanged, but note memory/skills/evolution are dev-dep-only today (FND-01) and need production registration. |
| WP13 | WP05, WP10; after FILM | Unity not installed; BLOCKED_EXTERNAL until installed. |
| WP14 | WP07–08, WP11–12 | Unchanged. |

## 2. WP01 additions (foundation)

- Declare the **old campaign SHA mismatch** in the release manifest: baseline builds must be tagged `eea879a`, and the `219a365` artifacts must not be cited as baseline acceptance.
- Because no usable GUI app exists yet, WP01's "stable product ready" must be **withheld**; record "technical baseline".

## 3. WP02 additions (providers)

- Split **provider identity / instance / model / credential / quota group** before live probe (FND-08). The current `duplicate provider` check keyed on `provider.provider` blocks 4 xKiro models as separate instances.
- All four required model IDs remain **UNKNOWN** capability; probe text/tools/stream/image before assigning roles (plan §6.1).
- Keep paid Google off until project/tier/billing policy is supplied (plan §6.2).

## 4. WP03 additions (goal → deliverable) — highest priority change

New acceptance items, mapped to findings:

| New item | Finding | Acceptance |
|---|---|---|
| Typed goal submission on the control plane that reaches `CodingLoop` | FND-02 | App/CLI can submit a goal and get a patch + independent test (AC01). |
| Bounded multi-client control servicing | FND-03 | Two live clients: client B health/cancel answers within SLO while A holds a task (AC03). |
| Idempotency with request digest + conflict + durable store | FND-04 | Same key/different payload → conflict, not cached success; survives restart (AC02). |
| Production registration of integration host | FND-01 | Integration host is a normal dependency / process protocol, not a dev-dep. |
| Concrete plugin launcher | FND-06 | Real spawn, bounded RPC, handshake/version/capability check, PID/start identity, crash/liveness, cleanup (AC07). |

## 5. WP05/06/09/10/11 delta notes

- **WP05:** first fix `BrowserBackend::interact` to carry text, and define download policy/lease/receipt (FND-07); add a real Edge backend (persistent user-data dir, manual first login).
- **WP06:** delete WSEG from the production media path (keep only for unit tests if desired); use standard segments decodable by FFmpeg 8.1.2; add disk reserve (C: has 36.7 GB free); verify 1080p60 with the NVENC path proved in this audit.
- **WP09/10:** create new crates; Meshy live acceptance stays BLOCKED_EXTERNAL until credits/credential reference exist.
- **WP11:** do not start acceptance until Unreal is installed and pinned; the current repo has only a fixture crate.

## 6. Data still required (unchanged from plan §12, plus)

| Data | Blocker |
|---|---|
| Google project/tier/RPM/TPM/RPD/billing | Google live |
| xKiro endpoint/catalog/pricing/quota | Paid/model live |
| Meshy credit balance | Live Meshy |
| Unreal install + version | WP11 |
| Unity install + version | WP13 |
| True per-monitor capture surface (physical vs logical) | WP06 profile acceptance |

## 7. First implementation task after audit

**WP03-T01 (proposed): typed goal submission on the control plane.**
- Owner: `runtime/wind-runtime/src/control` + `protocol/wind-protocol`.
- Baseline: `eea879a`.
- Observed facts: `handler.rs:117` drops `goal`; `ControlMethod` has no turn method; `facade/agents.rs:213` is CLI-only.
- Acceptance: new control method submits goal text; the host executes `CodingLoop`; a sandbox patch + independent test is returned. Negative case: malformed/empty goal rejected. Recovery: kill host after a tool effect then resume does not replay the effect.
- Do not promote stable; Khoa decides on the tested artifact.

## 8. Stop conditions

- If provider capability (tools/vision/stream) cannot be verified within budget → record model role as UNKNOWN, do not substitute a scripted backend silently (plan WP02 §8).
- If Unreal/Unity cannot be installed → WP11/WP13 stay BLOCKED_EXTERNAL; continue COURSE (WP05–07) independently.
- Do not use the 168-case campaign as any new gate's evidence.

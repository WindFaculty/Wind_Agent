# tools/e23 — PH23 acceptance preparation

Offline helper scripts for the PH23 acceptance run (E23, E14, E15, E18):

| File | Role |
|---|---|
| `prepare_repo.py` | Creates the deterministic `e23-notes` fixture git repo (stdlib Python, offline unittest, `.e23-fail-once` marker). |
| `mock_provider.py` | Loopback OpenAI-chat mock provider (scenarios `e14`, `e15`, `e18`) for deterministic desktop/headless runs. No real network/model. |
| `driver.py` | Framed JSON-RPC driver: `prepare`, `mock-profile`, `e14`, `e15`, `e18` (mock provider + headless host) and `e23` (real free models, owner-run). |
| `e23lib.py` | Runtime-host stdio client, profile writers, polling helpers. |
| `redact.py` | Secret redaction for evidence files (`wao_`, `sk-`, Bearer, sensitive keys…). |
| `test_e23.py` | Offline unit tests (loopback mock provider, prepare repo, redaction, RPC framing, optional host integration when `WINDAGENT_HOST_BIN` is set). |
| `OWNER_CHECKLIST.md` | Short manual checklist for the owner (E14/E15/E18 CDP screenshots, F13 manual OpenCode, E23 real run, check/test/benchmark). |

Quick start:

```powershell
python -I tools/e23/prepare_repo.py --out D:\data\agent-research\orca\out\ph23-evidence\repo-e23 --force --run-tests
cargo build -p windagent-runtime-host   # host binary used by the drivers
python -I tools/e23/driver.py e14 --host-bin target\debug\windagent-runtime-host.exe --out D:\data\agent-research\orca\out\ph23-evidence\e14-driver --force
python -I tools/e23/test_e23.py
```

E23 defaults coordinator + internal worker to the catalog id
`openrouter/recursive/flint-v1.1:free` (Flint v1.1 free); OpenCode workers need
`--external-model` with the exact id OpenCode reports (the repo
catalog/gateway has no `opencode/...` model id; e.g. `opencode/flint-v1.1-free`).
The benchmark is SWE-bench Lite 26 clean tasks, WindAgent only, threshold
≥ 18/26 (see `OWNER_CHECKLIST.md` section 6).

E14/E15/E18 never open a window and never call a real model: they start
`mock_provider.py` on loopback 127.0.0.1, create a throwaway profile under the
evidence directory and drive `windagent-runtime-host` over stdio JSON-RPC.
The desktop/CDP screenshots remain owner-run (see `OWNER_CHECKLIST.md`).
E23 needs PH13 (external OpenCode worker) and real free-model credentials in
the owner profile; it is not part of CI.

# Capability-retention benchmark (SWE-bench Lite, offline)

Measures how much of a model's coding ability survives when WindAgent is the harness. The same
model solves the same SWE-bench Lite tasks twice: through WindAgent (`windagent`) and through a
minimal tool loop (`direct`). Retention = WindAgent resolved ÷ direct resolved on the same set.
Design: `docs/G5/agent-quality-m3a.html#DES-G5-214`; results: `docs/G5/baseline-swebench.html`.

## Files

| File | Role |
|---|---|
| `swe.py` | `validate` / `prepare` / `eval` / `prompt` for one instance; no model calls |
| `run.py` | Runs instances × one model × one harness, evaluates, appends `results.jsonl` |
| `direct_agent.py` | The minimal direct harness (OpenAI-compatible chat completions) |
| `report.py` | Per-instance table and retention; `--wa=<label>` picks a WindAgent run, `--exclude=` drops instances |
| `netcheck.py` | Contamination check: lists agent commands that tried the network and whether they got data |
| `sympy27.txt` | The 27 validated sympy instances used for the M3a baseline |
| `crates/runtime-host/tests/bench_swebench.rs` | WindAgent side: one task through the real host (ignored test) |

## Data directory (`SWE_BENCH_HOME`)

Nothing large lives in the repo. Point `SWE_BENCH_HOME` at a directory holding `config.json`:

```json
{
  "lite": "D:/data/swe/lite.json",
  "repos": { "sympy/sympy": "D:/data/swe/repos/sympy", "psf/requests": "D:/data/swe/repos/requests" },
  "pythons": { "sympy/sympy": "D:/data/swe/.venv-sympy/Scripts/python.exe" }
}
```

- `lite`: the SWE-bench Lite rows as a JSON array (fields `instance_id`, `repo`, `base_commit`,
  `patch`, `test_patch`, `FAIL_TO_PASS`, `PASS_TO_PASS`, `problem_statement`).
- `repos`: full clones of the upstream repositories (only used to export the base snapshot).
- `pythons`: an interpreter per repository with that repository's test dependencies installed.
  For sympy at these commits: Python 3.9, `mpmath==1.3.0`, `pytest`.

`validate`, `run.py` write `valid/`, `runs/`, `out/` and `results.jsonl` under `SWE_BENCH_HOME`.

## Integrity rules

- Each run starts from a fresh standalone git repository containing only the base snapshot
  (tag `swe-base`), so upstream history and fix commits are not reachable.
- Only instances whose effective FAIL_TO_PASS tests fail on the base commit and pass with the gold
  patch are used (`swe.py validate`); resolved = every effective FAIL_TO_PASS and PASS_TO_PASS
  test passes after the patch.
- No internet for the agent: WindAgent runs with `WINDAGENT_DISABLE_WEB_TOOLS=1`; both harnesses
  give commands a dead proxy (`HTTP(S)_PROXY=http://127.0.0.1:9`, `NO_PROXY` = model API hosts
  only) and `PIP_NO_INDEX=1`; the prompt forbids network use; `run.py` records network-looking
  `run_command` calls and any web/browser tool call in `meta.net_attempts` for review.
- Same prompt, temperature 0.2, 200 max steps, timeout per task for both harnesses; both nudge
  the model up to 3 times after an empty or truncated reply.
- The dead proxy is not a hard barrier: a model can clear the proxy variables inside its own
  command (seen on sympy__sympy-19254). Run `netcheck.py` on every batch and exclude any
  instance where a command received data; for publishable numbers, block outbound traffic for
  the agent's child processes at the OS level (firewall rule or a sandbox without network).

## Running

```powershell
$env:SWE_BENCH_HOME = "D:\data\swe\bench"
# validate once per instance
python -I tools/bench/swe.py validate sympy__sympy-20590
# build the WindAgent runner (prints the test binary path) and point run.py at it
cargo test -p windagent-runtime-host --test bench_swebench --no-run
$env:WA_SWE_TEST = "<path of bench_swebench-*.exe printed above>"
python -I tools/bench/run.py windagent openrouter/<model> (Get-Content tools/bench/sympy27.txt) --timeout 1500
python -I tools/bench/run.py direct openrouter/<model> (Get-Content tools/bench/sympy27.txt) --timeout 1500
```

Provider keys are read from Windows Credential Manager (`WindAgentV2.Dev/<provider>`), the same
entries the app uses. Existing `result.json` files are skipped, so a batch can be re-run after a
free-tier quota stop; a quota stop is never recorded as a model failure.

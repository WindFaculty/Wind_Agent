# 00 — Environment

- Date: 2026-09-13 (UTC+7)
- Repository: `D:\code_ca_nhan\WindAgent` (WindFaculty/Wind_Agent)
- Branch: `fix/g04-full-stabilization-before-g05`
- Baseline snapshot commit: `d17480e0bc515b9f39f49d30f60a3b3b037f7e03` (HEAD; not rewritten)
- Working tree: all stabilization changes **uncommitted** — 14 modified files (+866/−97), new `crates/wind-app/tests/g04_stabilization.rs` (514 lines, 7 tests), new `artifacts/g04-stabilization/`
- Machine: Windows 11 (NT 10.0.26200), Intel Core i7-14650HX, 31.6 GB RAM
- Toolchain: rustc 1.97.1, cargo 1.97.1, Python 3.11.15, OpenCode 1.18.30

## Benchmark setup

| Item | Value |
|---|---|
| Harness | `artifacts/g04-stabilization/harness.py` |
| Fixtures | 6 tasks: A-BUG-01/02/03, A-CTX-01, A-FEAT-02/04 (Rust/Python/TypeScript) |
| Grading | hidden grader + protected-file SHA-256 check + exit code, 900 s wall cap |
| Runs | baseline n=1/task; after & after_flash n=3/task (18 runs/arm) |
| Wind binary | `artifacts/g04-stabilization/bin/wind-after.exe` (frozen from working tree; `WIND_BIN` override) |
| Wind model | `kira/glm-5.3-flash` (catalog provider `kira`, KiraAI gateway) |
| OpenCode model (arm `after`) | `kira/glm-5.3-free` via `https://kiraai.vn/api/v1` (OpenAI-compatible) — user-requested arm |
| OpenCode model (arm `after_flash`) | `kira/glm-5.3-flash` via same endpoint — fair same-model arm |
| Baseline OpenCode model | `openrouter/z-ai/glm-5.3-flash` via OpenRouter |

## Credentials

- `OPENROUTER_API_KEY` — Wind runs + live smoke (never written to disk)
- `KIRA_API_KEY` — OpenCode runs; referenced in `opencode-config.json` as `{env:KIRA_API_KEY}`
- Harness redacts key material from captured stdout/stderr; artifact scan for both key prefixes is clean (invariant I19)

## Phase definitions

- `results/baseline/` — pre-fix, n=1/task (directional only)
- `results/after/` — post-fix: Wind `glm-5.3-flash` vs OpenCode `glm-5.3-free` (user-requested arm)
- `results/after_flash/` — post-fix: OpenCode `glm-5.3-flash` only; Wind comparator is `results/after/wind` (same binary/model) → **primary fair comparison**
- `archive/after-opencode-openrouter-glm-5.3-flash/` — archived 5 OpenCode runs made on OpenRouter before the KiraAI switch

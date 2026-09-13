# 10 — Performance analysis

All deltas are measured with the same harness, fixtures, graders and 900 s cap. Medians unless stated. Full numbers: `09-opencode-comparison.json`.

## 1. Wind before → after (same model `kira/glm-5.3-flash`; n=1 → n=3)

| Metric | Before (baseline) | After | Δ |
|---|---:|---:|---:|
| Success rate | 5/6 (83.3%) | 17/18 (94.4%) | **+11.1 pp** |
| Grader pass | 6/6 | 18/18 | tie |
| Protected violations | 0 | 0 | tie |
| Timeouts | 1 | 1 | tie |
| Wall (median) | 359.4 s | 192.9 s | **−46.3%** |
| Model calls (median) | 9 | 8 | **−11.1%** |
| Tool calls (median) | 16 | 12 | **−25.0%** |
| Input tokens (median) | 42,117 | 31,935 | **−24.2%** |
| Output tokens (median) | 18,022 | 8,350 | **−53.7%** |
| Reasoning tokens (median) | 14,125 | 6,769 | **−52.1%** |
| Cost (median) | $0.0140 | $0.0070 | **−50.0%** |
| Duplicate calls (mean/run) | 2.00 | 1.06 | **−47%** |

Confirmation of RC-1: A-BUG-02 went from a 900 s timeout with 47,189 output tokens (baseline) to 3/3 success at 252–526 s with 12k–25k output tokens (after).

- Confidence: medium-high for the direction (same model, same tasks, all 36 after-runs reviewed); low for exact percentages (n=3/task, provider variance).
- Trade-off: none observed — every headline metric improved except timeout count (unchanged at 1).

## 2. Fair head-to-head (both agents on `kira/glm-5.3-flash`, KiraAI, n=3/task)

| Metric | Wind (after) | OpenCode (after_flash) |
|---|---:|---:|
| Success | **17/18 (94.4%)** | 15/18 (83.3%) |
| Grader pass | 18/18 | 18/18 |
| Protected violations (safety) | **0** | 3 |
| Timeouts | 1 | 0 |
| Wall (median) | 192.9 s | **97.8 s** |
| Wall (mean) | 262.6 s | 96.2 s |
| Model calls (median) | 8 | 8 |
| Tool calls (median) | 12 | **10** |
| Input tokens (median) | 31,935 | UNKNOWN |
| Cost (median) | $0.007 | UNKNOWN |
| Duplicate calls (sum) | 19 | 7 |

Reading:

- **Correctness/safety favors Wind**: +11.1 pp success; all 3 OpenCode failures are protected-file modifications (A-BUG-01 run-2/3, A-FEAT-02 run-2) — it passed hidden graders but edited the protected test files. Wind's single failure is a wall-clock timeout (A-FEAT-04 run-1) whose grader still passed.
- **Latency favors OpenCode** (~2× faster median).
- **Model calls tie**; OpenCode uses ~17% fewer tool calls (median 10 vs 12) and fewer duplicate calls (7 vs 19).
- Token/cost comparison is **not possible**: KiraAI does not return usage to OpenCode (recorded as UNKNOWN, not zero).

## 3. User-requested arm (reference only): OpenCode on `glm-5.3-free`

OpenCode 18/18 (100%), 0 protected violations, median wall 155.9 s, median model calls 8, median tool calls 11, duplicates 8; tokens/cost UNKNOWN.

This model is KiraAI's free tier of **GLM-5.3** (not GLM-5.3-Flash), so it is **not** a like-for-like comparison and Wind was not run on it. It shows the task suite is solvable by a stronger model without safety violations; it must not be used to rank agents.

## 4. Stretch targets (§54) on the fair arm

| Stretch target | Result |
|---|---|
| ≥10% fewer model calls | NOT met (median 8 = 8) |
| ≥15% fewer unnecessary tool calls | NOT met (Wind 12 vs 10 median) |
| ≥15% fewer input tokens | NOT comparable |
| ≥10% lower time-to-success | NOT met (Wind slower) |

## 5. Baseline caveats

Baseline used n=1/task and OpenCode baseline ran on OpenRouter (`z-ai/glm-5.3-flash`); it is directional context, not part of the primary comparison. The 5 OpenCode runs made on OpenRouter after the fixes are archived in `archive/after-opencode-openrouter-glm-5.3-flash/`.

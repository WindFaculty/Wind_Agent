# P00 — WP ↔ FX ↔ Phase mapping and evidence index

- Run: `20260921T164636Z-ed8f01f`
- Base SHA: `ed8f01f07102d49e8f99c20b63dec6104814cfb0`
- Candidate branch: `integration/p00-baseline`
- Purpose: compatibility index between the historical work-package (WP) / finding (FX)
  conventions and the phase plan (`WindAgent_Completion_Plan_Real_Acceptance_v3.md`).
  Old evidence keeps its source and SHA; this document only indexes it. No old report was
  relabeled as new evidence.

## 1. WP ↔ FX ↔ Phase

| WP (product plan eea879a v1) | FX (assessment report) | New phase | P00 status |
|---|---|---|---|
| WP00 baseline audit + runner | FX00 | P00 | This run (partial gate: A01/A03/A04/A05 PASS, A02 pending) |
| WP01 stable/beta + artifact trust | FX17 (part) | P13B | Not started |
| WP02 provider/credential/quota/cost | FX02 | P02 | Not started |
| WP03 goal → deliverable | FX01 | P01 | Partially evidenced (see `docs/reports/FX01_Completion_Report.md`); P01 crash-window gates open |
| WP04 usable desktop app | FX04 | P04 | Not started |
| WP05 VS Code / Edge / desktop native | FX05, FX06, FX07 | P05, P06 | Not started |
| WP06 native recorder 1080p60 | FX08, FX09 | P07, P08 | Not started |
| WP07 lecture pipeline (COURSE) | FX10 | P09 | Not started |
| WP08 scheduler + long recovery | FX11 | P12 | Not started |
| WP09 Meshy API + asset store | FX12 | P10 | Not started; live BLOCKED_EXTERNAL per FX report |
| WP10 Blender native + interchange | FX13 | P10 | Not started |
| WP11 Unreal cinematic + FILM | FX14, FX15 | P10, P11 | Not started |
| WP12 memory/skill/beta evolution | FX17 | P13B | Not started |
| WP13 Unity native slice | FX16 | P13A | Not started; live BLOCKED_EXTERNAL per FX report |
| WP14 personal release + coding quality | FX18, FX19 | P14, P00 | Not started |
| — (no WP counterpart) | FX03 integration production dispatch | P03 | Not started |

Notes:

- `FX00` is consumed by P00 itself: the runner, full-suite verdict and baseline SHA work
  items in the plan §4 are the FX00 follow-up, not a separate phase.
- `FX18` is split: the full-regression verdict is a P00 output; installer/upgrade/rollback
  acceptance remains P14.
- `FX19` (coding parity evaluation) is P14A and was not evaluated in P00.

## 2. Old evidence index (source + SHA kept as-is)

| Evidence root | Convention | Content | SHA reference |
|---|---|---|---|
| `artifacts/evidence/g04/` | G04 acceptance | contract/process/e2e/crash-recovery logs | see `artifacts/evidence/g04/summary.json` |
| `artifacts/evidence/target-v1/WA00/` … `WA10/` | WA workstream runs | manifest + logs per run | run folder names carry the commit short SHA |
| `docs/development/phase-01` … `phase-36`, `docs/development/target-v1/` | G/WA phase reports | verdicts, unknowns, handovers | commit SHAs inline in each report |
| `docs/reports/FX01_Completion_Report.md` | FX01 report (new in working tree, committed at `43e2819`) | FX01 verdict and limits | baseline `ed8f01f` |
| `FX_Remediation_Assessment_Report.html` | FX00–FX19 assessment | per-FX status and gaps | audit of `eea879a` + working tree |

## 3. New phase evidence convention

```text
artifacts/product-completion/Pxx/<run-id>/
  manifest.json
  acceptance-results.json
  commands.jsonl
  defects.md
  report.md
  logs/
  outputs/
```

- `P00/20260921T164636Z-ed8f01f/` is the first run in this convention.
- A run is valid only for the candidate SHA recorded in `manifest.json`; PASS results from
  different SHAs are not combined.
- Old evidence is referenced by path/SHA, never copied and renamed.

## 4. P00 baseline deltas discovered (feed into later phases)

1. Migration checksums depended on checkout line endings (fixed in `0c0a2b1`); this was
   blocking every pre-existing database on a fresh Windows worktree.
2. The `e2e_06` cancel test, excluded from full-suite runs since WA02, passes 5/5 plus the
   full `g04_e2e` target on the candidate (see `acceptance-results.json`, P00-A03).
3. The production host dependency closure contains only a subset of integration crates;
   browser/desktop/vscode/mcp/research/unity/unreal/blender are dev-dependencies only
   (see `capability-matrix.md` §1.2). P03 must wire them before native gates can be claimed.

# Fast-worker benchmark (LiveCodeBench v6 and IFBench)

Plan: `docs/roadmap/fast-worker.html`. The bare arm is one call per problem, no tools, against
`recursive/flint-v1.1:free`; the WindAgent arm writes the same result files under another branch.

## Data (`FW_HOME`, default `D:/data/fast-worker`)

- `data/lcb_test6.jsonl` (175 problems), `ifbench-src/` (AllenAI IFBench checkout).
- `runs/<branch>/<set>/<id>.json`: one result per problem, written atomically. `status: "infra"`
  (429, 5xx, daily quota, lost connection) is not a model failure and is run again.
- `grades/<branch>/<set>/<id>.json`: grading output. Delete a branch's grade files to re-grade.
- `venv/` holds the IFBench dependencies; run the tool with that interpreter. `FW_PYTHON`
  overrides the interpreter that executes LiveCodeBench solutions (standard library only by
  default; failures on third-party imports show up as `missing_module`).

## Commands

```powershell
$py = "D:\data\fast-worker\venv\Scripts\python.exe"
& $py -I -u tools/bench/fastworker/fw.py run --probe      # bare arm; safe to re-run
& $py -I tools/bench/fastworker/fw.py grade               # --branch bare [windagent]
& $py -I tools/bench/fastworker/fw.py report --branch bare windagent
& $py -I tools/bench/fastworker/test_fastworker.py        # grader tests, no model calls
```

The run stops when fewer than 20 free requests are left today. Temperature is not sent (a
WindAgent session without `WINDAGENT_TEMPERATURE` sends none either), `max_tokens` is 32768, a
call is cut after 15 minutes of silence or 45 minutes in total.

## Result file for the WindAgent arm

`status`, `id`, `set`, `answer` (IFBench) or `code` (LiveCodeBench, content of `solution.py`),
`calls`, `usage.prompt_tokens`, `usage.completion_tokens`, `finish_reason`.

## Grading

LiveCodeBench follows the reference prompt, code extraction and output comparison, with 6 s per
test. Generated code runs under `python -I` in a Job Object (1 GB, whole tree killed, 10 MB of
stdout) with an empty working directory and no secrets in the environment. The sandbox does not
block file or network access. IFBench uses `evaluation_lib.py` unmodified; loose prompt-level
accuracy is the main score.

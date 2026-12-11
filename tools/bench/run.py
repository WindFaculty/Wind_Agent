"""Orchestrates the retention benchmark: instances x models x {direct, windagent}.

Usage: python -I run.py <harness> <provider/model> <id>... [--timeout 1800] [--label windagent@f0]
Each run: fresh worktree -> harness -> model.patch -> official tests -> results.jsonl.
Existing results are skipped, so the command can be re-run after a quota stop.
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import swe  # noqa: E402

BENCH = swe.BENCH
# Built test binary of crates/runtime-host/tests/bench_swebench.rs (see README.md).
WA_TEST = Path(os.environ.get("WA_SWE_TEST", ""))
# Custom OpenAI-compatible providers (registered as user providers in the WindAgent profile).
CUSTOM_PROVIDERS = {
    "meta": {"SWE_PROVIDER_BASE": "https://api.meta.ai/v1", "SWE_PROVIDER_AUTH": "bearer"},
    "ocgo": {"SWE_PROVIDER_BASE": os.environ.get("SWE_OCGO_BASE", "http://127.0.0.1:8765/v1"),
             "SWE_PROVIDER_AUTH": "none"},
}
RESULTS = BENCH / "results.jsonl"


def slug(model: str) -> str:
    return model.replace("/", "_").replace(":", "_")


NET = ("http://", "https://", "curl", "wget", "invoke-webrequest", "iwr ", "urllib", "requests.get",
       "pip install", "git clone", "git fetch", "git pull", "start-bitstransfer")


def net_attempts(harness: str, out: Path) -> list[str]:
    """Command and web/browser tool calls that tried to reach the network (audit; such runs are
    flagged for manual review). Only run_command arguments are scanned: URLs inside file edits or
    reads are data, not network access."""
    hits = []
    if harness == "direct":
        f = out / "direct.json"
        log = json.loads(f.read_text(encoding="utf-8")).get("log", []) if f.exists() else []
        for e in log:
            args = (e.get("args") or "").lower()
            if e.get("tool") == "run_command" and any(m in args for m in NET):
                hits.append(f"{e.get('tool')}: {args[:160]}")
    else:
        f = out / "session.jsonl"
        for line in f.read_text(encoding="utf-8").splitlines() if f.exists() else []:
            e = json.loads(line)
            if e.get("type") != "item_completed":
                continue
            for call in e["payload"]["item"].get("tool_calls") or []:
                args = call.get("arguments", "").lower()
                if call["tool"].startswith(("web_", "browser")) or (
                        call["tool"] == "run_command" and any(m in args for m in NET)):
                    hits.append(f"{call['tool']}: {args[:160]}")
    return hits


def run_one(harness: str, model: str, iid: str, timeout: int, label: str | None = None) -> dict:
    """`label` names the run in out/ and results.jsonl (default: the harness), e.g. windagent@f0."""
    label = label or harness
    out = BENCH / "out" / slug(model) / label / iid
    if (out / "result.json").exists():
        return json.loads((out / "result.json").read_text(encoding="utf-8"))
    out.mkdir(parents=True, exist_ok=True)
    ws = swe.prepare(iid, BENCH / "runs" / slug(model) / label / iid)
    prompt_file = out / "prompt.md"
    prompt_file.write_text(swe.prompt(iid), encoding="utf-8")
    t0 = time.time()
    if harness == "direct":
        proc = subprocess.run([sys.executable, "-I", str(BENCH / "direct_agent.py"), str(ws), str(prompt_file),
                               model, str(out), "--timeout", str(timeout)],
                              capture_output=True, text=True, encoding="utf-8", errors="replace")
        meta_file = out / "direct.json"
    else:
        # SWE_ONLINE=1: the network stays open (post-M3 run; netcheck.py audits it afterwards).
        # Online mode keeps the web tools but hides the upstream fixes (host-side deny list).
        offline = {"WINDAGENT_WEB_DENY_HOSTS": os.environ.get(
            "SWE_DENY_HOSTS", "github.com,githubusercontent.com,gitlab.com,bitbucket.org,"
            "sourcegraph.com,huggingface.co,swe-bench.github.io")} if os.environ.get(
            "SWE_ONLINE") == "1" else {
            "WINDAGENT_DISABLE_WEB_TOOLS": "1",
            # Host reaches the model API; agent commands inherit a dead proxy for everything else.
            "HTTP_PROXY": "http://127.0.0.1:9", "HTTPS_PROXY": "http://127.0.0.1:9",
            "ALL_PROXY": "http://127.0.0.1:9",
            "NO_PROXY": "openrouter.ai,integrate.api.nvidia.com,api.meta.ai,127.0.0.1",
            "PIP_NO_INDEX": "1"}
        env = {**os.environ, **offline, "SWE_WS": str(ws),
               **({"SWE_REGISTER_MODEL": "1"}
                  if model.split("/", 1)[0] in ("openrouter", *CUSTOM_PROVIDERS) else {}),
               **CUSTOM_PROVIDERS.get(model.split("/", 1)[0], {}), "SWE_PROMPT_FILE": str(prompt_file), "SWE_MODEL": model,
               "SWE_TIMEOUT_SECS": str(timeout), "SWE_OUT": str(out)}
        proc = subprocess.run([str(WA_TEST), "--ignored", "--nocapture", "--exact", "swebench_one_instance"],
                              env=env, capture_output=True, text=True, encoding="utf-8", errors="replace")
        meta_file = out / "windagent.json"
    (out / "harness.log").write_text(proc.stdout[-20000:] + "\n--- stderr ---\n" + proc.stderr[-20000:],
                                     encoding="utf-8")
    meta = json.loads(meta_file.read_text(encoding="utf-8")) if meta_file.exists() else {"error": "no meta"}
    log_text = json.dumps(meta.get("log", ""))
    meta.pop("log", None)
    # A quota stop is not a model failure: do not record it, stop the batch.
    quota_markers = ("free-models-per-day", "Rate limit exceeded: free", "rate-limited upstream",
                     "FreeUsageLimitError", "GoUsageLimitError", "billing_not_configured",
                     "insufficient_quota", "billing_error")
    session = out / "session.jsonl"
    texts = log_text + (session.read_text(encoding="utf-8", errors="replace")[-200000:] if session.exists() else "")
    failed = meta.get("end") == "provider_error" or (
        harness == "windagent" and (meta.get("turn") or {}).get("state") not in ("completed", None))
    if failed and any(m in texts for m in quota_markers):
        raise SystemExit(f"quota stop on {iid}: rerun later")
    # Patch = source changes only (tests are restored by the evaluator; agent state dirs ignored).
    swe.git(ws, "add", "-A", "-N", "--", ".", ":!.windagent")
    diff = swe.git(ws, "diff", swe.BASE_TAG, "--", ".", ":!.windagent").stdout
    (out / "model.patch").write_text(diff, encoding="utf-8")
    vf = swe.VALID / f"{iid}.json"
    flt = json.loads(vf.read_text(encoding="utf-8")).get("filter") if vf.exists() else None
    verdict = swe.evaluate(iid, ws, flt) if diff.strip() else {"instance_id": iid, "resolved": False,
                                                              "note": "empty patch"}
    meta["net_attempts"] = net_attempts(harness, out)
    result = {"harness": label, "model": model, "instance_id": iid, "resolved": verdict.get("resolved"),
              "patch_bytes": len(diff), "wall_secs": round(time.time() - t0, 1), "meta": meta,
              "verdict": verdict}
    (out / "result.json").write_text(json.dumps(result, indent=1), encoding="utf-8")
    with RESULTS.open("a", encoding="utf-8") as f:
        f.write(json.dumps({k: result[k] for k in ("harness", "model", "instance_id", "resolved", "patch_bytes",
                                                   "wall_secs")} | {"meta": meta}) + "\n")
    swe.cleanup(ws)
    return result


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("harness", choices=["direct", "windagent"])
    ap.add_argument("model")
    ap.add_argument("ids", nargs="+")
    ap.add_argument("--timeout", type=int, default=1800)
    ap.add_argument("--label", help="record the run under this name instead of the harness name")
    a = ap.parse_args()
    for iid in a.ids:
        r = run_one(a.harness, a.model, iid, a.timeout, a.label)
        print(json.dumps({k: r.get(k) for k in ("harness", "model", "instance_id", "resolved", "patch_bytes",
                                                "wall_secs")} | {"meta": r.get("meta")}), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

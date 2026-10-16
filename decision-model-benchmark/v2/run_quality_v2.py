"""Benchmark-v2 quality runner (Deem-9B-v1 Q4_K_M via llama.cpp).

Differences from v1 run_quality.py that matter:

  * every (case, question) becomes one row of the normalised table in
    v2/lib/records.py, and ALL metrics come from that table;
  * an answer the parser could not resolve is recorded with
    valid_prediction=False and counted WRONG (fail-closed), never dropped;
  * confidence used for ECE / thresholds is max(probabilities), i.e. the
    probability of the predicted class. v1 mixed three different confidence
    definitions into one ECE;
  * input token counts come from llama.cpp, not from a character heuristic;
  * the llama-server's own /props is captured so the report can prove which
    backend, context size and slot count actually served the run;
  * 30 warm-up requests before any measured case.

Usage:  python v2/run_quality_v2.py <config> [--dataset cases.jsonl] [--limit N]
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import statistics
import sys
import time
import subprocess
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(ROOT, "v2", "lib"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter  # noqa: E402
from smoke_deem import decision_of  # noqa: E402
import records  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402

WARMUP = 30


def load_cases(path):
    rows = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            if line.strip():
                rows.append(json.loads(line))
    return rows


def candidates_of(case, qid):
    """The label set the model was allowed to answer with."""
    q = case["questions"][qid]
    if q["type"] == "choice":
        return sorted(q["criteria"].keys())
    if q["type"] == "score":
        return list(range(len(q["criteria"])))
    return ["false", "true"]


def normalise_gold(case, qid):
    exp = case["expected"][qid]
    qtype = case["questions"][qid]["type"]
    if qtype == "noul":
        return "true" if exp else "false"
    return str(exp) if qtype == "choice" else int(exp)


def server_props(adapter):
    try:
        r = adapter._requests.get(adapter.base_url + "/props", timeout=30)
        r.raise_for_status()
        js = r.json()
        return {
            "model_path": js.get("model_path"),
            "n_ctx": js.get("default_generation_settings", {}).get("n_ctx") or js.get("n_ctx"),
            "total_slots": js.get("total_slots"),
            "model_type": js.get("model_type"),
            "chat_template_present": bool(js.get("chat_template")),
            "build": js.get("build_info"),
        }
    except Exception as exc:
        return {"error": f"{type(exc).__name__}: {exc}"}


def gpu_state():
    try:
        p = subprocess.run(["nvidia-smi", "--query-gpu=name,memory.used,memory.total,utilization.gpu,power.draw,temperature.gpu,clocks.sm,clocks_throttle_reasons.active",
                            "--format=csv,noheader,nounits"], capture_output=True,
                           text=True, timeout=15, check=True)
        return p.stdout.strip()
    except Exception as exc:
        return {"error": f"{type(exc).__name__}: {exc}"}


def sha256_text(s):
    return hashlib.sha256(s.encode("utf-8")).hexdigest()[:16]


def run(adapter, cases, split, config_name, limit=None, warmup=WARMUP):
    out_rows, failures, errors, warmup_failures = [], [], [], []
    subset = cases[:limit] if limit else cases
    if not subset:
        raise ValueError("dataset contains no cases")
    template_groups = records.template_groups(cases)

    for i in range(warmup):
        c = subset[i % len(subset)]
        try:
            adapter.run(DecisionRequest.from_json({"state": c["state"], "questions": c["questions"]}))
        except Exception as exc:
            warmup_failures.append({"case_id": c.get("id"), "error_type": type(exc).__name__,
                                    "error": str(exc)})
    print(f"warm-up done ({warmup} requests; failures={len(warmup_failures)})", flush=True)

    t0 = time.perf_counter()
    for n, case in enumerate(subset, 1):
        cands = {}
        for qid in case["questions"]:
            cands[qid] = candidates_of(case, qid)
        req = None
        row_base = {
            "case_id": case["id"], "language": case["language"], "category": case["category"],
            "model_id": adapter.model_name, "runtime": adapter.name, "split": split,
            "template_family": template_groups[case["id"]], "risk": case.get("expected_risk"),
            "severity": case.get("expected_risk"),
            "difficulty": case.get("difficulty"), "tags": case.get("tags") or [],
            "context_tokens_estimate": case.get("context_tokens"),
            "expected_abstention": case.get("expected_abstention", False),
            "pair_expectation": case.get("pair_expectation"),
            "counterfactual_of": case.get("counterfactual_of"),
            "rationale": case.get("rationale"),
            "rule_source": case.get("rule_source"),
        }
        try:
            req = DecisionRequest.from_json({"state": case["state"], "questions": case["questions"]})
        except Exception as exc:
            errors.append({"case_id": case["id"], "stage": "request_build",
                           "error": f"{type(exc).__name__}: {exc}"})
            for qid, gold in ((q, normalise_gold(case, q)) for q in case["questions"]):
                row = dict(row_base, question_id=qid, task_type=case["questions"][qid]["type"],
                           ground_truth=gold, prediction=None, valid_prediction=False,
                           latency_ms=0.0, failure_type="REQUEST_INVALID", context_tokens=None)
                out_rows.append(row)
                failures.append(row)
            continue

        case_start = time.perf_counter()
        try:
            resp = adapter.run(req)
        except Exception as exc:
            elapsed_ms = (time.perf_counter() - case_start) * 1000.0
            errors.append({"case_id": case["id"], "stage": "inference",
                           "error": f"{type(exc).__name__}: {exc}"})
            for qid, gold in ((q, normalise_gold(case, q)) for q in case["questions"]):
                row = dict(row_base, question_id=qid, task_type=case["questions"][qid]["type"],
                           ground_truth=gold, prediction=None, valid_prediction=False,
                           latency_ms=round(elapsed_ms, 3), failure_type="RUNTIME_ERROR",
                           root_cause="UNRESOLVED", context_tokens=None,
                           error_detail=f"{type(exc).__name__}: {exc}")
                out_rows.append(row)
                failures.append(row)
            continue

        slots = {s["question"]: s for s in (resp.metadata.get("slots") or [])}
        lat_q = resp.latency_ms / max(1, len(case["questions"]))
        for qid in case["questions"]:
            ans = resp.answers.get(qid)
            qtype = case["questions"][qid]["type"]
            gold = normalise_gold(case, qid)
            probs = (ans or {}).get("probabilities") or {}
            pred = decision_of(ans) if ans else None
            pred_s = None if pred is None else str(pred)
            valid = pred_s is not None and pred_s in [str(x) for x in cands[qid]]
            p_max = None
            try:
                p_max = round(float(probs[pred_s]), 6) if probs and valid else None
            except (TypeError, ValueError, KeyError):
                p_max = None
            row = dict(row_base, question_id=qid, task_type=qtype, ground_truth=gold,
                       prediction=pred_s, valid_prediction=valid, latency_ms=round(lat_q, 3),
                       probabilities={str(k): v for k, v in probs.items()} if probs else None,
                       confidence=p_max, candidates=cands[qid],
                       input_tokens=(slots.get(qid) or {}).get("input_tokens"),
                       prompt_ms=(slots.get(qid) or {}).get("prompt_ms"),
                       state_sha256=sha256_text(json.dumps(case["state"], ensure_ascii=False,
                                                           sort_keys=True)))
            out_rows.append(row)
            if not valid or pred_s != gold:
                row = dict(row, failure_type=("PARSER_OR_RESOLUTION" if not valid
                                              else "INCORRECT_DECISION"),
                           root_cause="UNRESOLVED")
                failures.append(row)
        if n % 50 == 0:
            print(f"  {n}/{len(subset)} ({time.perf_counter() - t0:.0f}s)", flush=True)

    wall = time.perf_counter() - t0
    return out_rows, failures, errors, warmup_failures, wall


def git_provenance():
    def run_git(*args):
        p = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True,
                           timeout=15, check=False)
        return p.stdout.strip() if p.returncode == 0 else None
    status = run_git("status", "--porcelain") or ""
    return {"commit": run_git("rev-parse", "HEAD"), "working_tree_dirty": bool(status),
            "status_sha256": hashlib.sha256(status.encode("utf-8")).hexdigest()}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("config", help="run label, e.g. deem-llamacpp-q4km")
    ap.add_argument("--dataset", default=os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl"))
    ap.add_argument("--dataset-name", default="original_623")
    ap.add_argument("--limit", type=int, default=None)
    ap.add_argument("--base-url", default="http://127.0.0.1:8321")
    ap.add_argument("--warmup", type=int, default=WARMUP)
    ap.add_argument("--run-dir", default=None,
                    help="unique run directory; existing artifacts are never replaced")
    args = ap.parse_args()
    out_dir = resolve_run_dir(ROOT, args.run_dir)

    cases = load_cases(args.dataset)
    if not cases:
        raise SystemExit("dataset contains no cases")
    split = {}
    sp = os.path.join(ROOT, "benchmarks", "datasets", "split.json")
    if os.path.exists(sp):
        with open(sp, encoding="utf-8") as f:
            split = json.load(f)
    def split_of(cid):
        if cid in split.get("calibration", []):
            return "calibration"
        if cid in split.get("test", []):
            return "test"
        return "unassigned"

    tag = f"{args.config}__{args.dataset_name}"
    outputs = [os.path.join(out_dir, folder, name) for folder, name in (
        ("predictions", f"{tag}.jsonl"), ("failures", f"{tag}.jsonl"),
        ("configs", f"{tag}.manifest.json"), ("errors", f"{tag}.jsonl"),
        ("errors", f"{tag}.warmup.jsonl"))]
    existing = [p for p in outputs if os.path.exists(p)]
    if existing:
        raise SystemExit("refusing to overwrite existing run artifacts: " + ", ".join(existing))

    adapter = LlamaCppDeemAdapter(base_url=args.base_url)
    if adapter.load() is None:
        raise SystemExit(f"llama-server health check failed at {args.base_url}")
    props = server_props(adapter)
    if props.get("error"):
        raise SystemExit(f"could not verify llama-server /props: {props['error']}")

    model_path = os.path.join(ROOT, "models", "deem-9b-v1-Q4_K_M.gguf")
    if not os.path.isfile(model_path):
        raise SystemExit(f"model artifact is missing: {model_path}")
    model_sha256 = hashlib.sha256()
    with open(model_path, "rb") as model_file:
        for chunk in iter(lambda: model_file.read(8 * 1024 * 1024), b""):
            model_sha256.update(chunk)
    with open(os.path.join(ROOT, "models", "manifest.json"), encoding="utf-8-sig") as f:
        model_manifest = json.load(f)
    declared = next((x for x in model_manifest.get("entries", [])
                     if x.get("name") == "deem-9b-v1-Q4_K_M"), None)
    expected_sha256 = declared.get("sha256") if declared else None
    if not expected_sha256 or model_sha256.hexdigest().lower() != expected_sha256.lower():
        raise SystemExit("model checksum does not match the pinned models/manifest.json entry")
    if props.get("model_path") and os.path.basename(props["model_path"]).lower() != os.path.basename(model_path).lower():
        raise SystemExit(f"server model path does not match requested artifact: {props['model_path']}")

    started_at = datetime.now(timezone.utc).isoformat()
    gpu_before = gpu_state()
    rows, failures, errors, warmup_failures, wall = run(
        adapter, cases, None, args.config, limit=args.limit, warmup=args.warmup)
    for r in rows:
        r["split"] = split_of(r["case_id"])
        r["dataset"] = args.dataset_name

    n = records.write_jsonl(outputs[0], rows)
    records.write_jsonl(outputs[1], failures)
    records.write_jsonl(outputs[3], errors)
    records.write_jsonl(outputs[4], warmup_failures)

    dataset_hash = hashlib.sha256()
    with open(args.dataset, "rb") as dataset_file:
        for chunk in iter(lambda: dataset_file.read(1024 * 1024), b""):
            dataset_hash.update(chunk)
    manifest = {
        "config": args.config, "model_id": adapter.model_name, "runtime": adapter.name,
        "dataset": args.dataset_name, "dataset_path": os.path.relpath(args.dataset, ROOT),
        "dataset_sha256": dataset_hash.hexdigest(),
        "model_path": model_path, "model_sha256": model_sha256.hexdigest(),
        "model_manifest_revision": declared.get("revision"),
        "git": git_provenance(),
        "n_cases": len({r["case_id"] for r in rows}), "n_rows": n,
        "warmup_discarded": args.warmup, "wall_clock_s": round(wall, 2),
        "warmup_failures": len(warmup_failures), "runtime_errors": len(errors),
        "throughput_cases_per_s_wall": round(len({r['case_id'] for r in rows}) / wall, 6)
        if wall else None,
        "mean_latency_ms_per_row": round(statistics.mean(
            [r["latency_ms"] for r in rows if r["latency_ms"]] or [0]), 3),
        "runtime_errors": len(errors), "schema": records.validate(rows),
        "server_props": props, "adapter_settings": adapter.kwargs,
        "gpu_before": gpu_before, "gpu_after": gpu_state(),
        "server_processes": subprocess.run(
            ["nvidia-smi", "--query-compute-apps=name,pid,used_memory", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=15).stdout.strip(),
        "started_at": started_at,
        "inference_policy": {"temperature": 0, "n_predict": 1, "n_probs": adapter.n_probs,
                             "cache_prompt": False,
                             "readout": "softmax over the valid answer-slot letters"},
    }
    with open(outputs[2], "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in manifest.items() if k != "schema"}, indent=2,
                     ensure_ascii=False))
    print(f"schema ok = {manifest['schema']['ok']}; problems = {manifest['schema']['problems'][:5]}")
    return 0 if manifest["schema"]["ok"] and not warmup_failures else 2


if __name__ == "__main__":
    sys.exit(main())

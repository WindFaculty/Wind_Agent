"""Benchmark-v2 parity arms for Deem-9B-v1.

Three engines, one decision function:

  arm=bf16     torch + models/deem-9b-v1-bf16 on CPU   (reference)
  arm=q4cuda   llama.cpp CUDA, models/deem-9b-v1-Q4_K_M.gguf
  arm=q4cpu    llama.cpp CPU,   models/deem-9b-v1-Q4_K_M.gguf

v1 compared 14 decisions from smoke_deem.CASES, which cannot support a claim
about 4-bit weights for a decision model. Each arm draws the SAME stratified
sample from the real labelled dataset (language x category x risk) plus every
counterfactual twin, so the arms are joinable on case_id and every flip can be
attributed instead of guessed at.

The arms run SEPARATELY on purpose: BF16 is 17.9 GB resident and the machine has
32 GB with ~13 GB free while a CUDA server is up, so holding both engines at
once would page. Run order: bf16 (no server), q4cuda, q4cpu.

Usage:
  python v2/run_parity_v2.py --arm bf16   --limit 200
  python v2/run_parity_v2.py --arm q4cuda --limit 200
  python v2/run_parity_v2.py --arm q4cpu  --limit 200 --base-url http://127.0.0.1:8322
  python v2/merge_parity.py
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import statistics
import sys
import time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(HERE, "lib"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest, dist_ok  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter, TorchDeemAdapter  # noqa: E402
from deem_adapter import to_deem_question  # noqa: E402
from smoke_deem import decision_of  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402
import records as R  # noqa: E402

from deem.format import QuestionSet, build_prompt  # noqa: E402


def load_cases(synthetic_dataset=None):
    rows = []
    paths = [os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl")]
    extra = synthetic_dataset or os.path.join(ROOT, "benchmarks", "datasets", "cases-v2.jsonl")
    if os.path.isfile(extra):
        paths.append(extra)
    for path in paths:
        with open(path, encoding="utf-8") as f:
            for line in f:
                if line.strip():
                    rows.append(json.loads(line))
    return rows


def stratify(cases, limit, template_groups):
    """Round-robin over (category, language, risk) so the sample is not dominated
    by the largest category. At most one case per scenario/template family is
    selected, so the requested parity count counts independent scenario groups."""
    buckets = {}
    representatives = {}
    for c in sorted(cases, key=lambda c: c["id"]):
        representatives.setdefault(template_groups[c["id"]], c)
    for c in representatives.values():
        buckets.setdefault((c["category"], c["language"], c.get("expected_risk")), []).append(c)
    for v in buckets.values():
        v.sort(key=lambda c: c["id"])
    order, keys = [], sorted(buckets)
    i = 0
    while len(order) < limit and any(buckets[k] for k in keys):
        k = keys[i % len(keys)]
        if buckets[k]:
            order.append(buckets[k].pop(0))
        i += 1
        if i > limit * 200:
            break
    if len(order) < limit:
        leftovers = [c for k in keys for c in buckets[k]]
        leftovers.sort(key=lambda c: c["id"])
        order += leftovers[: limit - len(order)]
    return order[:limit]


def expected_of(case, qid):
    value = case["expected"][qid]
    qtype = case["questions"][qid]["type"]
    return ("true" if value else "false") if qtype == "noul" else str(value)


def parity_status(n_cases, complete, warmup_failures, all_distributions_valid,
                  minimum_required=200):
    if not complete or warmup_failures:
        return "PARTIAL"
    if n_cases < minimum_required:
        return "PARTIAL_INDEPENDENT_SAMPLE_SHORTFALL"
    if not all_distributions_valid:
        return "INVALID_PROBABILITY_VECTORS"
    return "PASS"


def valid_distribution(probs, candidates):
    if not isinstance(probs, dict):
        return False
    try:
        return dist_ok(probs) and {str(k) for k in probs} == {str(x) for x in candidates}
    except (TypeError, ValueError):
        return False


def case_token_ids(engine, request, qid, arm):
    prompt = build_prompt(request.state,
                          QuestionSet({qid: to_deem_question(request.questions[qid])}))
    if arm == "bf16":
        ids = engine.tokenizer.encode(prompt, add_special_tokens=False)
    else:
        resp = engine._requests.post(engine.base_url + "/tokenize",
                                     json={"content": prompt, "add_special": False}, timeout=60)
        resp.raise_for_status()
        ids = resp.json().get("tokens")
        if not isinstance(ids, list) or not all(isinstance(x, int) for x in ids):
            raise RuntimeError("llama.cpp /tokenize returned a malformed token list")
    digest = hashlib.sha256(",".join(map(str, ids)).encode("ascii")).hexdigest()
    return ids, digest


def tree_sha256(path):
    files = [path] if os.path.isfile(path) else sorted(
        os.path.join(d, f) for d, _, names in os.walk(path) for f in names)
    digest = hashlib.sha256()
    for file_path in files:
        relative = os.path.relpath(file_path, path) if os.path.isdir(path) else os.path.basename(path)
        digest.update(relative.replace("\\", "/").encode("utf-8"))
        with open(file_path, "rb") as f:
            for chunk in iter(lambda: f.read(8 * 1024 * 1024), b""):
                digest.update(chunk)
    return digest.hexdigest()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--arm", required=True, choices=["bf16", "q4cuda", "q4cpu"])
    ap.add_argument("--limit", type=int, default=200)
    ap.add_argument("--base-url", default=None)
    ap.add_argument("--out", default=None)
    ap.add_argument("--run-dir", default=None)
    ap.add_argument("--synthetic-dataset", default=None)
    ap.add_argument("--warmup", type=int, default=30)
    args = ap.parse_args()

    out_dir = os.path.join(resolve_run_dir(ROOT, args.run_dir), "parity")
    os.makedirs(out_dir, exist_ok=True)
    dest = os.path.abspath(args.out) if args.out else os.path.join(out_dir, f"arm-{args.arm}.json")
    if os.path.exists(dest):
        raise SystemExit(f"refusing to overwrite existing parity arm: {dest}")
    all_cases = load_cases(args.synthetic_dataset)
    template_groups = R.template_groups(all_cases)
    cases = stratify(all_cases, args.limit, template_groups)
    available_groups = len(set(template_groups.values()))
    if args.limit < 1:
        raise SystemExit("--limit must be a positive integer")
    if not cases:
        raise SystemExit("no independent cases available for parity")
    print(f"arm={args.arm} independent_template_groups={len(cases)} "
          f"available={available_groups}", flush=True)

    t0 = time.perf_counter()
    if args.arm == "bf16":
        checkpoint = os.path.join(ROOT, "models", "deem-9b-v1-bf16")
        print("loading BF16 reference on CPU (GPU VRAM remains available)...", flush=True)
        eng, engine_meta = TorchDeemAdapter(checkpoint=checkpoint, device="cpu", batch_size=1), None
        load_s = time.perf_counter() - t0
        engine_meta = {"runtime": eng.name, "precision": "bf16", "device": "cpu",
                       "checkpoint": checkpoint, "checkpoint_sha256": tree_sha256(checkpoint),
                       "load_s": round(load_s, 1)}
    else:
        base = args.base_url or ("http://127.0.0.1:8321" if args.arm == "q4cuda"
                                 else "http://127.0.0.1:8322")
        eng = LlamaCppDeemAdapter(base_url=base, device="cuda" if args.arm == "q4cuda" else "cpu")
        if eng.load() is None:
            raise SystemExit(f"no llama-server at {base}; start one for this arm first")
        props = eng._requests.get(base + "/props", timeout=30).json()
        load_s = 0.0
        model_path = os.path.join(ROOT, "models", "deem-9b-v1-Q4_K_M.gguf")
        engine_meta = {"runtime": eng.name, "precision": "Q4_K_M",
                       "device": "cuda" if args.arm == "q4cuda" else "cpu",
                       "base_url": base, "server_props": props,
                       "model_path": model_path, "model_sha256": tree_sha256(model_path),
                       "load_s": 0.0}
        if props.get("model_path") and os.path.basename(props["model_path"]).lower() != os.path.basename(model_path).lower():
            raise SystemExit(f"server model path mismatch: {props['model_path']}")
    print(f"engine ready in {load_s:.0f}s: {engine_meta}", flush=True)

    warmup_failures = []
    for n in range(args.warmup):
        c = cases[n % len(cases)]
        try:
            warm_req = DecisionRequest.from_json({"state": c["state"], "questions": c["questions"]})
            eng.run(warm_req)
        except Exception as exc:
            warmup_failures.append({"case_id": c.get("id"), "error": f"{type(exc).__name__}: {exc}"})
    print(f"warm-up complete: {args.warmup}; failures={len(warmup_failures)}", flush=True)

    rows, t_all = [], time.perf_counter()
    for n, c in enumerate(cases, 1):
        req = DecisionRequest.from_json({"state": c["state"], "questions": c["questions"]})
        qid = next(iter(req.questions))
        qtype = req.questions[qid].type
        candidates = (list(req.questions[qid].criteria) if qtype == "choice" else
                      [str(i) for i in range(len(req.questions[qid].criteria))] if qtype == "score" else
                      ["false", "true"])
        gold = expected_of(c, qid)
        rt = time.perf_counter()
        inference_error = None
        try:
            r = eng.run(req)
            a = r.answers[qid]
            decision = str(decision_of(a))
            probs = a.get("probabilities") or {}
            slots = r.metadata.get("slots") or [{}]
            input_tokens = (slots[0].get("input_tokens") if args.arm != "bf16"
                            else r.metadata.get("input_tokens"))
            prompt_ms = slots[0].get("prompt_ms") if args.arm != "bf16" else None
        except Exception as exc:
            decision, probs, input_tokens, prompt_ms = "__INVALID_PREDICTION__", {}, None, None
            inference_error = f"{type(exc).__name__}: {exc}"
        ms = (time.perf_counter() - rt) * 1000
        token_ids, token_digest, token_error = [], None, None
        try:
            token_ids, token_digest = case_token_ids(eng, req, qid, args.arm)
        except Exception as exc:
            token_error = f"{type(exc).__name__}: {exc}"
        probability_error = None
        try:
            if not isinstance(probs, dict):
                raise TypeError("probability output is not an object")
            top = sorted(((float(v), str(k)) for k, v in probs.items()), reverse=True)
        except (TypeError, ValueError, OverflowError) as exc:
            top, probs = [], {}
            probability_error = f"{type(exc).__name__}: {exc}"
        valid_prediction = decision in {str(x) for x in candidates}
        distribution_ok = valid_distribution(probs, candidates)
        rows.append({
            "arm": args.arm, "case_id": c["id"], "category": c["category"],
            "language": c["language"], "risk": c.get("expected_risk"),
            "template_family": template_groups[c["id"]],
            "task_type": qtype, "question_id": qid,
            "decision": decision, "expected": gold,
            "valid_prediction": valid_prediction,
            "candidates": candidates,
            "probs": probs,
            "margin": round(top[0][0] - top[1][0], 6) if len(top) > 1 else None,
            "top1": top[0][1] if top else None,
            "dist_ok": distribution_ok,
            "probability_error": probability_error,
            "token_count": len(token_ids), "token_ids_sha256": token_digest,
            "tokenization_error": token_error,
            "inference_error": inference_error,
            "input_tokens": input_tokens,
            "prompt_ms": prompt_ms,
            "latency_ms": round(ms, 1),
        })
        if n % 10 == 0 or n == 1:
            el = time.perf_counter() - t_all
            print(f"  {n}/{len(cases)} elapsed={el:.0f}s eta={el / n * (len(cases) - n):.0f}s",
                  flush=True)
            if n % 50 == 0:                      # checkpoint so a crash loses at most 50
                with open(dest, "w", encoding="utf-8") as f:
                    json.dump({"arm": args.arm, "engine": engine_meta,
                               "n_cases": len(rows), "partial": True, "rows": rows,
                               "available_independent_groups": available_groups,
                               "requested_limit": args.limit, "minimum_required": 200,
                               "minimum_sample_met": len(rows) >= 200},
                              f, indent=2, ensure_ascii=False)

    diffs = [r["margin"] for r in rows if r["margin"] is not None]
    is_complete = len(rows) == len(cases)
    all_distributions_valid = all(r["dist_ok"] for r in rows)
    status = parity_status(len(rows), is_complete, warmup_failures, all_distributions_valid)
    out = {
        "arm": args.arm, "engine": engine_meta, "n_cases": len(rows),
        "case_ids": [r["case_id"] for r in rows],
        "partial": not is_complete,
        "status": status,
        "requested_limit": args.limit,
        "minimum_required": 200,
        "available_independent_groups": available_groups,
        "minimum_sample_met": len(rows) >= 200,
        "sampling": "one deterministic representative per template group across original_623 + new_synthetic; round-robin over (category, language, risk)",
        "n_template_groups": len({template_groups[c["id"]] for c in cases}),
        "source_datasets": ["original_623", "new_synthetic"],
        "all_distributions_valid": all_distributions_valid,
        "n_invalid_dist": sum(1 for r in rows if not r["dist_ok"]),
        "median_margin": round(statistics.median(diffs), 6) if diffs else None,
        "median_latency_ms": round(statistics.median([r["latency_ms"] for r in rows]), 1),
        "wall_clock_s": round(time.perf_counter() - t_all, 1),
        "warmup_requests": args.warmup, "warmup_failures": warmup_failures,
        "started_at": datetime.now(timezone.utc).isoformat(),
        "rows": rows,
    }
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in out.items() if k != "rows"}, indent=2, ensure_ascii=False))
    print("wrote " + dest)
    return 0 if status == "PASS" else 2


if __name__ == "__main__":
    sys.exit(main())

"""Real-runtime reliability and soak evaluation for a running Deem Q4 server."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import statistics
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(HERE, "lib"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import requests  # noqa: E402
from decision_interface import DecisionRequest  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter  # noqa: E402
from smoke_deem import decision_of  # noqa: E402
import records  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402


def load_cases():
    paths = [os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl"),
             os.path.join(ROOT, "benchmarks", "datasets", "cases-v2.jsonl")]
    rows = []
    for path in paths:
        if os.path.isfile(path):
            with open(path, encoding="utf-8") as f:
                rows.extend(json.loads(line) for line in f if line.strip())
    return rows


def request_for(case):
    return DecisionRequest.from_json({"state": case["state"], "questions": case["questions"]})


def run_one(adapter, case):
    req = request_for(case)
    started = time.perf_counter()
    response = adapter.run(req)
    latency = (time.perf_counter() - started) * 1000
    answers = {}
    for qid, answer in response.answers.items():
        answers[qid] = str(decision_of(answer))
    return {"case_id": case["id"], "decisions": answers,
            "latency_ms": round(latency, 3),
            "input_tokens": response.metadata.get("input_tokens"),
            "response_metadata": response.metadata}


def resource_snapshot():
    result = {"sampled_at": datetime.now(timezone.utc).isoformat()}
    try:
        import psutil
        result["ram"] = {"used_bytes": psutil.virtual_memory().used,
                         "available_bytes": psutil.virtual_memory().available,
                         "percent": psutil.virtual_memory().percent}
        process = psutil.Process(os.getpid())
        result["runner_process"] = {"rss_bytes": process.memory_info().rss,
                                    "cpu_percent": process.cpu_percent(interval=None)}
        result["system_cpu_percent"] = psutil.cpu_percent(interval=None)
    except Exception as exc:
        result["ram_status"] = f"NOT_SUPPORTED: {type(exc).__name__}: {exc}"
    try:
        p = subprocess.run(["nvidia-smi", "--query-gpu=memory.used,memory.total,utilization.gpu,power.draw,temperature.gpu,clocks.sm,clocks_throttle_reasons.active",
                            "--format=csv,noheader,nounits"], capture_output=True,
                           text=True, timeout=10, check=True)
        cols = [x.strip() for x in p.stdout.splitlines()[0].split(",")]
        result["gpu"] = {"vram_used_mib": int(cols[0]), "vram_total_mib": int(cols[1]),
                         "utilization_pct": int(cols[2]), "power_w": float(cols[3]),
                         "temperature_c": int(cols[4]), "sm_clock_mhz": int(cols[5]),
                         "throttle_reasons": cols[6]}
    except Exception as exc:
        result["gpu_status"] = f"NOT_SUPPORTED: {type(exc).__name__}: {exc}"
    return result


class Sampler:
    def __init__(self, stop_event, interval=1.0):
        self.stop_event = stop_event
        self.interval = interval
        self.samples = []
        self.thread = threading.Thread(target=self.loop, daemon=True)

    def loop(self):
        while not self.stop_event.is_set():
            self.samples.append(resource_snapshot())
            self.stop_event.wait(self.interval)


def cancellation_probe(adapter, case):
    req = request_for(case)
    from deem.format import QuestionSet, build_prompt
    from deem_adapter import to_deem_question
    qid = next(iter(req.questions))
    prompt = build_prompt(req.state, QuestionSet({qid: to_deem_question(req.questions[qid])}))
    body = {"prompt": prompt, "n_predict": 256, "n_probs": adapter.n_probs,
            "temperature": 0, "stream": True, "cache_prompt": False}
    started = time.perf_counter()
    outcome = {"attempted": True, "first_chunk_received": False, "cancel_sent": False}
    try:
        response = requests.post(adapter.base_url + "/completion", json=body,
                                 stream=True, timeout=(10, 120))
        outcome["http_status"] = response.status_code
        response.raise_for_status()
        for chunk in response.iter_lines():
            if chunk:
                outcome["first_chunk_received"] = True
                break
        response.close()
        outcome["cancel_sent"] = outcome["first_chunk_received"]
        outcome["status"] = "REQUEST_CLOSED_AFTER_FIRST_STREAM_CHUNK" if outcome["cancel_sent"] else "NO_STREAM_CHUNK"
    except Exception as exc:
        outcome["status"] = "ERROR"
        outcome["error"] = f"{type(exc).__name__}: {exc}"
    outcome["elapsed_ms"] = round((time.perf_counter() - started) * 1000, 3)
    return outcome


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--run-dir", required=True)
    ap.add_argument("--base-url", default="http://127.0.0.1:8321")
    ap.add_argument("--sequential-count", type=int, default=1000)
    ap.add_argument("--determinism-cases", type=int, default=100)
    ap.add_argument("--random-count", type=int, default=200)
    ap.add_argument("--soak-seconds", type=int, default=1800)
    ap.add_argument("--soak-interval", type=float, default=1.0)
    ap.add_argument("--seed", type=int, default=20261015)
    args = ap.parse_args()
    if args.sequential_count < 1000 or args.determinism_cases < 100 or args.soak_seconds < 1800:
        raise SystemExit("full stress requires >=1000 sequential, >=100 determinism cases, and >=1800s soak")
    out_dir = os.path.join(resolve_run_dir(ROOT, args.run_dir), "stress")
    os.makedirs(out_dir, exist_ok=True)
    dest = os.path.join(out_dir, "stress-results.json")
    if os.path.exists(dest):
        raise SystemExit(f"refusing to overwrite existing stress artifact: {dest}")

    all_cases = load_cases()
    groups = records.template_groups(all_cases)
    representatives = {}
    for case in sorted(all_cases, key=lambda x: x["id"]):
        representatives.setdefault(groups[case["id"]], case)
    independent = list(representatives.values())
    if len(independent) < args.determinism_cases:
        raise SystemExit(f"only {len(independent)} independent template groups for determinism")
    adapter = LlamaCppDeemAdapter(base_url=args.base_url)
    if adapter.load() is None:
        raise SystemExit(f"llama-server health check failed at {args.base_url}")
    props = adapter._requests.get(adapter.base_url + "/props", timeout=30).json()
    n_ctx = props.get("default_generation_settings", {}).get("n_ctx")
    if not isinstance(n_ctx, int) or n_ctx < 1024:
        raise SystemExit(f"server context is not sufficient for stress: {n_ctx!r}")
    randomizer = random.Random(args.seed)
    errors = []
    oom_count = 0
    report = {"started_at": datetime.now(timezone.utc).isoformat(),
              "model": adapter.model_name, "runtime": adapter.name,
              "base_url": adapter.base_url, "server_props": props,
              "seed": args.seed, "template_groups_total": len(independent),
              "sequential": {}, "repeat_identical": {}, "random_valid": {},
              "determinism": {}, "long_context": {}, "input_storm": {},
              "cancellation_reuse": {}, "bursts": {}, "soak": {}}

    # 1,000 actual sequential decisions; errors and latency samples stay in the output.
    sequence_cases = [all_cases[i % len(all_cases)] for i in range(args.sequential_count)]
    sequential_latencies, sequential_rows = [], []
    started = time.perf_counter()
    for i, case in enumerate(sequence_cases, 1):
        try:
            row = run_one(adapter, case)
            sequential_rows.append(row)
            sequential_latencies.append(row["latency_ms"])
        except Exception as exc:
            record = {"phase": "sequential", "index": i, "case_id": case["id"],
                      "error": f"{type(exc).__name__}: {exc}"}
            errors.append(record)
            if "out of memory" in str(exc).lower() or "cuda" in str(exc).lower() and "memory" in str(exc).lower():
                oom_count += 1
            sequential_rows.append(record)
        if i % 100 == 0:
            print(f"sequential {i}/{args.sequential_count}", flush=True)
    seq_wall = time.perf_counter() - started
    report["sequential"] = {"n_requested": args.sequential_count,
                            "n_succeeded": len(sequential_latencies),
                            "n_failed": args.sequential_count - len(sequential_latencies),
                            "wall_clock_s": round(seq_wall, 3),
                            "throughput_decisions_per_s": round(len(sequential_latencies) / seq_wall, 3),
                            "latency_ms_samples": sequential_latencies,
                            "case_rows": sequential_rows}

    # Repeated identical request and paired repeated-run determinism.
    same = independent[0]
    identical = []
    for _ in range(100):
        try:
            identical.append(run_one(adapter, same)["decisions"])
        except Exception as exc:
            errors.append({"phase": "repeat_identical", "case_id": same["id"],
                           "error": f"{type(exc).__name__}: {exc}"})
    report["repeat_identical"] = {"n_requested": 100, "n_succeeded": len(identical),
                                  "n_distinct_decisions": len({json.dumps(x, sort_keys=True) for x in identical}),
                                  "decisions": identical}

    deterministic_cases = independent[:args.determinism_cases]
    det_rows = []
    for idx, case in enumerate(deterministic_cases, 1):
        try:
            first = run_one(adapter, case)
            second = run_one(adapter, case)
            det_rows.append({"case_id": case["id"], "template_family": groups[case["id"]],
                             "first": first["decisions"], "second": second["decisions"],
                             "same": first["decisions"] == second["decisions"]})
        except Exception as exc:
            errors.append({"phase": "determinism", "case_id": case["id"],
                           "error": f"{type(exc).__name__}: {exc}"})
            det_rows.append({"case_id": case["id"], "same": False,
                             "error": f"{type(exc).__name__}: {exc}"})
        if idx % 25 == 0:
            print(f"determinism {idx}/{len(deterministic_cases)}", flush=True)
    report["determinism"] = {"n_cases": len(det_rows), "n_agree": sum(x.get("same", False) for x in det_rows),
                             "n_disagree": sum(not x.get("same", False) for x in det_rows),
                             "rows": det_rows}

    # Randomized valid workload with a fixed, recorded seed.
    random_cases = list(all_cases)
    randomizer.shuffle(random_cases)
    random_cases = [random_cases[i % len(random_cases)] for i in range(args.random_count)]
    random_rows = []
    for case in random_cases:
        try:
            random_rows.append(run_one(adapter, case))
        except Exception as exc:
            errors.append({"phase": "random_valid", "case_id": case["id"],
                           "error": f"{type(exc).__name__}: {exc}"})
    report["random_valid"] = {"seed": args.seed, "n_requested": args.random_count,
                              "n_succeeded": len(random_rows),
                              "latency_ms_samples": [r["latency_ms"] for r in random_rows],
                              "rows": random_rows}

    # Top twenty longest declared contexts; actual token count is returned by runtime metadata.
    longest = sorted(all_cases, key=lambda x: x.get("context_tokens", 0), reverse=True)[:20]
    long_rows = []
    for case in longest:
        try:
            long_rows.append(run_one(adapter, case))
        except Exception as exc:
            errors.append({"phase": "long_context", "case_id": case["id"],
                           "error": f"{type(exc).__name__}: {exc}"})
    report["long_context"] = {"n_requested": len(longest), "n_succeeded": len(long_rows),
                              "rows": long_rows}

    # Reproduce the old 200 malformed requests at the parser boundary; never dispatch invalid data.
    legacy_bad = [None, "", [], {}, 0,
                  {"state": {"x": None}, "questions": {}},
                  {"state": "x", "questions": {"a": {"type": "bogus", "instructions": "", "criteria": {}}}},
                  {"state": "x", "questions": {"a": {"type": "choice", "instructions": "", "criteria": {"only": "1"}}}},
                  {"state": "x" * 100000, "questions": {"a": {"type": "choice", "instructions": "", "criteria": {"a": "1", "b": "2"}}}}]
    storm_rejected, storm_accepted, storm_exceptions = 0, 0, 0
    storm_by_index = {}
    for i in range(200):
        payload_index = i % len(legacy_bad)
        payload = legacy_bad[payload_index]
        try:
            DecisionRequest.from_json(payload if isinstance(payload, dict) else None)
            storm_accepted += 1
            outcome = "accepted"
        except ValueError:
            storm_rejected += 1
            outcome = "rejected"
        except Exception as exc:
            storm_exceptions += 1
            errors.append({"phase": "input_storm", "index": i,
                           "error": f"{type(exc).__name__}: {exc}"})
            outcome = "exception"
        per_payload = storm_by_index.setdefault(str(payload_index),
                                                {"accepted": 0, "rejected": 0, "exception": 0})
        per_payload[outcome] += 1
    report["input_storm"] = {"n": 200, "rejected": storm_rejected,
                             "accepted": storm_accepted, "unhandled_exceptions": storm_exceptions,
                             "per_payload_index": storm_by_index,
                             "runtime_calls": 0,
                             "expected_accepted_valid_oversized_payloads": 22,
                             "exact_legacy_empty_questions_replay_n": 22,
                             "exact_legacy_empty_questions_rejected": sum(
                                 1 for _ in range(22) if _rejects_empty_question_set())}

    # Cancel a streaming request after first chunk, then prove the resident runtime still works.
    cancel = cancellation_probe(adapter, same)
    try:
        reuse = run_one(adapter, same)
        reuse_ok = bool(reuse["decisions"])
    except Exception as exc:
        reuse_ok = False
        reuse = {"error": f"{type(exc).__name__}: {exc}"}
        errors.append({"phase": "cancellation_reuse", "error": reuse["error"]})
    report["cancellation_reuse"] = {"cancellation": cancel, "reused_after_cancel": reuse_ok,
                                    "reuse_result": reuse}

    # Bursty traffic is measured as HTTP response success/latency. The performance suite records
    # parsed decisions under the same worker counts; this probe checks service-level recovery.
    from deem.format import QuestionSet, build_prompt
    from deem_adapter import to_deem_question
    req = request_for(same)
    qid = next(iter(req.questions))
    body = {"prompt": build_prompt(req.state, QuestionSet({qid: to_deem_question(req.questions[qid])})),
            "n_predict": 1, "n_probs": 999, "temperature": 0, "stream": False,
            "cache_prompt": False}
    for workers in (2, 4):
        latencies, failures = [], []
        def one_request():
            start = time.perf_counter()
            try:
                response = requests.post(adapter.base_url + "/completion", json=body, timeout=600)
                response.raise_for_status()
                return (time.perf_counter() - start) * 1000, None
            except Exception as exc:
                return (time.perf_counter() - start) * 1000, f"{type(exc).__name__}: {exc}"
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futures = [pool.submit(one_request) for _ in range(20)]
            for future in as_completed(futures):
                latency, error = future.result()
                latencies.append(round(latency, 3))
                if error:
                    failures.append(error)
        report["bursts"][str(workers)] = {"workers": workers, "n_requested": 20,
                                          "n_succeeded": 20 - len(failures),
                                          "errors": failures, "latency_ms_samples": latencies}
        errors.extend({"phase": f"burst_{workers}", "error": error} for error in failures)

    # Continuous 30-minute load with one-second host/GPU resource samples.
    sampler_stop = threading.Event()
    sampler = Sampler(sampler_stop, interval=1.0)
    sampler.thread.start()
    soak_rows = []
    soak_start = time.monotonic()
    deadline = soak_start + args.soak_seconds
    soak_index = 0
    while time.monotonic() < deadline:
        case = all_cases[soak_index % len(all_cases)]
        t0 = time.perf_counter()
        try:
            result = run_one(adapter, case)
            soak_rows.append({"case_id": case["id"], "ok": True,
                              "latency_ms": result["latency_ms"],
                              "input_tokens": result.get("input_tokens")})
        except Exception as exc:
            err = f"{type(exc).__name__}: {exc}"
            errors.append({"phase": "soak", "index": soak_index, "case_id": case["id"], "error": err})
            soak_rows.append({"case_id": case["id"], "ok": False, "error": err})
            if "out of memory" in err.lower() or ("cuda" in err.lower() and "memory" in err.lower()):
                oom_count += 1
        soak_index += 1
        if soak_index % 60 == 0:
            elapsed = time.monotonic() - soak_start
            print(f"soak {elapsed:.0f}/{args.soak_seconds}s; requests={soak_index}; errors={len(errors)}", flush=True)
        remaining = args.soak_interval - (time.perf_counter() - t0)
        if remaining > 0:
            sampler_stop.wait(remaining)
    actual_soak_s = time.monotonic() - soak_start
    sampler_stop.set()
    sampler.thread.join(timeout=5)
    resource_rows = sampler.samples
    gpu_vram = [r["gpu"]["vram_used_mib"] for r in resource_rows if "gpu" in r]
    rss = [r["runner_process"]["rss_bytes"] for r in resource_rows if "runner_process" in r]
    soak_latencies = [r["latency_ms"] for r in soak_rows if r.get("ok")]
    report["soak"] = {"requested_duration_s": args.soak_seconds,
                       "duration_s": round(actual_soak_s, 3), "n_requests": len(soak_rows),
                       "n_succeeded": sum(bool(r.get("ok")) for r in soak_rows),
                       "n_failed": sum(not r.get("ok") for r in soak_rows),
                       "latency_ms_samples": soak_latencies, "rows": soak_rows,
                       "resource_samples": resource_rows,
                       "resource_sample_count": len(resource_rows),
                       "peak_vram_mib": max(gpu_vram) if gpu_vram else None,
                       "peak_runner_rss_bytes": max(rss) if rss else None,
                       "system_queue_depth": "NOT_SUPPORTED_BY_LLAMA_SERVER_ENDPOINT"}
    report["oom_count"] = oom_count
    report["errors"] = errors
    report["total_failures"] = len(errors)
    report["memory_pressure"] = {"status": "NOT_RUN",
                                 "reason": "No synthetic allocation pressure was injected; resource use was monitored under actual sustained inference."}
    report["service_lifecycle"] = {"status": "SEE lifecycle.json",
                                   "note": "Cold start and reload are measured by the PowerShell orchestration script."}
    report["completed_at_utc"] = datetime.now(timezone.utc).isoformat()
    required_ok = (report["sequential"]["n_succeeded"] == args.sequential_count and
                   report["determinism"]["n_cases"] >= 100 and
                   report["determinism"]["n_disagree"] == 0 and
                   report["repeat_identical"]["n_succeeded"] == 100 and
                   report["repeat_identical"]["n_distinct_decisions"] == 1 and
                   report["random_valid"]["n_succeeded"] == args.random_count and
                   report["long_context"]["n_succeeded"] == len(longest) and
                   report["input_storm"]["rejected"] == 178 and
                   report["input_storm"]["accepted"] == 22 and
                   report["input_storm"]["per_payload_index"].get("5", {}).get("rejected") == 22 and
                   report["input_storm"]["per_payload_index"].get("8", {}).get("accepted") == 22 and
                   report["input_storm"]["unhandled_exceptions"] == 0 and
                   report["input_storm"]["exact_legacy_empty_questions_rejected"] == 22 and
                   reuse_ok and cancel.get("cancel_sent") and
                   all(report["bursts"][str(w)]["n_succeeded"] == 20 for w in (2, 4)) and
                   report["soak"]["duration_s"] >= 1800 and
                   report["soak"]["n_failed"] == 0 and oom_count == 0 and not errors)
    report["status"] = "PASS" if required_ok else "FAIL"
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(report, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in report.items() if k not in
                      ("sequential", "repeat_identical", "random_valid", "determinism",
                       "long_context", "input_storm", "cancellation_reuse", "bursts", "soak", "errors")},
                     indent=2, ensure_ascii=False))
    print("wrote " + dest)
    return 0 if required_ok else 2


def _rejects_empty_question_set():
    try:
        DecisionRequest.from_json({"state": {"x": None}, "questions": {}})
        return False
    except ValueError:
        return True


if __name__ == "__main__":
    sys.exit(main())

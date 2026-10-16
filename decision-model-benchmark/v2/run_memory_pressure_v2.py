"""Run controlled host-memory pressure while the Q4 CUDA server serves decisions."""
from __future__ import annotations

import argparse
import json
import multiprocessing
import os
import socket
import subprocess
import sys
import time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(HERE, "lib"))
sys.path.insert(0, HERE)
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

import psutil  # noqa: E402
import requests  # noqa: E402
import records  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter  # noqa: E402
from run_context import resolve_run_dir  # noqa: E402
from run_stress_v2 import load_cases, resource_snapshot, run_one  # noqa: E402

GIB = 1024 ** 3
MIB = 1024 ** 2


def hold_memory(allocation_mib, release_event, ready_queue):
    """Touch every page so the allocation is resident, then wait for release."""
    try:
        size = allocation_mib * MIB
        block = bytearray(size)
        for offset in range(0, size, 4096):
            block[offset] = 1
        ready_queue.put({"status": "READY", "allocated_bytes": size,
                         "worker_rss_bytes": psutil.Process(os.getpid()).memory_info().rss})
        release_event.wait()
        del block
    except BaseException as exc:
        ready_queue.put({"status": "ALLOCATION_FAILED",
                         "error": f"{type(exc).__name__}: {exc}"})


def host_snapshot(phase, worker=None):
    row = {"phase": phase, "sampled_at_utc": datetime.now(timezone.utc).isoformat()}
    vm = psutil.virtual_memory()
    swap = psutil.swap_memory()
    row["ram"] = {"total_bytes": vm.total, "available_bytes": vm.available,
                   "used_bytes": vm.used, "percent": vm.percent}
    row["swap"] = {"total_bytes": swap.total, "used_bytes": swap.used,
                    "percent": swap.percent}
    if worker is not None and worker.is_alive():
        try:
            row["pressure_worker_rss_bytes"] = psutil.Process(worker.pid).memory_info().rss
        except (psutil.Error, OSError):
            row["pressure_worker_rss_bytes"] = None
    runtime = resource_snapshot()
    row["gpu"] = runtime.get("gpu")
    row["gpu_status"] = runtime.get("gpu_status")
    return row


def port_is_open(port):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.5):
            return True
    except OSError:
        return False


def wait_for_health(process, base_url, timeout_s=360):
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"llama-server exited early with code {process.returncode}")
        try:
            response = requests.get(base_url + "/health", timeout=3)
            if response.ok:
                return
        except requests.RequestException:
            pass
        time.sleep(1)
    raise TimeoutError(f"llama-server health timeout after {timeout_s}s")


def stop_server(process):
    if process is None or process.poll() is not None:
        return
    process.terminate()
    try:
        process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=10)


def candidate_cases(n):
    cases = load_cases()
    groups = records.template_groups(cases)
    selected = []
    seen = set()
    for case in sorted(cases, key=lambda row: row["id"]):
        group = groups[case["id"]]
        if group not in seen:
            selected.append(case)
            seen.add(group)
        if len(selected) == n:
            break
    if len(selected) < n:
        raise ValueError(f"only {len(selected)} independent cases available; requested {n}")
    return selected


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--run-dir", required=True)
    ap.add_argument("--allocation-mib", type=int, default=10240)
    ap.add_argument("--min-free-mib", type=int, default=6144)
    ap.add_argument("--pressure-requests", type=int, default=100)
    ap.add_argument("--recovery-requests", type=int, default=10)
    ap.add_argument("--hold-seconds", type=int, default=30)
    ap.add_argument("--port", type=int, default=8323)
    ap.add_argument("--gpu-layers", type=int, default=99)
    ap.add_argument("--out", default=None,
                    help="Write to a unique JSON path under the run's stress directory")
    args = ap.parse_args()
    if args.allocation_mib < 1024 or args.min_free_mib < 2048:
        raise SystemExit("allocation must be >=1024 MiB and free-memory reserve >=2048 MiB")
    if args.pressure_requests < 20 or args.recovery_requests < 1 or args.hold_seconds < 10:
        raise SystemExit("pressure test requires >=20 requests, >=1 recovery request, and >=10s hold")

    run_dir = resolve_run_dir(ROOT, args.run_dir)
    stress_dir = os.path.join(run_dir, "stress")
    logs_dir = os.path.join(run_dir, "logs")
    configs_dir = os.path.join(run_dir, "configs")
    os.makedirs(stress_dir, exist_ok=True)
    os.makedirs(logs_dir, exist_ok=True)
    os.makedirs(configs_dir, exist_ok=True)
    dest = (os.path.abspath(args.out) if args.out else
            os.path.join(stress_dir, "memory-pressure-review.json"))
    if os.path.commonpath([os.path.abspath(stress_dir), dest]) != os.path.abspath(stress_dir):
        raise SystemExit("memory-pressure output must stay inside this run's stress directory")
    port = args.port
    base_url = f"http://127.0.0.1:{port}"
    stem = f"server-memory-pressure-slots1-port{port}"
    stdout_path = os.path.join(logs_dir, stem + ".stdout.log")
    stderr_path = os.path.join(logs_dir, stem + ".stderr.log")
    config_path = os.path.join(configs_dir, stem + ".json")
    if any(os.path.exists(path) for path in (dest, stdout_path, stderr_path, config_path)):
        raise SystemExit("refusing to overwrite memory-pressure evidence")
    if port_is_open(port):
        raise SystemExit(f"port {port} is already in use; refusing to attach to an unknown server")

    server_exe = os.path.join(ROOT, "vendor", "llama-cuda", "llama-server.exe")
    model_path = os.path.join(ROOT, "models", "deem-9b-v1-Q4_K_M.gguf")
    if not os.path.isfile(server_exe) or not os.path.isfile(model_path):
        raise SystemExit("pinned llama-server or Q4_K_M model file is missing")
    server_args = [server_exe, "-m", model_path, "-ngl", str(args.gpu_layers),
                   "--host", "127.0.0.1", "--port", str(port), "-c", "4096", "-np", "1",
                   "-fa", "on", "--cache-type-k", "q8_0", "--cache-type-v", "q8_0",
                   "--threads", "12", "--threads-batch", "12"]

    report = {"schema": "memory-pressure-review-v1",
              "started_at_utc": datetime.now(timezone.utc).isoformat(),
              "run_id": os.path.basename(os.path.normpath(run_dir)),
              "model_path": model_path, "base_url": base_url,
              "allocation_requested_mib": args.allocation_mib,
              "minimum_free_reserve_mib": args.min_free_mib,
              "pressure_requests_requested": args.pressure_requests,
              "recovery_requests_requested": args.recovery_requests,
              "hold_seconds_requested": args.hold_seconds,
              "server_args": server_args, "snapshots": [], "errors": [],
              "oom_count": 0, "status": "RUNNING"}
    server = None
    stdout_file = stderr_file = None
    worker = None
    release_event = None
    try:
        stdout_file = open(stdout_path, "w", encoding="utf-8", errors="replace")
        stderr_file = open(stderr_path, "w", encoding="utf-8", errors="replace")
        server = subprocess.Popen(server_args, cwd=os.path.dirname(server_exe),
                                  stdout=stdout_file, stderr=stderr_file,
                                  creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        config = {"purpose": "memory-pressure", "pid": server.pid,
                  "started_at_utc": report["started_at_utc"], "base_url": base_url,
                  "model_path": model_path, "args": server_args, "gpu_layers_requested": args.gpu_layers,
                  "threads": 12, "context_size": 4096, "parallel_slots": 1,
                  "stdout_log": stdout_path, "stderr_log": stderr_path}
        with open(config_path, "w", encoding="utf-8") as f:
            json.dump(config, f, indent=2, ensure_ascii=False)
        wait_for_health(server, base_url)
        adapter = LlamaCppDeemAdapter(base_url=base_url, device="cuda")
        if adapter.load() is None:
            raise RuntimeError("llama-server health check failed")
        props = adapter._requests.get(base_url + "/props", timeout=30).json()
        report["server_props"] = {k: props.get(k) for k in
                                   ("model_path", "model_ftype", "total_slots", "default_generation_settings")}
        report["snapshots"].append(host_snapshot("server_ready"))

        cases = candidate_cases(max(3, args.pressure_requests))
        warmup_errors = []
        for case in cases[:3]:
            try:
                run_one(adapter, case)
            except Exception as exc:
                warmup_errors.append(f"{type(exc).__name__}: {exc}")
        report["warmup_requests"] = 3
        report["warmup_errors"] = warmup_errors
        if warmup_errors:
            raise RuntimeError("warm-up failed before memory pressure")

        available_before = psutil.virtual_memory().available
        required_free = args.allocation_mib * MIB + args.min_free_mib * MIB
        report["available_before_allocation_bytes"] = available_before
        report["required_available_bytes"] = required_free
        if available_before < required_free:
            report["status"] = "NOT_RUN_RESOURCE_GUARD"
            report["reason"] = "available RAM is below allocation plus the configured safety reserve"
            return write_report(dest, report)

        ctx = multiprocessing.get_context("spawn")
        release_event = ctx.Event()
        ready_queue = ctx.Queue()
        worker = ctx.Process(target=hold_memory,
                             args=(args.allocation_mib, release_event, ready_queue),
                             name="benchmark-memory-pressure-worker")
        worker.start()
        try:
            ready = ready_queue.get(timeout=180)
        except Exception as exc:
            report["errors"].append(f"memory worker did not become ready: {type(exc).__name__}: {exc}")
            report["status"] = "FAIL"
            return write_report(dest, report)
        report["allocation"] = ready
        if ready.get("status") != "READY":
            report["status"] = "NOT_RUN_ALLOCATION_FAILED"
            report["reason"] = ready.get("error", "allocation worker failed")
            return write_report(dest, report)

        report["snapshots"].append(host_snapshot("pressure_allocated", worker))
        floor = args.min_free_mib * MIB
        latencies, request_errors = [], []
        attempted = 0
        for index, case in enumerate(cases[:args.pressure_requests], 1):
            if psutil.virtual_memory().available < floor:
                report["safety_abort"] = True
                report["safety_abort_reason"] = "available RAM crossed the configured free-memory reserve"
                break
            attempted += 1
            try:
                row = run_one(adapter, case)
                if not row["decisions"]:
                    raise RuntimeError("response contained no parsed decisions")
                latencies.append(row["latency_ms"])
            except Exception as exc:
                err = f"{type(exc).__name__}: {exc}"
                request_errors.append({"case_id": case["id"], "error": err})
                if "out of memory" in err.lower() or "cuda error: out of memory" in err.lower():
                    report["oom_count"] += 1
            if index % 20 == 0 or index == args.pressure_requests:
                report["snapshots"].append(host_snapshot(f"pressure_request_{index}", worker))
            if report.get("safety_abort"):
                break

        report["pressure_requests_attempted"] = attempted
        report["pressure_requests_succeeded"] = len(latencies)
        report["pressure_request_errors"] = request_errors
        report["pressure_latency_ms"] = latencies
        report["pressure_latency_summary_ms"] = {
            "p50": round(float(__import__("statistics").median(latencies)), 3) if latencies else None,
            "p95": round(float(__import__("statistics").quantiles(latencies, n=20)[18]), 3)
            if len(latencies) >= 20 else None,
        }

        hold_deadline = time.monotonic() + args.hold_seconds
        while time.monotonic() < hold_deadline and not report.get("safety_abort"):
            report["snapshots"].append(host_snapshot("pressure_hold", worker))
            if psutil.virtual_memory().available < floor:
                report["safety_abort"] = True
                report["safety_abort_reason"] = "available RAM crossed the configured free-memory reserve during hold"
                break
            time.sleep(min(2.0, max(0.0, hold_deadline - time.monotonic())))
        report["pressure_hold_actual_s"] = round(args.hold_seconds - max(0, hold_deadline - time.monotonic()), 3)

        release_event.set()
        worker.join(timeout=60)
        report["pressure_worker_exit_code"] = worker.exitcode
        report["pressure_worker_released"] = not worker.is_alive()
        report["snapshots"].append(host_snapshot("after_pressure_release"))

        recovery_errors = []
        recovery_rows = []
        for case in cases[:args.recovery_requests]:
            try:
                recovery_rows.append(run_one(adapter, case))
            except Exception as exc:
                recovery_errors.append(f"{type(exc).__name__}: {exc}")
        report["recovery_requests_succeeded"] = len(recovery_rows)
        report["recovery_errors"] = recovery_errors
        report["snapshots"].append(host_snapshot("recovery_complete"))
        available_after = psutil.virtual_memory().available
        report["available_after_release_bytes"] = available_after
        recovery_tolerance = max(2 * GIB, args.allocation_mib * MIB // 4)
        report["memory_availability_recovered"] = available_after >= available_before - recovery_tolerance
        report["memory_recovery_tolerance_bytes"] = recovery_tolerance
        report["peak_vram_mib"] = max(
            (s.get("gpu", {}).get("vram_used_mib") for s in report["snapshots"] if s.get("gpu")),
            default=None)
        required_ok = (
            not report.get("safety_abort")
            and attempted == args.pressure_requests
            and len(latencies) == args.pressure_requests
            and not request_errors
            and report["oom_count"] == 0
            and report["pressure_worker_exit_code"] == 0
            and report["pressure_worker_released"]
            and report["recovery_requests_succeeded"] == args.recovery_requests
            and not recovery_errors
            and report["memory_availability_recovered"]
            and server.poll() is None
        )
        report["status"] = "PASS" if required_ok else "FAIL"
        return write_report(dest, report)
    except Exception as exc:
        report["status"] = "FAIL"
        report["fatal_error"] = f"{type(exc).__name__}: {exc}"
        return write_report(dest, report)
    finally:
        if release_event is not None:
            release_event.set()
        if worker is not None and worker.is_alive():
            worker.join(timeout=30)
            if worker.is_alive():
                worker.terminate()
                worker.join(timeout=10)
        stop_server(server)
        if stdout_file is not None:
            stdout_file.close()
        if stderr_file is not None:
            stderr_file.close()


def write_report(dest, report):
    report["completed_at_utc"] = datetime.now(timezone.utc).isoformat()
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(report, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in report.items()
                      if k not in ("pressure_latency_ms", "snapshots")},
                     indent=2, ensure_ascii=False))
    print("wrote " + dest)
    return 0 if report.get("status") == "PASS" else 2


if __name__ == "__main__":
    sys.exit(main())

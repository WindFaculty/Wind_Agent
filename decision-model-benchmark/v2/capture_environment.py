"""Capture reproducible hardware, software, model and live-server provenance."""
from __future__ import annotations

import argparse
import hashlib
import importlib.metadata
import json
import os
import platform
import subprocess
import sys
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.stdout.reconfigure(encoding="utf-8", errors="replace")


def run(args, timeout=20, cwd=None):
    try:
        p = subprocess.run(args, cwd=cwd, capture_output=True, text=True,
                           timeout=timeout, check=False)
        return {"returncode": p.returncode, "stdout": p.stdout.strip(),
                "stderr": p.stderr.strip()}
    except Exception as exc:
        return {"error": f"{type(exc).__name__}: {exc}"}


def sha256_path(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(8 * 1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def memory_info():
    try:
        import psutil
        m = psutil.virtual_memory()
        return {"total_bytes": m.total, "available_bytes": m.available,
                "used_bytes": m.used, "percent": m.percent}
    except Exception as exc:
        return {"status": "NOT_SUPPORTED", "reason": f"{type(exc).__name__}: {exc}"}


def package_version(name):
    try:
        return importlib.metadata.version(name)
    except importlib.metadata.PackageNotFoundError:
        return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--run-dir", required=True)
    ap.add_argument("--base-url", default=None)
    ap.add_argument("--server-log", default=None)
    args = ap.parse_args()
    model = os.path.join(ROOT, "models", "deem-9b-v1-Q4_K_M.gguf")
    with open(os.path.join(ROOT, "models", "manifest.json"), encoding="utf-8-sig") as f:
        model_manifest = json.load(f)
    git = {
        "commit": run(["git", "rev-parse", "HEAD"], cwd=ROOT),
        "status_porcelain": run(["git", "status", "--porcelain"], cwd=ROOT),
    }
    server_bin = os.path.join(ROOT, "vendor", "llama-cuda", "llama-server.exe")
    env = {
        "captured_at_utc": datetime.now(timezone.utc).isoformat(),
        "os": {"platform": platform.platform(), "system": platform.system(),
               "release": platform.release(), "version": platform.version(),
               "architecture": platform.architecture(), "machine": platform.machine()},
        "cpu": {"brand": platform.processor(), "logical_count": os.cpu_count()},
        "ram": memory_info(),
        "python": {"version": sys.version, "executable": sys.executable,
                   "packages": {name: package_version(name) for name in
                                ("torch", "transformers", "tokenizers", "requests", "psutil")}},
        "rustc": run(["rustc", "--version"]),
        "nvidia_smi_version": run(["nvidia-smi", "--version"]),
        "gpu": run(["nvidia-smi", "--query-gpu=name,memory.total,memory.used,driver_version,compute_cap,power.limit,temperature.gpu,utilization.gpu,pstate,clocks_throttle_reasons.active",
                    "--format=csv,noheader,nounits"]),
        "gpu_compute_processes": run(["nvidia-smi", "--query-compute-apps=name,pid,used_memory",
                                       "--format=csv,noheader,nounits"]),
        "cuda_toolkit_nvcc": run(["nvcc", "--version"]),
        "llama_cpp": {"binary": server_bin, "version": run([server_bin, "--version"]),
                      "binary_sha256": sha256_path(server_bin) if os.path.isfile(server_bin) else None},
        "model": {"path": model, "bytes": os.path.getsize(model) if os.path.isfile(model) else None,
                  "sha256": sha256_path(model) if os.path.isfile(model) else None,
                  "manifest": model_manifest},
        "git": git,
        "live_server": {"status": "NOT_RUN"},
    }
    if args.base_url:
        try:
            import requests
            health = requests.get(args.base_url.rstrip("/") + "/health", timeout=10)
            props_resp = requests.get(args.base_url.rstrip("/") + "/props", timeout=20)
            props_resp.raise_for_status()
            env["live_server"] = {"health_status": health.status_code,
                                  "props": props_resp.json()}
        except Exception as exc:
            env["live_server"] = {"status": "FAIL",
                                  "error": f"{type(exc).__name__}: {exc}"}
    if args.server_log and os.path.isfile(args.server_log):
        with open(args.server_log, encoding="utf-8", errors="replace") as f:
            interesting = [line.rstrip() for line in f if any(term in line.lower() for term in
                           ("cuda", "offload", "n_ctx", "gguf", "model loaded", "error", "failed"))]
        env["server_log_evidence"] = {"path": os.path.abspath(args.server_log),
                                      "relevant_lines": interesting[-100:]}
    outdir = os.path.join(os.path.abspath(args.run_dir), "environment")
    os.makedirs(outdir, exist_ok=True)
    json_path = os.path.join(outdir, "environment.json")
    md_path = os.path.join(outdir, "environment.md")
    if os.path.exists(json_path) or os.path.exists(md_path):
        raise SystemExit(f"refusing to overwrite environment snapshot under {outdir}")
    with open(json_path, "w", encoding="utf-8") as f:
        json.dump(env, f, indent=2, ensure_ascii=False, default=str)
    gpu = env["gpu"].get("stdout", "unavailable")
    model_hash = env["model"].get("sha256") or "unavailable"
    md = ("# Môi trường benchmark Deem-9B-v1 Q4_K_M\n\n"
          f"- Chụp lúc (UTC): `{env['captured_at_utc']}`\n"
          f"- OS: `{platform.platform()}`\n"
          f"- CPU: `{platform.processor()}`; logical CPUs: `{os.cpu_count()}`\n"
          f"- GPU sample: `{gpu}`\n"
          f"- llama.cpp: `{env['llama_cpp']['version'].get('stdout', 'unavailable')}`\n"
          f"- GGUF bytes: `{env['model']['bytes']}`\n"
          f"- GGUF SHA-256: `{model_hash}`\n"
          f"- Live server: `{env['live_server'].get('status', 'captured')}`\n\n"
          "Chi tiết đầy đủ, command output và model manifest nằm trong `environment.json`.\n")
    with open(md_path, "w", encoding="utf-8") as f:
        f.write(md)
    print(json.dumps({"environment_json": json_path, "environment_md": md_path,
                      "model_sha256": model_hash, "gpu": gpu}, indent=2,
                     ensure_ascii=False))
    return 0 if env["model"].get("sha256") else 2


if __name__ == "__main__":
    sys.exit(main())

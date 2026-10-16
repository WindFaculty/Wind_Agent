"""Render the llama-server tuning sweep summary from per-config JSON files.

Usage:
    python v2/summarize_tuning.py <tuning-run-dir>

Reads `<dir>/*.json` (produced by tune_perf_v2.py), writes `summary.json` and
`summary.md` beside them. Blocks that are NOT_SUPPORTED or MISSING are carried
through as such — the summary never backfills a number it did not measure.
"""
from __future__ import annotations

import json
import os
import sys
from datetime import datetime, timezone

sys.stdout.reconfigure(encoding="utf-8", errors="replace")


def block_of(config, name):
    for block in config.get("blocks", []):
        if block.get("block") == name:
            return block
    return {}


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: summarize_tuning.py <tuning-run-dir>")
    run_dir = os.path.abspath(sys.argv[1])
    configs = []
    for name in sorted(os.listdir(run_dir)):
        if name == "summary.json" or not name.endswith(".json"):
            continue
        with open(os.path.join(run_dir, name), encoding="utf-8-sig") as handle:
            payload = json.load(handle)
        if "config_id" in payload:
            configs.append(payload)
    if not configs:
        raise SystemExit(f"no per-config JSON found in {run_dir}")

    reference = None
    for config in configs:
        for row in config.get("stability", []):
            if row.get("status") == "OK" and reference is None:
                reference = (config["config_id"], {r["case_id"]: r["answer"]
                                                   for r in config["stability"]
                                                   if r.get("status") == "OK"})
                break
        if reference:
            break

    rows = []
    for config in configs:
        stability = [r for r in config.get("stability", []) if r.get("status") == "OK"]
        mismatch = []
        if reference and reference[0] != config["config_id"]:
            baseline = reference[1]
            mismatch = [r["case_id"] for r in stability
                        if baseline.get(r["case_id"]) not in (None, r["answer"])]
        repeats_ok = all(r.get("argmax_repeatable") for r in stability) if stability else None
        rows.append({
            "config_id": config["config_id"],
            "slots": config.get("props", {}).get("total_slots"),
            "total_ctx": config.get("server_total_context"),
            "per_slot_ctx": config.get("per_slot_ctx"),
            "server_args": config.get("server_args"),
            "startup_s": config.get("server_startup_s"),
            "main_p50_ms": block_of(config, "main-ctx128-conc1").get("ms_p50"),
            "main_p95_ms": block_of(config, "main-ctx128-conc1").get("ms_p95"),
            "main_dec_s": block_of(config, "main-ctx128-conc1").get("decisions_per_s_wall"),
            "conc4_dec_s": block_of(config, "conc4-ctx256").get("decisions_per_s_wall"),
            "conc4_p50_ms": block_of(config, "conc4-ctx256").get("ms_p50"),
            "long_ctx_status": block_of(config, "long-ctx3200-conc1").get("status",
                                                                          "OK" if block_of(config, "long-ctx3200-conc1") else "MISSING"),
            "long_ctx_p50_ms": block_of(config, "long-ctx3200-conc1").get("ms_p50"),
            "nprobs64_p50_ms": block_of(config, "nprobs64-ctx128").get("ms_p50"),
            "peak_vram_mib": max(
                (b.get("peak_vram_mib") or 0) for b in config.get("blocks", [])),
            "stability_repeatable": repeats_ok,
            "stability_argmax_mismatch_vs": reference[0] if reference else None,
            "stability_mismatches": mismatch,
        })

    summary = {
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "run_dir": run_dir,
        "configs": rows,
    }
    with open(os.path.join(run_dir, "summary.json"), "w", encoding="utf-8") as handle:
        json.dump(summary, handle, indent=2, ensure_ascii=False)

    def fmt(value, digits=1):
        return "n/a" if value in (None, 0) else (f"{value:.{digits}f}" if isinstance(value, float)
                                                 else str(value))

    lines = [
        "# llama-server tuning summary",
        "",
        f"Run: `{os.path.basename(run_dir)}` — generated {summary['generated_at']}.",
        "",
        "| config | slots | ctx | per-slot | startup s | p50 ms | p95 ms | dec/s c1 | "
        "dec/s c4 | conc4 p50 | long3200 | nprobs64 p50 | peak VRAM MiB | stable |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---|",
    ]
    for row in rows:
        lines.append(
            f"| {row['config_id']} | {row['slots']} | {row['total_ctx']} | "
            f"{row['per_slot_ctx']} | {fmt(row['startup_s'])} | {fmt(row['main_p50_ms'])} | "
            f"{fmt(row['main_p95_ms'])} | {fmt(row['main_dec_s'], 2)} | "
            f"{fmt(row['conc4_dec_s'], 2)} | {fmt(row['conc4_p50_ms'])} | "
            f"{row['long_ctx_status']} {fmt(row['long_ctx_p50_ms'])} | "
            f"{fmt(row['nprobs64_p50_ms'])} | {row['peak_vram_mib']} | "
            f"{'yes' if row['stability_repeatable'] else 'NO'} "
            f"{'' if not row['stability_mismatches'] else 'mismatch: ' + ','.join(row['stability_mismatches'])} |"
        )
    with open(os.path.join(run_dir, "summary.md"), "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())

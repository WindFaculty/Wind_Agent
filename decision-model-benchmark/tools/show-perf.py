"""Condense performance-results.json into the table used by the reports."""
import json
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

d = json.load(open(os.path.join(ROOT, "results", "performance", "performance-results.json"), encoding="utf-8"))

for r in d["runs"]:
    print(f"\n=== {r['config']} ===")
    print(f"cold_start_ms={r['cold_start_ms']}  vram_after_load={r['vram_after_load'].get('vram_used_mib')} MiB")
    hdr = f'{"ctx":>6}{"q":>4}{"conc":>6}{"p50":>9}{"p90":>9}{"p95":>9}{"p99":>9}{"dec/s":>9}{"wall_dec/s":>12}'
    print(hdr)
    print("-" * len(hdr))
    for w in r["workloads"]:
        if w.get("status") == "NOT_SUPPORTED":
            print(f'{w["context_tokens"]:>6}{"-":>4}{"-":>6}   {w["reason"]}')
            continue
        print(f'{w["context_tokens"]:>6}{w["questions_per_request"]:>4}{w["concurrency"]:>6}'
              f'{w["ms_per_decision_p50"]:>9}{w["ms_per_decision_p90"]:>9}'
              f'{w["ms_per_decision_p95"]:>9}{w["ms_per_decision_p99"]:>9}'
              f'{w["decisions_per_second"]:>9}{(w.get("throughput_decisions_per_s_wall") or 0):>12}')
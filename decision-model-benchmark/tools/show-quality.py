"""Print the quality-results table. Used for quick inspection between phases."""
import io
import json
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, "results", "quality", "quality-results.json")
d = json.load(io.open(path, encoding="utf-8"))
print(f'n_cases = {d["n_cases"]}')
hdr = f'{"config":<24}{"choice":>8}{"noul":>8}{"score":>8}{"en":>8}{"vi":>8}{"gap":>8}{"critErr":>9}{"p50ms":>9}{"p95ms":>9}{"/s":>8}'
print(hdr)
print("-" * len(hdr))
for r in d["results"]:
    t = r["types"]
    la = r["language_accuracy"]
    print(f'{r["config"]["name"]:<24}'
          f'{t["choice"]["accuracy"]:>8}{t["noul"]["accuracy"]:>8}{t["score"]["accuracy"]:>8}'
          f'{la["en"]:>8}{la["vi"]:>8}{r["language_gap"]:>8}'
          f'{r["critical_error_rate"]:>9}'
          f'{r["latency_ms"]["p50"]:>9}{r["latency_ms"]["p95"]:>9}'
          f'{r["throughput_cases_per_s"]:>8}')
print()
for r in d["results"]:
    t = r["types"]["choice"]
    print(f'{r["config"]["name"]:<24} macroF1={t["macro_f1"]} ece={t["ece"]} '
          f'brier={t["brier"]} logloss={t["log_loss"]} balAcc={t["balanced_accuracy"]}')
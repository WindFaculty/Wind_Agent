"""Parity root-cause probe (plan rule 12: reproduce, then explain, then fix).

The BF16-vs-Q4_K_M comparison in smoke_deem.py produced 2 argmax flips. Two
competing explanations:

  H1 quantization  - Q4_K_M perturbs the letter logits enough to cross a
                     decision boundary (expected; documented risk).
  H2 harness bug   - the llama.cpp path reads the wrong thing (wrong slot,
                     CUDA kernel divergence, letter-id mismatch).

H2 is falsifiable: run the SAME Q4_K_M weights through llama.cpp's CPU backend
(-ngl 0). If CUDA and CPU llama.cpp agree with each other and both disagree
with bf16 torch, the discrepancy lives in the quantization, not in the readout
path. This script records that, plus repeat-call determinism.
"""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.dirname(HERE))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from deem_adapter import LlamaCppDeemAdapter, TorchDeemAdapter  # noqa: E402
from smoke_deem import CASES, build_req, decision_of, flat_probs  # noqa: E402


def run(adapter, req):
    r = adapter.run(req)
    return {q: decision_of(r.answers[q]) for q in req.questions}, r


def main():
    gpu = LlamaCppDeemAdapter(base_url="http://127.0.0.1:8321")
    cpu = LlamaCppDeemAdapter(base_url="http://127.0.0.1:8322")
    gpu.load(); cpu.load()

    print("loading BF16 reference on CPU...", flush=True)
    ref = TorchDeemAdapter(device="cpu", batch_size=1)
    print("reference loaded", flush=True)

    rows = []
    disagreements = {"gpu_vs_cpu": 0, "gpu_vs_ref": 0, "cpu_vs_ref": 0}

    for c in CASES:
        req = build_req(c)
        gd, gr = run(gpu, req)
        cd, cr = run(cpu, req)
        rd, rr = run(ref, req)
        # repeat determinism on the GPU backend
        gd2, _ = run(gpu, req)
        det = (gd == gd2)

        for qid in req.questions:
            a, b, r_ = gd[qid], cd[qid], rd[qid]
            gp, cp, rp = flat_probs(gr.answers[qid]), flat_probs(cr.answers[qid]), flat_probs(rr.answers[qid])
            common = sorted(set(gp) & set(cp) & set(rp))
            gpu_cpu_diff = max((abs(gp[x] - cp[x]) for x in common), default=0.0)
            gpu_ref_diff = max((abs(gp[x] - rp[x]) for x in common), default=0.0)
            cpu_ref_diff = max((abs(cp[x] - rp[x]) for x in common), default=0.0)
            disagreements["gpu_vs_cpu"] += int(a != b)
            disagreements["gpu_vs_ref"] += int(a != r_)
            disagreements["cpu_vs_ref"] += int(b != r_)
            rows.append({
                "case": c["id"], "question": qid, "type": gr.answers[qid].get("type"),
                "bf16_ref": r_, "llamacpp_cuda": a, "llamacpp_cpu": b,
                "gpu_vs_cpu_agree": a == b,
                "gpu_vs_ref_agree": a == r_,
                "cpu_vs_ref_agree": b == r_,
                "gpu_deterministic": det,
                "max_abs_diff_gpu_cpu": round(gpu_cpu_diff, 6),
                "max_abs_diff_gpu_ref": round(gpu_ref_diff, 6),
                "max_abs_diff_cpu_ref": round(cpu_ref_diff, 6),
            })

    n = len(rows)
    out = {
        "check": "deem_parity_root_cause",
        "n_decisions": n,
        "disagreements": disagreements,
        "gpu_cpu_agreement_rate": round(1 - disagreements["gpu_vs_cpu"] / n, 4),
        "gpu_ref_agreement_rate": round(1 - disagreements["gpu_vs_ref"] / n, 4),
        "cpu_ref_agreement_rate": round(1 - disagreements["cpu_vs_ref"] / n, 4),
        "verdict": (
            "H2_REJECTED_quantization_cause" if disagreements["gpu_vs_cpu"] == 0
            else "H2_POSSIBLE_readout_path_bug"
        ),
        "gpu_deterministic_all": all(r["gpu_deterministic"] for r in rows),
        "cases": rows,
    }
    dest = os.path.join(ROOT, "results", "raw", "deem-parity-rootcause.json")
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    for r in rows:
        if not r["gpu_vs_ref_agree"] or not r["gpu_vs_cpu_agree"]:
            print(f'  {r["case"]:<22} {r["type"]:<6} bf16={str(r["bf16_ref"]):<9} '
                  f'cuda={str(r["llamacpp_cuda"]):<9} cpu={str(r["llamacpp_cpu"]):<9} '
                  f'|d(cuda,cpu)={r["max_abs_diff_gpu_cpu"]:<9} |d(cuda,ref)={r["max_abs_diff_gpu_ref"]}')
    print(json.dumps({k: v for k, v in out.items() if k != "cases"}, indent=2))


if __name__ == "__main__":
    main()
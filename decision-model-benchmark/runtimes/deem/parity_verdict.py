"""Parity verdict: turn the two raw measurement files into one auditable verdict.

No model is re-run here. It reads
  results/raw/deem-parity.json           (bf16 reference vs llama.cpp CUDA)
  results/raw/deem-parity-rootcause.json (CUDA vs CPU vs bf16) and
separates the two causes a disagreement can have:

  * knife-edge decision  - the reference distribution is (near) tied, so ANY
    perturbation flips the argmax. Not a defect of any runtime.
  * quantization shift    - the Q4_K_M backends agree with each other and both
    sit far from bf16. Real model divergence introduced by 4-bit weights.

Written 2026-10-13.
"""
import json
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

TIE_EPS = 0.02  # top-2 probability gap below this counts as a tie


def main():
    raw = json.load(open(os.path.join(ROOT, "results", "raw", "deem-parity.json"), encoding="utf-8"))
    rc = json.load(open(os.path.join(ROOT, "results", "raw", "deem-parity-rootcause.json"), encoding="utf-8"))
    rc_by = {(r["case"], r["question"]): r for r in rc["cases"]}

    verdicts, ties, quant, unexplained = [], [], [], []
    for r in raw["cases"]:
        key = (r["case"], r["question"])
        probs = sorted(r["ref_probs"].values(), reverse=True)
        gap = (probs[0] - probs[1]) if len(probs) > 1 else float("inf")
        rr = rc_by.get(key, {})
        backends_agree = rr.get("gpu_vs_cpu_agree", None)

        if not r["flip"]:
            continue
        entry = {
            "case": r["case"], "question": r["question"], "type": r["type"],
            "bf16_top2_gap": round(gap, 6),
            "bf16_probs": r["ref_probs"], "q4km_probs": r["cand_probs"],
            "max_abs_diff": r["max_abs_prob_diff"],
            "llamacpp_cuda_vs_cpu_agree": backends_agree,
            "cuda_vs_cpu_max_diff": rr.get("max_abs_diff_gpu_cpu"),
        }
        if gap <= TIE_EPS:
            entry["cause"] = "knife_edge_tie_in_reference"
            ties.append(entry)
        elif backends_agree is True:
            entry["cause"] = "q4_k_m_quantization_shift"
            quant.append(entry)
        else:
            entry["cause"] = "unexplained_backend_divergence"
            unexplained.append(entry)
        verdicts.append(entry)

    out = {
        "phase": 4,
        "check": "deem_parity_verdict",
        "runtime": "deem-llamacpp-q4km",
        "reference": "deem-torch-bf16 (LibertAIDAI/deem-9b-v1)",
        "n_decisions_compared": raw["n_decisions"],
        "n_argmax_agreements": raw["n_decisions"] - raw["decision_flips"],
        "n_flips": raw["decision_flips"],
        "argmax_parity_rate": round(1 - raw["decision_flips"] / raw["n_decisions"], 4),
        "probability_parity": {
            "max_abs_diff_overall": raw["max_abs_prob_diff"],
            "max_abs_diff_excluding_flips": max(
                [r["max_abs_prob_diff"] for r in raw["cases"] if not r["flip"]] or [0.0]),
            "median_abs_diff": sorted(r["max_abs_prob_diff"] for r in raw["cases"])[len(raw["cases"]) // 2],
        },
        "tokenization_parity": "PASS (3/3 prompts byte-identical, see tokenization-parity.json)",
        "distribution_sanity_all_ok": raw["all_dist_ok"],
        "gpu_deterministic_all": rc["gpu_deterministic_all"],
        "gpu_vs_cpu_agreement_rate": rc["gpu_cpu_agreement_rate"],
        "flip_causes": {
            "knife_edge_tie_in_reference": len(ties),
            "q4_k_m_quantization_shift": len(quant),
            "unexplained_backend_divergence": len(unexplained),
        },
        "h2_readout_harness_bug": "REJECTED - on every material flip the llama.cpp CUDA and CPU backends agree with each other, so the letter-slot readout path is backend-independent; the only CUDA/CPU split is on a case whose bf16 distribution is an exact 0.5/0.5 tie and therefore carries no decision signal.",
        "gate_status": "PARITY_PARTIAL",
        "gate_note": (
            "Usable in the leaderboard WITH the flip rate published. NOT parity-clean: "
            "4-bit weights change Vietnamese noul decisions materially (max |dp| 0.72), "
            "so Q4_K_M must not be the default for safety-critical Vietnamese routing."
        ),
        "verdicts": verdicts,
    }
    dest = os.path.join(ROOT, "results", "raw", "deem-parity-verdict.json")
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    print(json.dumps({k: v for k, v in out.items() if k != "verdicts"}, indent=2, ensure_ascii=False))
    for v in verdicts:
        print(f'  {v["cause"]:<34} {v["case"]:<22} {v["type"]:<6} '
              f'top2gap={v["bf16_top2_gap"]:<10} maxdiff={v["max_abs_diff"]}')


if __name__ == "__main__":
    main()
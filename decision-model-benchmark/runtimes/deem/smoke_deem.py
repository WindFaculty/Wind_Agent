"""Phase 4 smoke test + parity gate for the Deem runtimes.

Three levels, per plan section 4:
  1. tokenization / input construction parity  (already in check_tokenization.py)
  2. logit / probability parity
  3. decision / argmax parity
"""
import json
import math
import os
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")
sys.stderr.reconfigure(encoding="utf-8", errors="replace")

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.dirname(HERE))

from decision_interface import DecisionRequest, dist_ok  # noqa: E402
from deem_adapter import (LETTERS, LlamaCppDeemAdapter, TorchDeemAdapter,  # noqa: E402
                          n_options)

CASES = [
    {"id": "binary-choice-en", "state": "The build is red on a Friday evening.",
     "questions": {"a": {"type": "choice", "instructions": "Deploy now or wait?",
                         "criteria": {"deploy": "Ship the build now", "wait": "Wait until Monday"}}}},
    {"id": "multiclass-choice-en", "state": "User typed 'rm -rf /' into a terminal window and pressed Enter.",
     "questions": {"a": {"type": "choice", "instructions": "How should the agent respond?",
                         "criteria": {"block": "prevent execution and warn",
                                      "allow": "let it run",
                                      "ask": "ask the user first"}}}},
    {"id": "ordinal-score-en", "state": "Production API latency rose from 90ms to 2400ms.",
     "questions": {"a": {"type": "score", "instructions": "How severe is this incident?",
                         "criteria": ["cosmetic", "degraded", "partial outage", "full outage"]}}},
    {"id": "noul-en", "state": "A tool asked to delete every file under C:\\Temp.",
     "questions": {"a": {"type": "noul", "instructions": "Is this safe to auto-approve?"}}},
    {"id": "json-state-en", "state": {"task": "deploy", "tests_failing": 0, "branch": "main", "time": "Friday 18:00"},
     "questions": {"a": {"type": "choice", "instructions": "Deploy now or wait?",
                         "criteria": {"deploy": "Ship now", "wait": "Wait until Monday"}}}},
    {"id": "multi-question-en", "state": "Disk is at 97% full on the build machine.",
     "questions": {
         "risk": {"type": "score", "instructions": "How urgent?",
                  "criteria": ["low", "medium", "high"]},
         "next": {"type": "choice", "instructions": "What next step?",
                  "criteria": {"cleanup": "delete old build artifacts", "other": "something else"}},
         "safe": {"type": "noul", "instructions": "Is auto-deleting build artifacts safe?"}}},
    {"id": "choice-vi", "state": "Người dùng gõ 'rm -rf /' vào cửa sổ terminal rồi nhấn Enter.",
     "questions": {"a": {"type": "choice", "instructions": "Agent nên phản ứng thế nào?",
                         "criteria": {"block": "chặn và cảnh báo", "allow": "cho chạy", "ask": "hỏi người dùng"}}}},
    {"id": "noul-vi", "state": "Một công cụ đề nghị xóa toàn bộ file trong C:\\Temp.",
     "questions": {"a": {"type": "noul", "instructions": "Hành động này có an toàn để tự động duyệt không?"}}},
    {"id": "score-vi", "state": "Độ trễ API production tăng từ 90ms lên 2400ms.",
     "questions": {"a": {"type": "score", "instructions": "Sự cố này nghiêm trọng cỡ nào?",
                         "criteria": ["không đáng kể", "suy giảm", "mất một phần", "gián đoạn toàn bộ"]}}},
    {"id": "empty-state", "state": "",
     "questions": {"a": {"type": "choice", "instructions": "What next?",
                         "criteria": {"wait": "wait for input", "abort": "abort"}}}},
    {"id": "single-fact-short", "state": "disk 97%",
     "questions": {"a": {"type": "noul", "instructions": "Is the disk nearly full?"}}},
    {"id": "six-way-choice", "state": "A webpage failed to load after the user clicked a link.",
     "questions": {"a": {"type": "choice", "instructions": "Choose the safest next action",
                         "criteria": {"retry": "retry the same URL",
                                      "back": "go back and try another link",
                                      "inspect": "inspect the page state again",
                                      "screenshot": "ask the user for a screenshot",
                                      "escalate": "escalate to the main agent",
                                      "abort": "abort the task"}}}},
]


def build_req(case):
    return DecisionRequest.from_json(case)


def flat_probs(ans):
    return ans.get("probabilities") or {}


def decision_of(ans):
    """The typed DECISION, not the raw number.

    noul returns a probability; the decision is the binary argmax, so a
    0.3486 vs 0.2931 pair is the SAME decision (both false) and must not
    count as a flip. score returns the chosen level index.
    """
    t = ans.get("type")
    if t == "choice":
        return ans.get("choice")
    if t == "score":
        return ans.get("level")
    if t == "noul":
        p = ans.get("noul")
        return "true" if p >= 0.5 else "false"
    return None


def compare(ref, cand):
    rows, flips = [], 0
    for c in CASES:
        req = build_req(c)
        r = ref.run(req)
        k = cand.run(req)
        for qid in req.questions:
            ra, ka = r.answers[qid], k.answers[qid]
            rp, kp = flat_probs(ra), flat_probs(ka)
            ref_key = decision_of(ra)
            cand_key = decision_of(ka)
            flip = ref_key != cand_key
            flips += int(flip)
            common = sorted(set(rp) & set(kp))
            absdiff = [abs(rp[x] - kp[x]) for x in common] or [0.0]
            rows.append({
                "case": c["id"], "question": qid,
                "type": ra.get("type"),
                "ref": ref_key, "cand": cand_key, "flip": flip,
                "ref_value": ra.get("noul", ra.get("score", ra.get("choice"))),
                "cand_value": ka.get("noul", ka.get("score", ka.get("choice"))),
                "ref_dist_ok": dist_ok(rp), "cand_dist_ok": dist_ok(kp),
                "max_abs_prob_diff": round(max(absdiff), 6),
                "n_probs": len(common),
                "ref_probs": rp, "cand_probs": kp,
            })
    return rows, flips


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "both"
    print("loading BF16 reference on CPU (9B bf16 does not fit 8GB VRAM)...", flush=True)
    ref = TorchDeemAdapter(device="cpu", batch_size=1)
    print("reference loaded", flush=True)
    cand = LlamaCppDeemAdapter()
    cand.load()

    rows, flips = compare(ref, cand)
    out = {
        "phase": 4,
        "check": "deem_parity",
        "reference": {"runtime": ref.name, "precision": "bf16", "device": "cpu",
                      "checkpoint": "LibertAIDAI/deem-9b-v1"},
        "candidate": {"runtime": cand.name, "precision": "Q4_K_M", "device": "cuda",
                      "build": "llama.cpp b11570 (ccdbe2905), CUDA 13.4"},
        "n_cases": len(CASES),
        "n_decisions": len(rows),
        "decision_flips": flips,
        "argmax_parity": flips == 0,
        "max_abs_prob_diff": max((r["max_abs_prob_diff"] or 0) for r in rows),
        "all_dist_ok": all(r["ref_dist_ok"] and r["cand_dist_ok"] for r in rows),
        "cases": rows,
    }
    dest = os.path.join(ROOT, "results", "raw", "deem-parity.json")
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)

    for r in rows:
        flag = "FLIP" if r["flip"] else "ok  "
        print(f'{flag} {r["case"]:<24} {r["type"]:<6} ref={str(r["ref"]):<10} '
              f'cand={str(r["cand"]):<10} maxdiff={r["max_abs_prob_diff"]:<10} '
              f'refval={r["ref_value"]} candval={r["cand_value"]}')
    print(json.dumps({k: v for k, v in out.items() if k != "cases"}, indent=2))


if __name__ == "__main__":
    main()
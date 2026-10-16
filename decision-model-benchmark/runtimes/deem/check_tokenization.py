"""Tokenization parity gate: HF tokenizer (reference) vs llama.cpp tokenizer.

Phase 4 level-1 check. Writes results/raw/tokenization-parity.json.
"""
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))

from transformers import AutoTokenizer  # noqa: E402

LLAMA_TOKENIZE = os.path.join(ROOT, "vendor", "llama-cuda", "llama-tokenize.exe")


def llama_tokens(text):
    out = subprocess.run(
        [LLAMA_TOKENIZE, "-m", os.path.join(ROOT, "models", "deem-9b-v1-Q4_K_M.gguf"),
         "-p", text, "--ids", "--no-bos"],
        capture_output=True, text=True, timeout=600,
    )
    ids = []
    for line in out.stdout.splitlines():
        line = line.strip()
        if line.startswith("["):
            ids = json.loads(line)
    return ids, out.stdout + out.stderr


def main():
    from deem.format import build_prompt, ChoiceQuestion, NoulQuestion, QuestionSet

    hf = AutoTokenizer.from_pretrained(os.path.join(ROOT, "models", "deem-9b-v1-bf16"))

    qs = QuestionSet.of(
        deploy=ChoiceQuestion(
            instructions="Deploy now or wait?",
            options=["deploy", "wait"],
            descriptions=["Ship the build now", "Wait until Monday"],
        ),
        risky=NoulQuestion(instructions="Is this safe to auto-approve?"),
    )
    prompts = [
        build_prompt("The build is red on a Friday evening.", qs),
        build_prompt("Xin chào, bản build đỏ vào chiều thứ Sáu.", qs),
        build_prompt({"task": "deploy", "files_changed": 12, "branch": "main"}, qs),
    ]

    rows = []
    for i, p in enumerate(prompts):
        hf_ids = hf.encode(p, add_special_tokens=False)
        lm_ids, raw = llama_tokens(p)
        match = list(hf_ids) == list(lm_ids)
        rows.append({
            "case": i,
            "prompt_sha_prefix": p[:60],
            "hf_len": len(hf_ids),
            "llama_len": len(lm_ids),
            "identical": match,
            "hf_first10": list(hf_ids[:10]),
            "llama_first10": list(lm_ids[:10]),
            "hf_last5": list(hf_ids[-5:]),
            "llama_last5": list(lm_ids[-5:]),
        })
        if not match:
            rows[-1]["llama_raw_tail"] = raw[-1500:]

    out = {
        "check": "tokenization_parity",
        "reference": "transformers AutoTokenizer (LibertAIDAI/deem-9b-v1)",
        "candidate": "llama.cpp b11570 llama-tokenize --no-bos",
        "add_special_tokens": False,
        "cases": rows,
        "all_identical": all(r["identical"] for r in rows),
    }
    dest = os.path.join(ROOT, "results", "raw", "tokenization-parity.json")
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    print(json.dumps({k: v for k, v in out.items() if k != "cases"}, indent=2))
    for r in rows:
        print("case", r["case"], "hf", r["hf_len"], "llama", r["llama_len"], "identical", r["identical"])
        if not r["identical"]:
            print("   hf  ", r["hf_first10"], r["hf_last5"])
            print("   llama", r["llama_first10"], r["llama_last5"])


if __name__ == "__main__":
    main()
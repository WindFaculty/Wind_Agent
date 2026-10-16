"""Deem adapters: official PyTorch reference + llama.cpp candidate.

Both produce the *same* typed decision semantics by reading the answer-slot
letter logits, per vendor/deem/src/deem/format.py:

  * prompt:  build_prompt()  (canonical JSON state, ``Answer k: (`` slot)
  * readout: letter-logit vector -> softmax over the *valid* letters only
  * noul:    the 2-letter binary readout [not-true, true] -> softmax[1]

The llama.cpp candidate reads ``top_logprobs`` from /completion at n_probs=999,
keeps the single-uppercase-letter rows, and re-normalises over the valid letters.
That renormalisation is exact: softmax(z_S) for a subset S is invariant to the
additive constant that separates log-softmax-over-full-vocab from raw logits,
because the top_logprobs ARE a log-softmax of the full row.  We still record the
raw logprob gap against the reference so the claim is measured, not assumed.
"""
from __future__ import annotations

import json
import math
import os
import sys
import time
from typing import Dict, List

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from decision_interface import (Adapter, CHOICE, DecisionRequest,  # noqa: E402
                                DecisionResponse, NOUL, SCORE)
from deem.format import (ChoiceQuestion, NoulQuestion, ScoreQuestion,  # noqa: E402
                         QuestionSet, build_prompt)

LETTERS = [chr(ord("A") + i) for i in range(26)]


def to_deem_question(q):
    if q.type == CHOICE:
        opts = list(q.criteria)
        # deem.primitives.ChoiceQuestion.descriptions is a list PARALLEL to
        # options (entry i describes options[i]); our wire form is a dict.
        descs = None
        if isinstance(q.descriptions, dict):
            descs = [q.descriptions.get(o) for o in opts]
        return ChoiceQuestion(instructions=q.instructions, options=opts,
                              descriptions=descs)
    if q.type == SCORE:
        return ScoreQuestion(instructions=q.instructions, levels=list(q.criteria))
    return NoulQuestion(instructions=q.instructions, if_true=q.if_true, if_false=q.if_false)


def to_deem_qset(req: DecisionRequest) -> QuestionSet:
    return QuestionSet({qid: to_deem_question(q) for qid, q in req.questions.items()})


def options_of(q):
    if q.type == CHOICE:
        return list(q.criteria)
    if q.type == SCORE:
        return list(q.criteria)
    return ["false", "true"]  # noul binary readout


def n_options(q):
    if q.type == NOUL:
        return 2
    return len(options_of(q))


def decode_slot(logits: List[float], q):
    """letter logits -> typed answer dict. Mirrors deem.format._read_* exactly."""
    n = len(options_of(q))
    z = logits[:n]
    m = max(z)
    exps = [math.exp(x - m) for x in z]
    total = sum(exps)
    probs = [e / total for e in exps]

    if q.type == NOUL:
        value = probs[1]
        return {"type": "noul", "noul": round(value, 6),
                "probabilities": {"false": round(probs[0], 6), "true": round(probs[1], 6)},
                "confidence": round(abs(2 * value - 1), 6),
                "abstain": bool(value < 0.5)}

    opts = options_of(q)
    pm = dict(zip(opts, probs))
    best = max(range(len(opts)), key=lambda i: probs[i])
    conf = 1.0 if len(probs) <= 1 else (len(probs) * probs[best] - 1) / (len(probs) - 1)
    if q.type == SCORE:
        # `level` is the INTEGER INDEX so both runtimes expose the same field;
        # `level_text` keeps the human-readable label.
        return {"type": "score", "score": best,
                "level": best, "level_text": opts[best],
                "probabilities": {str(i): round(p, 6) for i, p in enumerate(probs)},
                "expected": round(sum(i * p for i, p in enumerate(probs)), 6),
                "confidence": round(conf, 6)}
    return {"type": "choice", "choice": opts[best],
            "probabilities": {o: round(p, 6) for o, p in pm.items()},
            "confidence": round(conf, 6)}


# --------------------------------------------------------------------------
# A. Official PyTorch reference (BF16 checkpoint)
# --------------------------------------------------------------------------

class TorchDeemAdapter(Adapter):
    """Reference runtime. Mirrors serve/deem_server.py:181 TorchBackend.

    Right-padded batch, no special tokens, letter logits taken from the
    pretrained LM-head rows at the answer slot. bf16 autocast on cuda.
    """
    name = "deem-torch-bf16"

    def __init__(self, checkpoint=None, device="cuda", batch_size=1, model_name="deem-9b-v1"):
        super().__init__()
        import torch
        from transformers import AutoModelForCausalLM, AutoTokenizer
        self._torch = torch
        self.checkpoint = checkpoint or os.path.join(ROOT, "models", "deem-9b-v1-bf16")
        self.device = device if (device == "cpu" or torch.cuda.is_available()) else "cpu"
        self.batch_size = batch_size
        self.model_name = model_name
        self.tokenizer = AutoTokenizer.from_pretrained(self.checkpoint)
        self.model = AutoModelForCausalLM.from_pretrained(self.checkpoint, dtype=torch.bfloat16)
        self.model.to(self.device)
        self.model.eval()
        self.letter_ids = torch.tensor(
            [self.tokenizer.encode(ch, add_special_tokens=False)[0] for ch in LETTERS],
            device=self.device,
        )
        self.pad_id = self.tokenizer.pad_token_id or self.tokenizer.eos_token_id or 0
        self.model_name = model_name

    def load(self):
        return 0.0  # already loaded in __init__

    def _forward(self, encoded):
        torch = self._torch
        max_len = max(len(x) for x in encoded)
        input_ids = torch.full((len(encoded), max_len), self.pad_id, dtype=torch.long)
        for j, ids in enumerate(encoded):
            input_ids[j, : len(ids)] = torch.tensor(ids, dtype=torch.long)
        input_ids = input_ids.to(self.device)
        with torch.autocast(self.device, dtype=torch.bfloat16, enabled=self.device.startswith("cuda")):
            hidden = self.model.model(input_ids=input_ids).last_hidden_state
        out = []
        for j, ids in enumerate(encoded):
            logits = self.model.lm_head(hidden[j, len(ids) - 1, :]).float()
            out.append(logits.index_select(0, self.letter_ids).tolist())
        return out, [len(x) for x in encoded]

    def decide(self, req: DecisionRequest) -> DecisionResponse:
        torch = self._torch
        qset = to_deem_qset(req)
        prompts = []
        for qid, q in req.questions.items():
            prompts.append(build_prompt(req.state, QuestionSet({qid: to_deem_question(q)})))
        encoded = [self.tokenizer.encode(p, add_special_tokens=False) for p in prompts]
        results, ntoks = [], 0
        for i in range(0, len(encoded), self.batch_size):
            chunk = encoded[i: i + self.batch_size]
            r, _ = self._forward(chunk)
            results.extend(r)
            ntoks = sum(len(c) for c in chunk)
        answers = {}
        for (qid, q), logits in zip(req.questions.items(), results):
            answers[qid] = decode_slot(logits, q)
        return DecisionResponse(self.model_name, self.name, answers, 0.0,
                                {"precision": "bf16", "device": self.device,
                                 "input_tokens": ntoks, "prompts": len(prompts)})


# --------------------------------------------------------------------------
# B. llama.cpp CUDA candidate (GGUF Q4_K_M)
# --------------------------------------------------------------------------

class LlamaCppDeemAdapter(Adapter):
    """Candidate runtime. One prefill per question, read at the answer slot."""
    name = "deem-llamacpp-q4km"

    def __init__(self, base_url="http://127.0.0.1:8321", n_probs=999, model_name="deem-9b-v1-q4_k_m",
                 device="cuda"):
        super().__init__()
        self.base_url = base_url.rstrip("/")
        self.n_probs = n_probs
        self.model_name = model_name
        self.device = device
        import requests
        self._requests = requests.Session()
        self._letters = set(LETTERS)

    def load(self):
        r = self._requests.get(self.base_url + "/health", timeout=30)
        return 0.0 if r.ok else None

    def _slot_logprobs(self, prompt: str) -> Dict[str, float]:
        body = {"prompt": prompt, "n_predict": 1, "n_probs": self.n_probs,
                "temperature": 0, "stream": False, "cache_prompt": False}
        r = self._requests.post(self.base_url + "/completion", json=body, timeout=600)
        r.raise_for_status()
        js = r.json()
        cp = js.get("completion_probabilities") or []
        if not cp:
            raise RuntimeError("no completion_probabilities from llama.cpp")
        out = {}
        for e in cp[0].get("top_logprobs", []):
            tok = e.get("token", "")
            if len(tok) == 1 and tok in self._letters:
                out[tok] = float(e["logprob"])
        missing = [c for c in LETTERS if c not in out]
        return {"letter_logprobs": out, "missing": missing,
                "input_tokens": js.get("tokens_evaluated"),
                "prompt_ms": (js.get("timings") or {}).get("prompt_ms"),
                "predicted": js.get("content", "")}

    def decide(self, req: DecisionRequest) -> DecisionResponse:
        answers, meta_rows = {}, []
        total_tokens = 0
        for qid, q in req.questions.items():
            prompt = build_prompt(req.state, QuestionSet({qid: to_deem_question(q)}))
            slot = self._slot_logprobs(prompt)
            missing = [m for m in slot["missing"] if m in LETTERS[: n_options(q)]]
            if missing:
                raise RuntimeError(f"letter(s) missing from top-{self.n_probs}: {missing}")
            lg = [slot["letter_logprobs"][c] for c in LETTERS[: n_options(q)]]
            answers[qid] = decode_slot(lg, q)
            total_tokens += slot["input_tokens"] or 0
            meta_rows.append({"question": qid, "prompt_ms": slot["prompt_ms"],
                              "input_tokens": slot["input_tokens"],
                              "argmax_token": slot["predicted"]})
        return DecisionResponse(self.model_name, self.name, answers, 0.0,
                                {"precision": "Q4_K_M", "device": self.device,
                                 "input_tokens": total_tokens, "slots": meta_rows,
                                 "n_probs": self.n_probs})
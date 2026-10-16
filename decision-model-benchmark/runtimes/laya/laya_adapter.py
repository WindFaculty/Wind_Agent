"""Laya adapter (Phase 3.3A) - official `pip install laya` runtime.

Keeps Laya's native typed semantics intact:
  * choice -> {choice, probabilities, confidence}
  * score  -> {score (expected level, float), level index, probabilities}
  * noul   -> {noul (P(true)), probabilities}

Note on score: Laya returns a CONTINUOUS expected level (e.g. 1.84), while Deem
returns an integer level index. We expose both and let the scorer compare the
index the model actually chose, so the two are scored on the same field.
"""
from __future__ import annotations

import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))

os.environ.setdefault("USE_TF", "0")
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")

from decision_interface import (Adapter, CHOICE, DecisionRequest,  # noqa: E402
                                DecisionResponse, NOUL, SCORE)

MODELS = os.path.join(ROOT, "models")


class LayaAdapter(Adapter):
    name = "laya-python-torch"

    def __init__(self, checkpoint="english", device="cuda", model_name=None):
        super().__init__(precision="safetensors", device=device)
        self.ckpt = checkpoint
        self.model_name = model_name or f"laya-{checkpoint}"
        self.agent = None
        self._lib = None

    def load(self):
        import laya
        self._lib = laya
        src = os.path.join(MODELS, f"laya-{self.ckpt}")
        self.agent = laya.load(src, device=self.kwargs["device"])
        cfg = getattr(self.agent, "cfg", {}) or {}
        return {
            "max_len": cfg.get("max_len"),
            "head_max_len": cfg.get("head_max_len"),
            "encoder": cfg.get("encoder"),
        }

    def decide(self, req: DecisionRequest) -> DecisionResponse:
        if self.agent is None:
            raise RuntimeError("call load() first")
        questions = {}
        for qid, q in req.questions.items():
            if q.type == CHOICE:
                obj = {"type": "choice", "instructions": q.instructions,
                       "criteria": dict(q.criteria)}
            elif q.type == SCORE:
                obj = {"type": "score", "instructions": q.instructions,
                       "criteria": list(q.criteria)}
            else:
                obj = {"type": "noul", "instructions": q.instructions}
                if q.if_true or q.if_false:
                    obj["criteria"] = {"true": q.if_true, "false": q.if_false}
            questions[qid] = obj

        res = self.agent.predict(req.state, questions)
        raw = res.get("answers") or {}
        answers = {}
        for qid, q in req.questions.items():
            a = raw.get(qid) or {}
            if q.type == CHOICE:
                answers[qid] = {
                    "type": "choice",
                    "choice": a.get("choice"),
                    "probabilities": a.get("probabilities") or {},
                    "confidence": a.get("confidence"),
                }
            elif q.type == SCORE:
                probs = a.get("probabilities") or {}
                # Laya's probabilities are keyed by the ordinal level index.
                pmap = {int(k): float(v) for k, v in probs.items()}
                level_idx = max(pmap, key=pmap.get) if pmap else None
                answers[qid] = {
                    "type": "score",
                    "score": a.get("score"),
                    "level": level_idx,
                    "expected": a.get("score"),
                    "probabilities": {str(k): v for k, v in pmap.items()},
                    "confidence": a.get("confidence"),
                }
            else:
                probs = a.get("probabilities") or {}
                pmap = {"true" if str(k).lower() in ("true", "1") else "false": float(v)
                        for k, v in probs.items()}
                answers[qid] = {
                    "type": "noul",
                    "noul": a.get("noul"),
                    "probabilities": pmap,
                    "confidence": a.get("confidence"),
                }
        return DecisionResponse(self.model_name, self.name, answers, 0.0,
                                {"checkpoint": self.ckpt,
                                 "device": self.kwargs["device"]})
"""Unified decision interface shared by every runtime adapter (Phase 3.1).

One request/response shape, per-model semantics preserved. Adapters return the
model's native typed answer; they never convert `score` into `choice` or
discard probabilities, abstention or calibration metadata.
"""
from __future__ import annotations

import json
import time
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, List, Optional

# Question types, matching both models' wire vocabulary.
CHOICE = "choice"
SCORE = "score"
NOUL = "noul"


@dataclass
class Question:
    type: str
    instructions: str
    criteria: Any
    # choice: dict[key, description]; score: list[str]; noul: optional dict
    question_id: str = ""
    descriptions: Optional[Dict[str, str]] = None
    if_true: Optional[str] = None
    if_false: Optional[str] = None

    @staticmethod
    def from_json(qid: str, obj: Dict[str, Any]) -> "Question":
        if not isinstance(obj, dict):
            # obj.get() on a str/None raises AttributeError, which is not a
            # validation error and would escape as an UNHANDLED_EXCEPTION.
            raise ValueError(f"question {qid!r} must be an object, got "
                             f"{type(obj).__name__}")
        t = obj.get("type")
        if t not in (CHOICE, SCORE, NOUL):
            raise ValueError(f"question {qid!r}: unknown type {t!r}")
        crit = obj.get("criteria")
        desc = obj.get("descriptions")
        if t == CHOICE:
            if not isinstance(crit, dict) or len(crit) < 2:
                raise ValueError(f"question {qid!r}: choice needs a dict of >=2 criteria")
            if desc is None and all(isinstance(v, str) and v.strip() for v in crit.values()):
                desc = dict(crit)
            return Question(t, obj.get("instructions", ""), crit, qid, desc,
                            obj.get("if_true"), obj.get("if_false"))
        if t == SCORE:
            if isinstance(crit, dict):
                crit = [crit[k] for k in sorted(crit)]
            if not isinstance(crit, list) or len(crit) < 2:
                raise ValueError(f"question {qid!r}: score needs a list of >=2 levels")
            return Question(t, obj.get("instructions", ""), crit, qid)
        return Question(t, obj.get("instructions", ""), crit, qid,
                        if_true=obj.get("if_true"), if_false=obj.get("if_false"))


@dataclass
class DecisionRequest:
    state: Any
    questions: Dict[str, Question]
    meta: Dict[str, Any] = field(default_factory=dict)

    @staticmethod
    def from_json(obj: Dict[str, Any]) -> "DecisionRequest":
        if not isinstance(obj, dict):
            raise ValueError("request must be a JSON object")
        if "state" not in obj:
            raise ValueError("request missing 'state'")
        state = obj["state"]
        if state is None:
            # Fail closed: a null state is not "no state", it is a missing one,
            # and answering from it would invent the very fact under decision.
            raise ValueError("request 'state' must not be null")
        if isinstance(state, str) and "\x00" in state:
            raise ValueError("request 'state' contains a NUL character")
        raw = obj.get("questions") or {}
        if not isinstance(raw, dict):
            raise ValueError("'questions' must be an object")
        if not raw:
            # An empty question set has no decision to return. Accepting it
            # yields `{}` answers, which a caller can easily mistake for
            # "the model decided nothing is wrong".
            raise ValueError("request contains no questions")
        qs = {qid: Question.from_json(qid, v) for qid, v in raw.items()}
        return DecisionRequest(obj["state"], qs, obj.get("meta") or {})


@dataclass
class DecisionResponse:
    model: str
    runtime: str
    answers: Dict[str, Any]
    latency_ms: float
    metadata: Dict[str, Any] = field(default_factory=dict)

    def to_json(self) -> Dict[str, Any]:
        return {
            "model": self.model,
            "runtime": self.runtime,
            "answers": self.answers,
            "latency_ms": round(self.latency_ms, 3),
            "metadata": self.metadata,
        }


class Adapter:
    """Base adapter: subclasses implement `decide`."""

    name = "base"
    model = "unknown"

    def __init__(self, **kwargs):
        self.kwargs = kwargs

    def load(self) -> float:
        raise NotImplementedError

    def decide(self, req: DecisionRequest) -> DecisionResponse:
        raise NotImplementedError

    def close(self) -> None:
        pass

    def answer_of(self, resp: DecisionResponse, qid: str) -> Any:
        a = resp.answers.get(qid) or {}
        return a.get("choice", a.get("score", a.get("noul")))

    def run(self, req: DecisionRequest) -> DecisionResponse:
        t0 = time.perf_counter()
        resp = self.decide(req)
        resp.latency_ms = (time.perf_counter() - t0) * 1000.0
        return resp


def dist_ok(probs: Dict[str, float], tol: float = 1e-4) -> bool:
    import math
    if not probs:
        return False
    if any((not math.isfinite(p)) or p < 0.0 for p in probs.values()):
        return False
    return abs(sum(probs.values()) - 1.0) <= tol
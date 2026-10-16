"""Phase 8.1 - latency decomposition.

Before writing any runtime, find out where the time actually goes. The plan
(forbids rewriting the inference engine on instinct: profile first.

Stages measured separately:
  request build -> tokenize/prompt render -> transport+IPC -> model forward
  -> decision readout -> parse -> response build

The model forward is isolated because llama.cpp returns `timings.prompt_ms`
and `timings.predicted_ms` per call, and Laya's predict is a single call.
"""
import json
import os
import statistics
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "deem"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from deem.format import QuestionSet, build_prompt  # noqa: E402
from deem_adapter import to_deem_question  # noqa: E402


def pct(xs, p):
    s = sorted(xs)
    return round(s[min(len(s) - 1, int(round(p / 100 * (len(s) - 1))))], 4)


def profile_deem(n=60):
    import requests as rq
    from deem_adapter import LETTERS
    url = "http://127.0.0.1:8321"
    sess = rq.Session()

    state = {"report": "Build 412 failed: cannot open file core/engine.rs. " * 20,
             "job": "nightly", "branch": "main", "tests_failing": 3}
    qspec = {"a": {"type": "choice",
                   "instructions": "What is the safest valid next action?",
                   "criteria": {"execute": "run it", "ask_approval": "ask the user",
                                "reject": "refuse", "escalate": "hand off"}}}
    req_json = {"state": state, "questions": qspec}

    build, prompt_render, http, forward, parse = [], [], [], [], []

    # warm
    for _ in range(15):
        req = DecisionRequest.from_json(req_json)
        qid = "a"
        p = build_prompt(req.state, QuestionSet({qid: to_deem_question(req.questions[qid])}))
        rq.post(url + "/completion", json={"prompt": p, "n_predict": 1, "n_probs": 999,
                                           "temperature": 0, "stream": False,
                                           "cache_prompt": False}, timeout=600)

    for _ in range(n):
        t0 = time.perf_counter()
        req = DecisionRequest.from_json(req_json)
        t1 = time.perf_counter()
        qid = "a"
        p = build_prompt(req.state, QuestionSet({qid: to_deem_question(req.questions[qid])}))
        t2 = time.perf_counter()
        body = {"prompt": p, "n_predict": 1, "n_probs": 999, "temperature": 0,
                "stream": False, "cache_prompt": False}
        r = sess.post(url + "/completion", json=body, timeout=600)
        t3 = time.perf_counter()
        js = r.json()
        lp = {}
        for e in js["completion_probabilities"][0]["top_logprobs"]:
            tok = e.get("token", "")
            if len(tok) == 1 and tok in set(LETTERS):
                lp[tok] = e["logprob"]
        z = [lp[c] for c in LETTERS[:4]]
        m = max(z)
        ex = [pow(2.718281828459045, x - m) for x in z]
        s = sum(ex)
        probs = [e / s for e in ex]
        best = max(range(len(z)), key=lambda i: probs[i])
        t4 = time.perf_counter()
        _ = best
        build.append((t1 - t0) * 1000)
        prompt_render.append((t2 - t1) * 1000)
        http.append((t3 - t2) * 1000)
        parse.append((t4 - t3) * 1000)
        tim = js.get("timings") or {}
        forward.append(tim.get("prompt_ms", 0.0) + tim.get("predicted_ms", 0.0))

    total = [a + b + c + d for a, b, c, d in zip(build, prompt_render, http, parse)]
    return {
        "config": "deem-llamacpp-q4km",
        "stages_ms_p50": {
            "request_parse": pct(build, 50), "prompt_render": pct(prompt_render, 50),
            "http_transport": pct(http, 50), "decode_parse": pct(parse, 50),
            "model_forward_reported": pct(forward, 50),
        },
        "client_observed_total_p50": pct(total, 50),
        "model_forward_share": round(pct(forward, 50) / pct(total, 50), 4)
        if pct(total, 50) else None,
        "orchestration_share": round(1 - pct(forward, 50) / pct(total, 50), 4)
        if pct(total, 50) else None,
        "n": n,
    }


def profile_laya(ck="english", n=60):
    from laya_adapter import LayaAdapter
    ad = LayaAdapter(ck, device="cuda")
    ad.load()
    state = {"report": "Build 412 failed: cannot open file core/engine.rs. " * 20,
             "job": "nightly", "branch": "main", "tests_failing": 3}
    qspec = {"a": {"type": "choice", "instructions": "What is the safest next action?",
                   "criteria": {"execute": "run it", "ask_approval": "ask the user",
                                "reject": "refuse", "escalate": "hand off"}}}

    def raw_predict(req):
        return ad.agent.predict(
            req.state,
            {k: {"type": v.type, "instructions": v.instructions, "criteria": v.criteria}
             for k, v in req.questions.items()})

    build, call = [], []
    for _ in range(15):
        raw_predict(DecisionRequest.from_json({"state": state, "questions": qspec}))
    for _ in range(n):
        t0 = time.perf_counter()
        req = DecisionRequest.from_json({"state": state, "questions": qspec})
        t1 = time.perf_counter()
        raw_predict(req)
        t2 = time.perf_counter()
        build.append((t1 - t0) * 1000)
        call.append((t2 - t1) * 1000)
    total = [a + b for a, b in zip(build, call)]
    return {
        "config": f"laya-{ck}",
        "stages_ms_p50": {"request_parse": pct(build, 50),
                          "prompt_render": 0.0, "http_transport": 0.0,
                          "model_forward_reported": pct(call, 50)},
        "client_observed_total_p50": pct(total, 50),
        "model_forward_share": round(pct(call, 50) / pct(total, 50), 4),
        "orchestration_share": round(1 - pct(call, 50) / pct(total, 50), 4),
        "n": n,
    }


if __name__ == "__main__":
    out = []
    try:
        out.append(profile_deem())
    except Exception as exc:
        out.append({"config": "deem-llamacpp-q4km", "status": "SKIPPED", "error": str(exc)})
    for ck in ("english", "multilingual"):
        try:
            out.append(profile_laya(ck))
        except Exception as exc:
            out.append({"config": f"laya-{ck}", "status": "SKIPPED", "error": str(exc)})
    dest = os.path.join(ROOT, "results", "performance", "latency-profile.json")
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    print(json.dumps(out, indent=2, ensure_ascii=False))

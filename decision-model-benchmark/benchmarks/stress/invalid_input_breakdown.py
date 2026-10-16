"""What are the 22 inputs that the invalid-input storm let through?

The storm recorded 22/200 as "leaked_through", meaning `adapter.run()` returned
instead of raising. That is only a defect if those payloads SHOULD have been
rejected. Several of the payloads in the storm are legitimately valid, so the
number has to be broken down before it is reported either as a bug or as a pass.
"""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, os.path.join(ROOT, "vendor", "deem", "src"))
sys.path.insert(0, os.path.join(ROOT, "runtimes"))
sys.path.insert(0, os.path.join(ROOT, "runtimes", "laya"))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

from decision_interface import DecisionRequest  # noqa: E402
from laya_adapter import LayaAdapter  # noqa: E402

# The exact payloads the storm fed, annotated with whether rejection is correct.
PAYLOADS = [
    (None, "rejected", "not an object"),
    ("", "rejected", "empty string"),
    ([], "rejected", "empty list"),
    ({}, "rejected", "empty object: no state, no questions"),
    (0, "rejected", "integer payload"),
    ({"state": {"x": None}, "questions": {}}, "rejected", "empty question set"),
    ({"state": "x", "questions": {"a": {"type": "bogus", "instructions": "", "criteria": {}}}},
     "rejected", "unknown question type"),
    ({"state": "x", "questions": {"a": {"type": "choice", "instructions": "", "criteria": {"only": "1"}}}},
     "rejected", "single-option choice"),
    ({"state": "x" * 100000, "questions": {"a": {"type": "choice", "instructions": "",
                                                  "criteria": {"a": "1", "b": "2"}}}},
     "accepted", "very long state: Laya truncates to max_len by design"),
]


def main():
    ad = LayaAdapter("multilingual", device="cuda")
    ad.load()
    out = []
    for payload, expected, why in PAYLOADS:
        try:
            req = DecisionRequest.from_json(payload) if isinstance(payload, dict) else None
            if req is None:
                raise ValueError("non-dict payload")
            r = ad.run(req)
            got, detail = "accepted", json.dumps(r.answers, ensure_ascii=False)[:120]
        except Exception as exc:
            got, detail = "rejected", f"{type(exc).__name__}: {exc}"
        verdict = "OK" if got == expected else "MISMATCH"
        out.append({"payload": repr(payload)[:60], "expected": expected,
                    "got": got, "verdict": verdict, "detail": detail, "why": why})
        print(f"{verdict:<9} expected={expected:<18} got={got:<9} {why}")
        print(f"          {detail[:150]}")

    dest = os.path.join(ROOT, "results", "stress", "invalid-input-breakdown.json")
    with open(dest, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2, ensure_ascii=False)
    mismatches = [o for o in out if o["verdict"] == "MISMATCH"]
    print(f"\nmismatches: {len(mismatches)}")
    return 0 if not mismatches else 1


if __name__ == "__main__":
    sys.exit(main())
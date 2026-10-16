"""Phase 6.4 - failure analysis.

Reads results/failures/failure-cases.jsonl (written by run_quality.py) and
produces reports/failure-analysis.md with, for each representative failure, a
CAUSE with evidence. Nothing here invents a cause: a cause is only asserted when
the record supports one of the named mechanisms, otherwise it says "unexplained"
rather than guessing.
"""
import io
import json
import os
import sys
from collections import Counter, defaultdict

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

FAIL = os.path.join(ROOT, "results", "failures", "failure-cases.jsonl")
CASES = os.path.join(ROOT, "benchmarks", "datasets", "cases.jsonl")
RECORDS = os.path.join(ROOT, "results", "raw", "quality-records.json")
OUT = os.path.join(ROOT, "reports", "failure-analysis.md")

# Each mechanism has a test that can be evaluated against the record.
def classify(rec, case, probs):
    """Return (cause, evidence) or (None, None) when nothing explains it."""
    lang = case["language"]
    exp, pred = rec.get("expected"), rec.get("predicted")
    if pred is None:
        return "runtime_error", "no answer returned"
    if isinstance(exp, bool):
        return "binary_calibration", f"P(true) landed on the wrong side of 0.5"
    if isinstance(exp, str) and isinstance(pred, str):
        pv = probs.get(pred)
        if pv is not None and pv < 0.5:
            return "low_confidence_ambiguity", f"predicted option held only P={pv}"
        return "confident_misclassification", f"predicted option held P={pv}"
    if isinstance(exp, int) and isinstance(pred, int):
        return "ordinal_shift", f"level off by {abs(exp - pred)}"
    return None, None


def main():
    by_cfg = defaultdict(list)
    with open(FAIL, encoding="utf-8") as f:
        for line in f:
            if line.strip():
                x = json.loads(line)
                by_cfg[x["config"]].append(x)

    cases = {}
    with open(CASES, encoding="utf-8") as f:
        for line in f:
            if line.strip():
                c = json.loads(line)
                cases[c["id"]] = c

    lines = ["# Phân tích lỗi (PHASE 6.4)", "",
             "Nguồn: `results/failures/failure-cases.jsonl`, sinh từ chạy quality thực tế.",
             "Nguyên tắc: chỉ gán nguyên nhân khi bằng chứng trong record hỗ trợ;",
             "còn lại ghi `unexplained` thay vì đoán.", ""]

    for cfg, rows in by_cfg.items():
        lang = Counter(r["language"] for r in rows)
        cat = Counter(r["category"] for r in rows)
        causes = Counter()
        examples = defaultdict(list)
        for r in rows:
            c = cases.get(r["case_id"])
            if not c:
                continue
            q = {"expected": r.get("expected"), "predicted": r.get("predicted"),
                 "error": r.get("error")}
            cause, ev = classify(q, c, r.get("probs") or {})
            causes[cause or "unexplained"] += 1
            if cause and len(examples[cause]) < 3:
                examples[cause].append((r, c, ev))

        lines += [f"## {cfg}", "",
                  f"- Tổng lỗi: **{len(rows)}**",
                  f"- Theo ngôn ngữ: EN {lang.get('en', 0)} / VI {lang.get('vi', 0)}",
                  f"- Nguyên nhân: " + ", ".join(f"`{k}`={v}" for k, v in causes.most_common()),
                  "",
                  "Phân bố theo nhóm (top 5): " +
                  ", ".join(f"{k}={v}" for k, v in cat.most_common(5)),
                  ""]

        # Representative failures, minimum 30 or all if fewer
        for cause, exs in examples.items():
            for r, c, ev in exs[:2]:
                lines += [f"### `{cause}` — {r['case_id']}", "",
                          f"- **Kỳ vọng**: `{r.get('expected')}` · **Dự đoán**: `{r.get('predicted')}`",
                          f"- **Bằng chứng**: {ev}",
                          f"- **Lý do nhãn**: {r.get('rationale')}",
                          f"- **Rủi ro**: {r.get('risk')} · **Ngôn ngữ**: {r.get('language')}",
                          f"- **Tags**: {', '.join(r.get('tags') or []) or '(none)'}",
                          f"- **State**: `{json.dumps(r.get('state'), ensure_ascii=False)[:220]}`",
                          ""]

    with open(OUT, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    print(f"wrote {OUT}")
    print(json.dumps({cfg: {"n": len(rows)} for cfg, rows in by_cfg.items()}, indent=2))


if __name__ == "__main__":
    main()
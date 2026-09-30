"""Phân tích lại một benchmark job từ dữ liệu thô trong trial.

Đọc thẳng `agent/wind-state/wind.db` của từng trial, không tin báo cáo nào.
Mọi con số trong `docs/bench-remediation-plan.md` đến từ script này.

Dùng:
    .venv/Scripts/python.exe benchmark_runs/harness/analyze_run.py a-mimo-10 router-mimo-10
"""
from __future__ import annotations

import argparse
import collections
import datetime
import glob
import os
import sqlite3
import statistics
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_JOBS_ROOT = os.path.join(HERE, "harbor-jobs")


def ts(value):
    if value is None:
        return None
    try:
        return datetime.datetime.fromisoformat(
            str(value).strip().replace("Z", "+00:00")
        ).timestamp()
    except Exception:
        return None


def pct(values, q):
    """Phân vị tuyến tính — cùng công thức với numpy.percentile mặc định."""
    xs = sorted(v for v in values if v is not None)
    if not xs:
        return None
    k = (len(xs) - 1) * q
    lo, hi = int(k), min(int(k) + 1, len(xs) - 1)
    return xs[lo] + (xs[hi] - xs[lo]) * (k - lo)


def load_trial(trial_dir):
    db = os.path.join(trial_dir, "agent", "wind-state", "wind.db")
    if not os.path.exists(db):
        return None
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        cols = [r[1] for r in con.execute("PRAGMA table_info(model_requests)")]
        requests = [dict(zip(cols, r)) for r in con.execute("select * from model_requests")]
        try:
            ucols = [r[1] for r in con.execute("PRAGMA table_info(model_usage)")]
            usage = {
                dict(zip(ucols, r)).get("request_id"): dict(zip(ucols, r))
                for r in con.execute("select * from model_usage")
            }
        except sqlite3.Error:
            usage = {}
        try:
            vcols = [r[1] for r in con.execute("PRAGMA table_info(verification_runs)")]
            vruns = [dict(zip(vcols, r)) for r in con.execute("select * from verification_runs")]
        except sqlite3.Error:
            vruns = []
    finally:
        con.close()
    requests.sort(key=lambda q: q.get("requested_at") or "")
    return {"requests": requests, "usage": usage, "verification_runs": vruns}


def duration_s(req):
    a, b = ts(req.get("requested_at")), ts(req.get("finished_at"))
    return (b - a) if (a and b) else None


def report_job(job, jobs_root, budget_ms=780_000):
    trials = sorted(glob.glob(os.path.join(jobs_root, job, "*/")))
    if not trials:
        print(f"khong tim thay job '{job}' duoi {jobs_root}", file=sys.stderr)
        return None

    print("=" * 100)
    print(f"JOB {job}   (ngan sach turn mac dinh cua harness: {budget_ms/1000:.0f}s)")
    print("=" * 100)
    print(
        f"{'task':<38}{'reqs':>5}{'turn_s':>8}{'ok_s':>7}{'dead_s':>8}"
        f"{'waste%':>8}{'recover_s':>10}{'vruns':>6}{'usage_rows':>11}{'ftok%':>7}"
    )

    all_ok, all_dead, all_req, all_ttft = [], [], [], []
    total = collections.Counter()
    trials_with_db = 0

    for trial in trials:
        name = os.path.basename(trial.rstrip("/\\"))
        data = load_trial(trial)
        if data is None:
            print(f"{name[:37]:<38}{'-':>5}   khong co wind.db (harbor cat truoc khi wind bao cao)")
            continue
        trials_with_db += 1
        reqs = data["requests"]
        usage = data["usage"]

        t0, t1 = ts(reqs[0]["requested_at"]), ts(reqs[-1]["finished_at"])
        turn = (t1 - t0) if (t0 and t1) else 0.0
        ok_s = dead_s = recover_s = 0.0
        usage_rows = 0
        stamped = completions = 0
        ttfts = []
        for q in reqs:
            d = duration_s(q)
            if d is None:
                continue
            if q["state"] == "COMPLETED":
                ok_s += d
                all_ok.append(d)
                completions += 1
                ft = ts(q.get("first_token_at"))
                if ft is not None:
                    stamped += 1
                    # TTFT as the database can express it: dispatch to first
                    # visible token. This is the distribution P40 replaced a
                    # real measurement with a single 263.6 s constant for.
                    start = ts(q.get("dispatched_at")) or ts(q.get("requested_at"))
                    if start is not None and ft >= start:
                        ttfts.append(ft - start)
            else:
                dead_s += d
                all_dead.append(d)
                # Time a bound would have handed back: everything past a 60s allowance.
                recover_s += max(0.0, d - 60.0)
                if usage.get(q["request_id"]) is not None:
                    usage_rows += 1
            all_req.append(d)

        waste = 100 * dead_s / turn if turn else 0.0
        stamped_pct = 100 * stamped / completions if completions else 0.0
        if ttfts:
            all_ttft.extend(ttfts)
        print(
            f"{name[:37]:<38}{len(reqs):>5}{turn:>8.0f}{ok_s:>7.0f}{dead_s:>8.0f}"
            f"{waste:>7.1f}%{recover_s:>10.0f}{len(data['verification_runs']):>6}"
            f"{usage_rows:>11}{stamped_pct:>6.0f}%"
        )
        total["reqs"] += len(reqs)
        total["turn"] += turn
        total["ok"] += ok_s
        total["dead"] += dead_s
        total["recover"] += recover_s
        total["stamped"] += stamped
        total["completions"] += completions

    if not trials_with_db:
        return None

    waste = 100 * total["dead"] / total["turn"] if total["turn"] else 0.0
    stamped_pct = 100 * total["stamped"] / total["completions"] if total["completions"] else 0.0
    print("-" * 100)
    print(
        f"{'TOTAL':<38}{total['reqs']:>5}{total['turn']:>8.0f}{total['ok']:>7.0f}"
        f"{total['dead']:>8.0f}{waste:>7.1f}%{total['recover']:>10.0f}"
        f"{'':>6}{'':>11}{stamped_pct:>6.0f}%"
    )
    print()
    if all_ttft:
        print(f"  TTFT (dispatch -> token dau): n={len(all_ttft)}  "
              f"p50={statistics.median(all_ttft):.1f}s  "
              f"p90={pct(all_ttft, .9):.1f}s  max={max(all_ttft):.1f}s")
    else:
        print("  TTFT: khong co mau (first_token_at chua duoc ghi -- can build co G0)")
    print(f"  request thanh cong : n={len(all_ok)}  "
          f"p50={statistics.median(all_ok):.1f}s  p90={pct(all_ok, .9):.1f}s  max={max(all_ok):.1f}s")
    print(f"  request that bai   : n={len(all_dead)}  "
          f"p50={statistics.median(all_dead):.1f}s  max={max(all_dead):.1f}s")
    hist = collections.Counter(int(round(d / 10.0) * 10) for d in all_dead)
    print(f"  histogram that bai (s): {dict(sorted(hist.items()))}")

    codes = collections.Counter()
    for trial in trials:
        data = load_trial(trial)
        if not data:
            continue
        for q in data["requests"]:
            if q["state"] != "COMPLETED":
                codes[(q["error_kind"], q["error_code"])] += 1
    for (kind, code), n in codes.most_common():
        print(f"  loi: {n:>3} x kind={kind} code={code}")
    print()
    return {
        "trials": trials_with_db,
        "requests": total["reqs"],
        "waste_share": waste,
        "recover_s": total["recover"],
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("jobs", nargs="+", help="ten job duoi benchmark_runs/harness/harbor-jobs")
    ap.add_argument("--jobs-root", default=DEFAULT_JOBS_ROOT)
    ap.add_argument("--budget-ms", type=int, default=780_000)
    args = ap.parse_args()
    for job in args.jobs:
        report_job(job, args.jobs_root, args.budget_ms)
        print()


if __name__ == "__main__":
    main()

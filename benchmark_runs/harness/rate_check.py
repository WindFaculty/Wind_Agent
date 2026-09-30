"""Was the campaign's own request rate above the provider's 7 req/min cap?

Reconstructs the dispatch timeline across a run's trial DBs and reports, per
sliding 60 s window, how many requests were dispatched and how many failed.
Usage: python rate_check.py <run_dir>
"""
import glob, os, sqlite3, sys
from collections import deque
from datetime import datetime, timedelta
sys.stdout.reconfigure(encoding='utf-8', errors='replace')

def T(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00")) if s else None

root = sys.argv[1]
events = []
for db in sorted(glob.glob(os.path.join(root, "*", "agent", "wind-state", "wind.db"))):
    # <root>/<trial>/agent/wind-state/wind.db -> the trial name is the segment
    # directly under root. Do NOT walk up a fixed number of levels: every trial
    # would then collapse to the same label and the per-trial count would lie.
    trial = os.path.basename(os.path.dirname(os.path.dirname(os.path.dirname(db))))
    con = sqlite3.connect("file:" + db + "?mode=ro&immutable=1", uri=True)
    for st, ra, ec in con.execute(
            "select state, dispatched_at, error_code from model_requests "
            "where dispatched_at is not null order by dispatched_at"):
        con.close() if False else None
        events.append((T(ra), trial, st, ec))
    con.close()

events.sort(key=lambda e: e[0])
print(f"run      : {os.path.basename(root)}")
print(f"requests : {len(events)} dispatched across "
      f"{len(set(e[1] for e in events))} trial DBs")
if not events:
    sys.exit(0)

span = events[-1][0] - events[0][0]
print(f"window   : {events[0][0]} -> {events[-1][0]}  ({span.total_seconds():.0f}s)")
print(f"mean rate: {len(events) / (span.total_seconds() / 60):.1f} req/min")
print()
print("per sliding 60s window (cap = 7 req/min):")
win = deque()
over = 0
for ev in events:
    win.append(ev)
    while ev[0] - win[0][0] > timedelta(seconds=60):
        win.popleft()
    if len(win) > 7:
        over += 1
        if over <= 8:
            fails = sum(1 for w in win if w[2] != 'COMPLETED')
            codes = sorted({w[3] for w in win if w[3]})
            print(f"  {win[0][0]:%H:%M:%S}  n={len(win):2}  failed={fails:2}  {codes}")
print()
print(f"windows above cap : {over} of {len(events)} dispatch instants")
n_fail = sum(1 for e in events if e[2] != 'COMPLETED')
print(f"failed requests  : {n_fail}/{len(events)} = {n_fail/len(events):.3f}")

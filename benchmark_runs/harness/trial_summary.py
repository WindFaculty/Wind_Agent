"""Summarise a harbor run directory: per-trial reward + exception.

Reward lives at verifier_result.rewards.reward (see repo memory).
Usage: python trial_summary.py <run_dir>
"""
import glob, json, os, sys
sys.stdout.reconfigure(encoding='utf-8', errors='replace')

root = sys.argv[1]
rows = []
for f in sorted(glob.glob(os.path.join(root, "*", "result.json"))):
    d = json.load(open(f, encoding="utf-8"))
    name = d.get("trial_name") or os.path.basename(os.path.dirname(f))
    reward = None
    vr = d.get("verifier_result") or {}
    rewards = vr.get("rewards") or {}
    if isinstance(rewards, dict):
        reward = rewards.get("reward")
    exc = d.get("exception_info") or d.get("exception_type")
    if isinstance(exc, dict):
        exc = exc.get("exception_type") or exc.get("error")
    started = d.get("started_at")
    ended = d.get("finished_at") or d.get("completed_at")
    rows.append((name, reward, exc, started, ended, sorted(rewards.keys()) if isinstance(rewards, dict) else None))

print(f"{'trial':40} {'reward':>7}  exception")
print("-" * 100)
solved = 0
for name, reward, exc, s, e, rk in rows:
    solved += 1 if reward else 0
    print(f"{name:40} {str(reward):>7}  {exc or ''}")
print("-" * 100)
n = len(rows)
print(f"trials with result.json : {n}")
print(f"solved (reward truthy) : {solved}")
if n:
    print(f"mean reward            : {sum(1 for _, r, *_ in rows if r) / n:.4f}")
if rows and rows[0][3] and rows[0][4]:
    print(f"window                 : {rows[0][3]} -> {rows[0][4]}")

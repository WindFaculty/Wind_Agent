"""Do diao point lookup tren bang `turns` - bang poller THAT doc.

`TurnRepository::get` -> `turn_select()` (`persistence/agent/turn.rs:35-41`) la
`SELECT turn_id, session_id, ordinal, state, execution_phase, revision,
 created_at, updated_at, cancel_requested_at, cancel_reason FROM turns
 WHERE turn_id = ?1`. Comment cu do 3 bang khac, nên do lai bang that.

Corpus cu hon migration P2.1a (thieu `cancel_requested_at`), nên script doc
`SELECT *` — cung la mot row, va la CHAN TREN cua cau truy van thật.
"""
import glob, os, sqlite3, statistics, sys, time
try: sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception: pass

paths = sorted({p for p in glob.glob("benchmark_runs/**/wind.db", recursive=True)
                if os.path.getsize(p) > 10_000})
samples, skipped = [], 0
for path in paths:
    try:
        conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    except sqlite3.Error:
        continue
    try:
        ids = [r[0] for r in conn.execute(
            "SELECT turn_id FROM turns WHERE turn_id IS NOT NULL LIMIT 200")]
    except sqlite3.Error:
        skipped += 1; conn.close(); continue
    sql = "SELECT * FROM turns WHERE turn_id = ?1"
    for turn_id in ids:
        for _ in range(3):          # warm the page cache
            conn.execute(sql, (turn_id,)).fetchone()
        t0 = time.perf_counter_ns()
        conn.execute(sql, (turn_id,)).fetchone()
        samples.append((time.perf_counter_ns() - t0) / 1000.0)   # microseconds
    conn.close()

samples.sort()
def pct(p): return samples[min(len(samples)-1, int(len(samples)*p))]
print(f"turns point lookup   n={len(samples)}   ({len(paths)} db, {skipped} khong co bang turns)")
print(f"  p50  = {statistics.median(samples):8.2f} us")
print(f"  p95  = {pct(0.95):8.2f} us")
print(f"  p99  = {pct(0.99):8.2f} us")
print(f"  max  = {samples[-1]:8.2f} us")
print(f"  p99 as a share of a 50 ms interval = {pct(0.99)/50000*100:.4f}%")

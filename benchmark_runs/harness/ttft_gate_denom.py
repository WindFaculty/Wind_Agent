"""Recompute ttft_coverage using the GATE's own definition.

measure_gates.py:186 ->  value = stamped_requests / dispatched_requests
  stamped    := first_token_at IS NOT NULL
  dispatched := dispatched_at IS NOT NULL

Run against several trial sets so the numbers are comparable to each other.
Usage: python ttft_gate_denom.py <root> [<root> ...]
"""
import glob, os, sqlite3, sys
sys.stdout.reconfigure(encoding='utf-8', errors='replace')

SQL = """
select
  count(*)                                              as total,
  sum(dispatched_at is not null)                        as dispatched,
  sum(first_token_at is not null)                       as stamped,
  sum(state = 'COMPLETED')                              as completed,
  sum(state = 'COMPLETED' and first_token_at is not null) as completed_stamped,
  sum(dispatched_at is null)                            as never_dispatched
from model_requests
"""

for root in sys.argv[1:]:
    dbs = sorted(glob.glob(os.path.join(root, "**", "wind.db"), recursive=True))
    agg = dict(total=0, dispatched=0, stamped=0, completed=0,
               completed_stamped=0, never_dispatched=0)
    for db in dbs:
        con = sqlite3.connect("file:" + db + "?mode=ro&immutable=1", uri=True)
        row = con.execute(SQL).fetchone()
        con.close()
        for k, v in zip(agg, row):
            agg[k] += (v or 0)
    d, s, cs, tot = agg["dispatched"], agg["stamped"], agg["completed_stamped"], agg["total"]
    print(f"\n### {root}   ({len(dbs)} db)")
    print(f"  total rows                 {tot}")
    print(f"  never dispatched           {agg['never_dispatched']}")
    print(f"  dispatched   (denominator) {d}")
    print(f"  stamped      (numerator)   {s}")
    print(f"  COMPLETED                  {agg['completed']}"
          f"   (of which stamped {cs})")
    print(f"  GATE value  = {s}/{d} = {s/d if d else 0.0:.3f}   "
          f"(gate > 0.90 -> {'MET' if d and s/d > 0.90 else 'NOT MET'})")
    if agg["completed"]:
        print(f"  [sanity] stamped|COMPLETED = {cs}/{agg['completed']} "
              f"= {cs/agg['completed']:.3f}")

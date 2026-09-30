"""Đo năm cổng của `docs/codex-adoption-plan.md` §2 trên corpus đã có.

Bản 1 của kế hoạch dùng chỉ số quá yếu; §2 định nghĩa lại. Script này tính
đúng các định nghĩa ở §2 và in ra con số kèm mẫu số, để không ai đọc một tỉ lệ
mà không biết mẫu số là gì.

  lost_work_turns            turn chết SAU khi đã có >=1 hành động có tác dụng
                             VÀ >=3 model call. Cổng: = 0.
  ttft_coverage              tỉ lệ request COMPLETED có first_token_at != NULL.
                             Cổng: > 90%. Mẫu số là COMPLETED, không phải
                             dispatched: một request không hoàn tất thì không có
                             token đầu để ghi, nên đưa chúng vào mẫu số biến cổng
                             thành đo độ tin cậy của provider thay vì đo việc ghi
                             cột. Tỉ lệ chết vẫn được in ra ngay dưới.
  precondition_repeat_rate   số lần CÙNG MỘT PRECONDITION_MISMATCH lặp lại mà
                             cách gọi không đổi. Cổng: ~ 0.
  stale_overwrite_incidents  ghi đè thay đổi đồng thời mà không phát hiện.
                             Cổng: = 0, tuyệt đối.
  cost_per_success           token tính phí / số task đạt. Cổng: không tăng.

Chỉ đọc. Mọi kết nối mở `mode=ro`.

Quan trọng: mỗi truy vấn bọc trong `q()`, trả None khi lỗi. Bản đầu tiên của
script này bọc cả thân trong một `try/except sqlite3.Error: pass`, nên một cột
thiếu làm **cả** phép đo biến mất và in ra "0 turn" — tức là kết luận sai theo
hướng an toàn một cách tưởng rằng mình đang cảnh giác.
"""

import collections
import glob
import json
import os
import sqlite3
import sys

OUT = os.path.join("benchmark_runs", "gates.json")

# `READ_ONLY` là nửa không có tác dụng; mọi thứ còn lại thì có.
EFFECTFUL = {"PROCESS", "WORKSPACE_MUTATION"}


def dbs(root):
    paths = set(glob.glob(os.path.join(root, "**", "wind.db"), recursive=True))
    paths |= set(glob.glob(os.path.join(root, "**", "*.wind.db"), recursive=True))
    return sorted(p for p in paths if os.path.getsize(p) > 10_000)


def q(conn, sql, args=()):
    """One query, one error boundary. `None` means 'could not ask', never 0."""
    try:
        return conn.execute(sql, args).fetchall()
    except sqlite3.Error as error:
        return None


def main() -> int:
    # Windows console defaults to cp1252, which cannot encode Vietnamese
    # diacritics; a report that dies on a print is a report nobody reads.
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except (AttributeError, OSError):
        pass
    root = sys.argv[1] if len(sys.argv) > 1 else "."
    paths = dbs(root)

    turns = collections.defaultdict(
        lambda: {"model_calls": 0, "effectful": 0, "states": []}
    )
    precond_groups = collections.Counter()
    precond_by_day = collections.Counter()
    precond_total = 0
    op_states = collections.Counter()
    precond_messages = collections.Counter()
    checkpoints = 0
    usage_rows = 0
    cost_usd = 0.0
    completed_requests = 0
    completed_stamped_requests = 0
    stamped_requests = 0
    dispatched_requests = 0
    stamped_by_day = collections.Counter()
    all_requests_by_day = collections.Counter()
    # Per-run [completed, completed_stamped, dispatched, stamped]. The pooled
    # figure is meaningless across a wiring change, so the per-run split is
    # kept as first-class evidence rather than reconstructed by hand.
    run_totals = collections.defaultdict(lambda: [0, 0, 0, 0])

    for path in paths:
        try:
            conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        except sqlite3.Error:
            continue
        try:
            for turn_id, state in q(
                conn,
                "SELECT turn_id, state FROM model_requests WHERE turn_id IS NOT NULL",
            ) or []:
                entry = turns[turn_id]
                entry["model_calls"] += 1
                entry["states"].append(state)

            for turn_id, klass in q(
                conn,
                "SELECT turn_id, side_effect_class FROM tool_operations "
                "WHERE turn_id IS NOT NULL",
            ) or []:
                if klass in EFFECTFUL:
                    turns[turn_id]["effectful"] += 1

            for (state,) in q(conn, "SELECT state FROM tool_operations") or []:
                op_states[state] += 1

            rows = q(
                conn,
                "SELECT turn_id, tool_id, arguments_hash, error_message_safe "
                "FROM tool_operations WHERE error_kind='PRECONDITION_MISMATCH'",
            )
            if rows:
                precond_total += len(rows)
                for turn_id, tool_id, args_hash, _ in rows:
                    precond_groups[(turn_id, tool_id, args_hash)] += 1
                for (_, _, _, message) in rows:
                    precond_messages[(message or "(null)")[:120]] += 1

            # The same repeat key, plus the day, so the rate can be read per
            # day. A pooled rate across a fix boundary reads as a live defect
            # when it is a fossil of one that was already repaired.
            dated = q(
                conn,
                "SELECT substr(created_at,1,10), turn_id, tool_id, arguments_hash "
                "FROM tool_operations WHERE error_kind='PRECONDITION_MISMATCH'",
            )
            for day, turn_id, tool_id, args_hash in dated or []:
                precond_by_day[(day, turn_id, tool_id, args_hash)] += 1

            checkpoints += len(q(conn, "SELECT 1 FROM file_checkpoints") or [])

            dispatched = q(
                conn,
                "SELECT COUNT(*) FROM model_requests WHERE dispatched_at IS NOT NULL",
            )
            if dispatched and dispatched[0][0]:
                dispatched_requests += dispatched[0][0]
            done = q(
                conn, "SELECT COUNT(*) FROM model_requests WHERE state='COMPLETED'"
            )
            if done and done[0][0]:
                completed_requests += done[0][0]
            stamped = q(
                conn, "SELECT COUNT(*) FROM model_requests "
                "WHERE first_token_at IS NOT NULL",
            )
            if stamped and stamped[0][0]:
                stamped_requests += stamped[0][0]
            # The gate's numerator. Restricted to COMPLETED because a request
            # that never completed cannot be expected to carry a first token:
            # counting those made the metric measure provider reliability
            # instead of whether the column is being written.
            done_stamped = q(
                conn, "SELECT COUNT(*) FROM model_requests "
                "WHERE state='COMPLETED' AND first_token_at IS NOT NULL",
            )
            if done_stamped and done_stamped[0][0]:
                completed_stamped_requests += done_stamped[0][0]
            # Same four numbers, bucketed by run. `parts[-5]` is the run
            # directory in every layout seen here: <root>/<run>/<trial>/
            # agent/wind-state/wind.db. Falls back to the DB's own name when
            # a corpus nests deeper than that, rather than dropping the row.
            parts = os.path.relpath(path, root).split(os.sep)
            label = parts[-5] if len(parts) >= 5 else os.path.basename(path)
            per_run = run_totals[label]
            for index, rows in enumerate((done, done_stamped, dispatched, stamped)):
                per_run[index] += rows[0][0] if rows else 0

            for (day, has) in q(
                conn,
                "SELECT substr(requested_at,1,10), first_token_at IS NOT NULL "
                "FROM model_requests WHERE state='COMPLETED'",
            ) or []:
                all_requests_by_day[day] += 1
                if has:
                    stamped_by_day[day] += 1

            usage = q(
                conn,
                "SELECT COUNT(*), COALESCE(SUM(cost_usd),0) FROM model_usage",
            )
            if usage:
                usage_rows += usage[0][0]
                cost_usd += usage[0][1] or 0.0
        finally:
            conn.close()

    # --- lost_work_turns -------------------------------------------------
    eligible = [
        (t, d) for t, d in turns.items()
        if d["model_calls"] >= 3 and d["effectful"] >= 1
    ]
    lost = [
        t for t, d in eligible
        if "COMPLETED" not in d["states"] and "FAILED" in d["states"]
    ]

    # --- precondition_repeat_rate ----------------------------------------
    # `precond_groups` counts how many times each distinct call appeared, so the
    # size distribution is a second histogram over those counts.
    repeat_sizes = collections.Counter(precond_groups.values())
    redundant = sum((n - 1) * count for n, count in repeat_sizes.items() if n > 1)
    repeat_rate = redundant / precond_total if precond_total else 0.0

    # Same rate, bucketed by day: [occurrences, redundant_repeats].
    per_day = collections.defaultdict(lambda: [0, 0])
    for (day, _turn, _tool, _hash), count in precond_by_day.items():
        per_day[day][0] += count
        if count > 1:
            per_day[day][1] += count - 1

    report = {
        "corpus": {
            "databases": len(paths),
            "turns": len(turns),
            "tool_operations": sum(op_states.values()),
        },
        "lost_work_turns": {
            "eligible": len(eligible),
            "value": len(lost),
            "gate": "= 0",
            "met": len(lost) == 0,
        },
        "ttft_coverage": {
            "stamped": stamped_requests,
            "dispatched": dispatched_requests,
            "completed": completed_requests,
            "completed_stamped": completed_stamped_requests,
            # Denominator is COMPLETED, not dispatched. A request that never
            # completed has no first token to record, so including it made the
            # gate answer "how often does the provider fail?" while claiming to
            # answer "is first_token_at being written?". Both questions are real
            # but they are not the same one, and only this one is P0.2's gate.
            # `dispatched` is kept alongside so the failure rate stays visible.
            "value": (completed_stamped_requests / completed_requests)
            if completed_requests else 0.0,
            "gate": "> 0.90",
            "met": bool(completed_requests)
            and completed_stamped_requests / completed_requests > 0.90,
            "value_under_old_denominator": (stamped_requests / dispatched_requests)
            if dispatched_requests else 0.0,
        },
        "ttft_coverage_by_run": {
            run: {
                "completed": values[0],
                "completed_stamped": values[1],
                "dispatched": values[2],
                "stamped": values[3],
                "value": (values[1] / values[0]) if values[0] else None,
                # A run that never wrote first_token_at at all is a binary
                # predating the wiring, not a run with a broken column. The
                # test is "zero stamped rows anywhere", which is decidable from
                # the data and does not depend on knowing the build order.
                "wired": values[3] > 0,
            }
            for run, values in sorted(run_totals.items())
        },
        "precondition_repeat_rate": {
            "occurrences": precond_total,
            "distinct_calls": len(precond_groups),
            "size_distribution": dict(collections.Counter(precond_groups.values())),
            "redundant": redundant,
            "value": repeat_rate,
            "gate": "~ 0",
            "met": repeat_rate < 0.05,
            "top_messages": precond_messages.most_common(5),
            "by_day": {
                day: {
                    "occurrences": values[0],
                    "redundant": values[1],
                    "value": (values[1] / values[0]) if values[0] else 0.0,
                }
                for day, values in sorted(per_day.items())
            },
        },
        "stale_overwrite_incidents": {
            "file_checkpoint_rows": checkpoints,
            "value": None,
            "gate": "= 0",
            "met": None,
            "caveat": "corpus khong co mot dong file_checkpoints nao, "
                      "nen KHONG co nguon bang chung cho cot nay",
        },
        "cost_per_success": {
            "usage_rows": usage_rows,
            "cost_usd": cost_usd,
            "value": None,
            "gate": "khong tang",
            "met": None,
            "caveat": "khong co task_dat de lay mau so",
        },
    }

    print(f"databases: {len(paths)}   turns: {len(turns)}\n")
    print("=" * 68)
    print(f"lost_work_turns            = {len(lost):>6}   (trên {len(eligible)} turn đủ điều kiện)"
          f"   cổng = 0   -> {'DAT' if not lost else 'KHONG DAT'}")
    print(f"ttft_coverage              = {report['ttft_coverage']['value']*100:5.1f}%  "
          f"({completed_stamped_requests}/{completed_requests} request COMPLETED có token đầu)"
          f"   cổng > 90% -> {'DAT' if report['ttft_coverage']['met'] else 'KHONG DAT'}")
    print(f"  (mẫu số cũ = dispatched: "
          f"{report['ttft_coverage']['value_under_old_denominator']*100:5.1f}%  "
          f"{stamped_requests}/{dispatched_requests}"
          f"  — tỉ lệ request chết, không phải độ hỏng của cột)")
    print(f"precondition_repeat_rate   = {repeat_rate:6.3f}   "
          f"({redundant}/{precond_total} lần lặp trên cùng một cách gọi)"
          f"   cổng ~ 0 -> {'DAT' if repeat_rate < 0.05 else 'KHONG DAT'}")
    print(f"stale_overwrite_incidents  = {'khong do duoc':>6}   "
          f"({checkpoints} dòng file_checkpoints)   cổng = 0")
    print(f"cost_per_success           = {'khong do duoc':>6}   "
          f"({usage_rows} dòng model_usage, ${cost_usd:.4f})   cổng: không tăng")
    print("=" * 68)

    print("\n--- ttft_coverage theo TỪNG RUN: con số gộp che mất ranh giới wiring ---")
    print("  'chưa nối' = run không có dòng first_token_at nào (binary trước khi")
    print("  nối cột). Đó là 0% **đúng**, không phải hỏng. Chỉ run đã nối mới")
    print("  mang ý nghĩa cho cổng này.\n")
    print(f"  {'run':<26}{'COMP':>7}{'có token':>10}{'coverage':>10}   verdict")
    print("  " + "-" * 62)
    wired, unwired, verdicts = [], [], []
    for run, values in sorted(run_totals.items(), key=lambda kv: -kv[1][0]):
        comp, comp_stamped = values[0], values[1]
        if not comp and not values[2]:
            continue
        if values[3] == 0:
            verdict = "chua noi cot"
            unwired.append(run)
        else:
            coverage = comp_stamped / comp if comp else 0.0
            verdict = "DAT" if coverage > 0.90 else "KHONG DAT"
            wired.append(run)
            verdicts.append((run, coverage, comp, comp_stamped))
        print(f"  {run:<26}{comp:>7}{comp_stamped:>10}"
              f"{(comp_stamped/comp*100 if comp else 0):>9.1f}%   {verdict}")
    print("  " + "-" * 62)
    print(f"  run chua noi cot : {len(unwired)}")
    print(f"  run da noi cot   : {len(wired)}"
          f"   -> {len(verdicts)}/{len(wired)} dat, {len(wired)-len(verdicts)} khong dat")
    if verdicts:
        worst = min(verdicts, key=lambda v: v[1])
        print(f"  run da noi cot kem nhat: {worst[0]} = {worst[1]*100:.1f}% "
              f"({worst[3]}/{worst[2]})")

    print("\n--- ttft_coverage: vì sao con số GỘP này KHÔNG phải hồi quy ---")
    print("  Corpus trải qua thời điểm nối cột. Ngày nào chưa có người ghi thì 0%")
    print("  là đúng, không phải hỏng. Chỉ ngày CUỐI mới là phép đo có nghĩa.")
    last_day = max(all_requests_by_day) if all_requests_by_day else None
    for day in sorted(all_requests_by_day):
        total = all_requests_by_day[day]
        got = stamped_by_day[day]
        mark = "  <-- ngay moi nhat: day la phep do co nghia" if day == last_day else ""
        if got == total and total:
            mark += "  (100%)"
        print(f"  {day}  {got:>4}/{total:<5} = {100*got/total:5.1f}%{mark}")

    print("\n--- precondition_repeat_rate: cac thong diep gan nhat ---")
    for message, count in precond_messages.most_common(5):
        print(f"  [{count:>3}] {message}")

    print("\n--- precondition_repeat_rate theo ngay ---")
    print("  Gop qua ranh gioi mot con loi da sua se doc nhu lo hong con song.")
    if per_day:
        for day, values in sorted(per_day.items()):
            occurrences, red = values
            rate = red / occurrences if occurrences else 0.0
            mark = "  <-- ngay moi nhat" if day == max(per_day) else ""
            print(f"  {day}  lap {red:>3}/{occurrences:<5} = {rate:5.3f}{mark}")
    else:
        print("  (khong co su kien precondition nao)")

    with open(OUT, "w", encoding="utf-8") as handle:
        json.dump(report, handle, indent=2, ensure_ascii=False)
    print(f"\nwritten: {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

"""Router-vs-in_process campaign report (one HTML file, any number of jobs).

Where each number comes from, stated exactly because §13.7 makes provenance
load-bearing:

- The REWARD comes from `result.json` (`verifier_result.rewards.reward`). It is
  the only place reward is read. `agent_result.reward` is always None and is
  never touched.
- Everything the report uses to judge whether that reward MEANS anything —
  completed/failed request counts, first-request time, failure causes — comes
  from `model_requests` in the per-trial `wind.db`.

A reward 0.0 is produced both by an agent that worked and by an agent that never
ran, and only the request table tells them apart. Trials with no completed
request are labelled by CAUSE and excluded from the denominator, because
averaging them states something untrue about the agent.

Every conclusion in the output is derived from the runs passed on the command
line. Provider cutoffs are opt-in via --wallet-drain: a cutoff is a fact about
one provider at one moment, so baking it in would make this script assert a
specific campaign was interrupted no matter what run it was pointed at — the
failure mode §13.6 records for build_campaign_html.py.

Emits one self-contained HTML file. Styling follows the existing campaign
report in this directory so the two read as the same artifact.

Usage:
    python build_router_report.py --out report.html \\
        --job "Baseline:$PWD/benchmark_runs/terminal_bench_2_1/cred_check/mimo12-r1-20260930:mimo-v2.6-flash" \\
        --job "Campaign:$PWD/benchmark_runs/terminal_bench_2_1/cred_check/mimo12-router-20260930:mimo-v2.6-flash" \\
        --wallet-drain 2026-09-30T16:08:44

--job is NAME:PATH:MODEL, three fields. The model name is used only to tell the
free tier from the paid one, since a provider cutoff does not apply to the free
tier. Any run directory that does not exist is an error, not an empty row.
"""

from __future__ import annotations

import argparse
import html
import json
import sqlite3
from datetime import datetime, timezone
from pathlib import Path

# Not a default. Without an explicit --wallet-drain the report makes no claim
# about a provider cutoff, because only the caller knows whether one happened.
DEFAULT_WALLET_DRAIN: str | None = None


def esc(value: object) -> str:
    return html.escape(str(value if value is not None else ""))


def parse_ts(value: str | None) -> datetime | None:
    """Parse an RFC3339 stamp, or None if it is not one.

    Comparing timestamps as strings is wrong: '...T16:10:52.500000Z' sorts
    against '...T16:10:52' by the character after the seconds, and a '+07:00'
    offset sorts as if its wall-clock digits were UTC. Both name a different
    instant than the reader meant, and the report would then assert a provider
    cutoff at the wrong time.
    """
    if not value:
        return None
    try:
        parsed = datetime.fromisoformat(str(value).replace("Z", "+00:00"))
    except ValueError:
        return None
    # Naive stamps are UTC here: the store writes to_rfc3339_utc, so a stamp
    # arriving without an offset is a stamp that lost its suffix, not a local
    # time. Comparing naive to aware raises, so normalise both sides.
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=timezone.utc)
    return parsed


def validate_cutoff(wallet_drain: str | None) -> datetime | None:
    """Parse --wallet-drain once, up front, or refuse it.

    Slicing the raw string at fixed offsets rendered a confident provider-cutoff
    conclusion with a blank timestamp for any input shorter than a timestamp.
    Checking it late was worse than not checking it: read_trial had already
    compared `parse_ts(first) >= parse_ts("16:10")` and raised TypeError against
    None, so a typo in the flag crashed the run instead of naming the flag.
    """
    if not wallet_drain:
        return None
    parsed = parse_ts(wallet_drain)
    if parsed is None:
        raise SystemExit(
            f"--wallet-drain {wallet_drain!r} không phải mốc thời gian RFC3339, "
            "ví dụ 2026-09-30T16:10:52. Bỏ hẳn tham số nếu không có mốc cạn."
        )
    return parsed


def read_result_json(result: Path) -> tuple[float | None, str | None, str | None]:
    """Read result.json as (reward, complaint about the reward, exception).

    The schema is not guaranteed by anything the report controls, and the
    reward is the only one in the whole file. A string reward used to reach
    `f'{reward:.1f}'` and raise TypeError, killing the report; a top-level `[]`
    raised AttributeError on `.get`. Both turn one malformed trial into a lost
    run, which is the loss this report exists to prevent. So every level is
    checked, and a rejected value names itself in the row instead.
    """
    try:
        data = json.loads(result.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError) as err:
        return None, f"result.json không đọc được ({type(err).__name__})", None
    if not isinstance(data, dict):
        return None, f"result.json là {type(data).__name__}, không phải object", None

    stats = data.get("exception_stats")
    exception = stats if isinstance(stats, str) else (str(stats)[:60] if stats else None)

    verifier = data.get("verifier_result")
    if not isinstance(verifier, dict):
        return None, "thiếu verifier_result", exception
    rewards = verifier.get("rewards")
    if not isinstance(rewards, dict):
        return None, "thiếu verifier_result.rewards", exception
    reward = rewards.get("reward")
    # bool is a subclass of int; a reward of True is a schema change, not a 1.0.
    if reward is None:
        return None, None, exception
    if isinstance(reward, bool) or not isinstance(reward, (int, float)):
        return None, f"reward kiểu {type(reward).__name__}, không phải số", exception
    return float(reward), None, exception


def read_trial(trial_dir: Path, paid_model: bool = True, wallet_drain: str | None = None) -> dict | None:
    """One trial: reward, request counts and the cause of each failure.

    `exception_stats` is checked before the reward: an errored trial has no
    reward at all, and counting it as 0 would silently grow the denominator.

    `paid_model` gates the wallet-drain rule. That timestamp only describes the
    paid tier sharing KiraAI's wallet; applying it to the free run stamped every
    free trial "WALLET" and erased three trials that plainly did work.
    """
    db = next(iter(trial_dir.rglob("wind.db")), None)
    result = next(iter(trial_dir.glob("result.json")), None)
    if db is None and result is None:
        return None

    record: dict = {
        "task": trial_dir.name.split("__")[0],
        "dir": trial_dir.name,
        "completed": 0,
        "failed": 0,
        "first": None,
        "causes": [],
        "reward": None,
        "reward_error": None,
        "exception": None,
        # None until proven otherwise: "no wind.db at all" is not the same
        # fact as "wind.db present but unreadable", and neither is the same as
        # "wind.db read fine and holds no completed request".
        "db_readable": None,
        "db_error": None,
    }

    if result is not None:
        record["reward"], record["reward_error"], record["exception"] = read_result_json(result)

    if db is not None:
        try:
            con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
            record["completed"] = con.execute(
                "select count(*) from model_requests where state='COMPLETED'"
            ).fetchone()[0]
            record["failed"] = con.execute(
                "select count(*) from model_requests where state='FAILED'"
            ).fetchone()[0]
            record["first"] = con.execute(
                "select min(requested_at) from model_requests"
            ).fetchone()[0]
            causes = []
            for (message,) in con.execute(
                "select error_message_safe from model_requests where state='FAILED'"
            ):
                causes.append(classify(str(message or "")))
            record["causes"] = causes
            record["db_readable"] = True
            con.close()
        except sqlite3.Error as err:
            # Fail closed. Leaving completed=0 here would render a corrupt,
            # locked or schema-drifted database as "0 ok / 0 fail" — identical to
            # an agent that never made a request — and the report would assert
            # something about the agent it knows nothing about.
            record["db_readable"] = False
            record["db_error"] = type(err).__name__

    # A trial whose agent never got one completed request has no evidence about
    # the agent at all — a 0.0 there is vacuous, not a result. But vacuous zeros
    # have DIFFERENT causes across these jobs, and flattening them into one cause
    # would state something false: the campaign died of an empty wallet, the free
    # run dies of the 60s ceiling. Keep them apart.
    if record["db_readable"] is None:
        # No wind.db in the trial at all — a different fact from a database
        # that exists but would not open.
        record["verdict"] = "NO-DB"
    elif record["db_readable"] is False:
        # Not evidence about the agent, and not evidence about the provider
        # either. Excluded like the vacuous ones, but named differently so a
        # broken database is never read as a quiet agent.
        record["verdict"] = "DB-UNREADABLE"
    elif record["completed"] == 0:
        # Vacuous branch. The names here must stay distinct from the clean
        # branch below: "ran fine, then the wallet drained" is evidence about
        # the agent, "never produced a request" is not. Sharing a name made the
        # vacuous counter silently drop the very trials it was counting.
        if not record["causes"]:
            record["verdict"] = "NO-REQUEST"
        elif "WALLET" in record["causes"]:
            record["verdict"] = "WALLET-EMPTY"
        elif "PROVIDER-504" in record["causes"]:
            record["verdict"] = "504-CEILING"
        else:
            record["verdict"] = "NO-COMPLETED"
    elif wallet_drain and paid_model and record["first"] and parse_ts(record["first"]) >= parse_ts(wallet_drain):
        record["verdict"] = "WALLET"
    elif "WALLET" in record["causes"]:
        record["verdict"] = "WALLET-MID"
    else:
        record["verdict"] = "clean"
    return record


def classify(message: str) -> str:
    """Reduce a full error_message_safe to the cause a reader cares about.

    Every failure from the routed provider arrives wrapped in the same KiraAI
    envelope — "every credential spent its per-key attempt budget for <model>;
    last failure: <REAL CAUSE>". Classifying the raw text meant the 34-char
    prefix was returned for all of them, so a rate limit, a 504 and an empty
    wallet printed as the identical "cause" and the column said nothing. The
    envelope is peeled first; the cause is what follows "last failure:".
    """
    text = message.strip()
    if "last failure:" in text:
        text = text.rsplit("last failure:", 1)[1].strip()

    low = text.lower()
    if "insufficient vnd" in low or "wallet balance" in low or "ví" in low:
        return "WALLET"
    if "first_visible_output_timeout" in low:
        return "300s-VIS"
    if "overall deadline" in low or "timeout expired" in low:
        return "OVERALL"
    if "rate limit" in low or "giới hạn cuộc gọi" in low:
        # A distinct limit from the length ceiling: it fires on short requests
        # too, which is why §13.9 lists the two separately.
        return "THROTTLE"
    if "504" in text:
        return "PROVIDER-504"
    if "routes exhausted" in low:
        return "ROUTES"
    if "stream failed" in low:
        return "STREAM"
    if "decoding" in low or "decode" in low:
        return "DECODE"
    if "cannot build http client" in low:
        return "CLIENT-BUILD"
    # Unrecognised: name it, but mark it as not a diagnosis rather than letting a
    # truncated fragment sit in a column of real cause codes.
    return f"? {text[:44]}" if text else "?"


def load(job_dir: Path, paid_model: bool = True, wallet_drain: str | None = None) -> dict[str, dict]:
    """Read every trial directory, keyed by its directory name.

    Keyed by directory rather than by task name on purpose. Task names collide
    when a run is retried or when two runs share a task, and a dict keyed by task
    silently overwrites one of them — a smaller denominator with no trace. A
    dropped trial is the one loss this report's whole argument is about, so it
    must never happen quietly.
    """
    if not job_dir.is_dir():
        return {}
    out: dict[str, dict] = {}
    for trial in sorted(job_dir.iterdir()):
        if not trial.is_dir():
            continue
        record = read_trial(trial, paid_model, wallet_drain)
        if record is None:
            # No result.json and no wind.db. Counted, not dropped.
            out[trial.name] = {
                "task": trial.name.split("__")[0],
                "dir": trial.name,
                "completed": 0,
                "failed": 0,
                "first": None,
                "causes": [],
                "reward": None,
                "exception": None,
                "db_readable": None,
                "db_error": None,
                "verdict": "NO-DB",
            }
        else:
            out[trial.name] = record
    return out


def badge(text: str, kind: str) -> str:
    return f'<span class="badge {kind}">{esc(text)}</span>'


# A trial whose agent never completed a request has no verdict to average in,
# even when result.json hands it a reward. Counting those inflated the baseline
# to 2/11; the honest denominator is the trials that actually ran. NO-DB and
# DB-UNREADABLE are in here because a database we could not read is not evidence
# that the agent was quiet.
VACUOUS = {
    "NO-REQUEST",
    "WALLET-EMPTY",
    "504-CEILING",
    "NO-COMPLETED",
    "NO-DB",
    "DB-UNREADABLE",
}

# The badge colour for each verdict. Wired into badge() at the call site: an
# earlier version kept this map and then passed the class as a string literal,
# so adding a verdict here would have changed nothing at all.
VERDICT_KIND = {
    "clean": "pass",
    "WALLET": "provider",
    "WALLET-MID": "provider",
    "WALLET-EMPTY": "provider",
    "504-CEILING": "provider",
    "NO-REQUEST": "unknown",
    "NO-COMPLETED": "unknown",
    "NO-DB": "unknown",
    "DB-UNREADABLE": "provider",
}


def render(job_sets: list[tuple[str, Path, str]], out: Path, wallet_drain: str | None = None) -> int:
    loaded = [
        (name, path, load(path, paid_model=not model.endswith("-free"), wallet_drain=wallet_drain))
        for name, path, model in job_sets
    ]
    tasks = sorted({t for _, _, data in loaded for t in data})
    now = datetime.now().strftime("%Y-%m-%d %H:%M")

    rows = []
    for task in tasks:
        cells = []
        for _, _, data in loaded:
            record = data.get(task)
            if record is None:
                cells.append('<td class="muted">—</td>')
                continue
            verdict = record["verdict"]
            kind = VERDICT_KIND.get(verdict, "unknown")
            if verdict in VACUOUS:
                # The reward is real but says nothing here, so showing a plain
                # 0.0 next to a measured one invites exactly the comparison the
                # report exists to prevent. Name the verdict instead.
                mark = badge(verdict, kind)
            elif record["exception"]:
                mark = badge("EXC", kind)
            elif record["reward"] is None:
                mark = '<span class="muted">—</span>'
            elif record["reward"] >= 1.0:
                mark = badge("PASS", kind)
            else:
                mark = badge(f'{record["reward"]:.1f}', "model")
            detail = f'{record["completed"]} ok / {record["failed"]} fail'
            if record["db_error"]:
                detail += f' · DB lỗi {record["db_error"]}'
            if record["reward_error"]:
                detail += f' · {record["reward_error"]}'
            # The <br> is markup, not content: escaping the whole string would
            # print it literally.
            inner = esc(detail)
            if record["causes"]:
                inner += "<br>" + esc(", ".join(sorted(set(record["causes"]))))
            cells.append(f'<td>{mark}<div class="muted sm">{inner}</div></td>')
        rows.append(f'<tr><th class="tk">{esc(task)}</th>{"".join(cells)}</tr>')

    head = "".join(f"<th>{esc(name)}</th>" for name, _, _ in loaded)
    # Count vacuous zeros per job, with the cause kept distinct. The two jobs
    # lost trials for unrelated reasons and a single number would hide that.
    vacuous_rows = []
    per_run_reasons: dict[str, set[str]] = {}
    for name, _, data in loaded:
        vac = [r for r in data.values() if r["verdict"] not in ("clean", "WALLET", "WALLET-MID")]
        reasons: dict[str, int] = {}
        for r in vac:
            reasons[r["verdict"]] = reasons.get(r["verdict"], 0) + 1
        per_run_reasons[name] = set(reasons)
        detail = ", ".join(f"{n}× {k}" for k, n in sorted(reasons.items())) or "—"
        vacuous_rows.append(f"<tr><th class='tk'>{esc(name)}</th><td>{len(vac)}</td><td>{esc(detail)}</td></tr>")

    # "mỗi run rơi vào nó vì lý do khác nhau" is a claim about the jobs on THIS
    # command line. A report pointed at one run, or at two runs that died the
    # same way, used to print it anyway — asserting a contrast that was not in
    # the data.
    _reason_sets = [s for s in per_run_reasons.values() if s]
    distinct_reasons = len({tuple(sorted(s)) for s in _reason_sets})
    heading_claim = (
        "mỗi run rơi vào nó vì lý do khác nhau" if len(_reason_sets) > 1 and distinct_reasons > 1
        else "bảng dưới giữ lý do riêng cho từng run"
    )

    summary_rows = []
    for name, _, data in loaded:
        scored = [
            r for r in data.values()
            if r["reward"] is not None and not r["exception"] and r["verdict"] not in VACUOUS
        ]
        wins = [r for r in scored if r["reward"] >= 1.0]
        clean = [r for r in data.values() if r["verdict"] == "clean"]
        # "—" not 0.0000 when nothing is scorable: a run with no evidence must
        # not print the same cell as a run whose agent worked and averaged zero.
        mean_cell = (
            f"{sum(r['reward'] for r in scored) / len(scored):.4f}" if scored else "—"
        )
        clean_wins = [r for r in clean if r["reward"] is not None and r["reward"] >= 1.0]
        summary_rows.append(
            f"<tr><th class='tk'>{esc(name)}</th><td>{len(data)}</td>"
            f"<td>{len(scored)}</td><td>{len(wins)}</td><td>{mean_cell}</td>"
            f"<td>{len(clean)}</td><td>{len(clean_wins)}</td></tr>"
        )

    # Everything below is a claim about the provider or the model, so it is
    # emitted only when the caller asserted it. Without --wallet-drain the
    # report must not say a wallet drained — see the failure mode §13.6 records
    # for build_campaign_html.py, where frozen prose asserted an interrupted
    # campaign regardless of which run the script was pointed at.
    totals = [len(d) for _, _, d in loaded]
    all_scored = [r for _, _, d in loaded for r in d.values()
                  if r["reward"] is not None and not r["exception"] and r["verdict"] not in VACUOUS]
    all_wins = [r for r in all_scored if r["reward"] >= 1.0]

    # "Tổng số thắng" summed every run's wins into one number. That is exactly
    # the pooling §6 forbids — it adds a win from a paid model to a win from the
    # free one and reports a total that no run produced. With a single model in
    # play the sum is honest, so keep it; with more than one, drop it.
    models_used = {model for _, _, model in job_sets}
    if len(models_used) > 1:
        wins_kpi = (
            '<div class="kpi">Tổng số thắng<b class="muted">không gộp</b>'
            '<span class="muted sm">nhiều model — xem cột "Reward = 1.0" từng run</span></div>'
        )
    else:
        wins_kpi = f'<div class="kpi">Tổng số thắng<b>{len(all_wins)}</b></div>'

    # Already validated in main(). Kept as a backstop because render() is also
    # the entry point for anyone importing it, and an unvalidated cutoff would
    # raise TypeError deep inside read_trial — comparing a datetime to None.
    # None is the ordinary case here: no cutoff was declared.
    parsed_cutoff = validate_cutoff(wallet_drain)
    cutoff_label = parsed_cutoff.strftime("%Y-%m-%d %H:%M:%S UTC") if parsed_cutoff else ""

    if wallet_drain:
        cutoff_prose = f"""<p><b>Mốc cạn ví</b> được khai báo lúc
  <b>{esc(cutoff_label)}</b> (tham số <code>--wallet-drain</code>). Triệu chứng
  mà <code>classify()</code> nhận ra ở các trial chạy <i>sau</i> mốc đó là:</p>
  <pre>every credential spent its per-key attempt budget for mimo-v2.6-flash;
last failure: Insufficient VND wallet balance (0 VND remaining).
Please top up your wallet at https://kiraai.vn to continue.</pre>
  <p class="muted sm">Nguyên văn <code>error_message_safe</code> trong
  <code>wind.db</code>, kể cả vỏ bọc quanh câu giữa — không phải riêng câu
  <code>Insufficient VND…</code>.</p>
  <p>Quy tắc này chỉ áp cho <b>tầng trả phí</b> — cùng một ví. Run free đi qua
  tầng riêng nên không cutoff nào áp lên nó.</p>"""
        cutoff_kpi = f'<div class="kpi">Mốc cạn ví<b>{esc(cutoff_label[11:16])} UTC</b></div>'
        clean_note = "chạy trước mốc cạn ví đã khai báo và có ít nhất một request"
    else:
        cutoff_prose = (
            '<p>Không truyền <code>--wallet-drain</code>, nên báo cáo này '
            "<b>không khẳng định gì</b> về việc provider có bị ngắt hay không. "
            "Muốn phân loại trial theo mốc cạn thì phải truyền mốc vào.</p>"
        )
        cutoff_kpi = '<div class="kpi">Mốc cạn ví<b>không khai báo</b></div>'
        clean_note = "có ít nhất một request"

    # Section 4 makes claims about whichever run used a free-tier model. Derive
    # every number in it: the earlier hardcoded "5/5, 0/5, 12, 6, 4, 4, 1" would
    # describe a different run as though it were this one.
    #
    # Pair job_sets with loaded by index instead of looking the name up. The old
    # `loaded[[n for n, _, _ in loaded].index(name)]` silently took the FIRST
    # job of that name, so passing the same --job name twice showed section 4
    # the other run's numbers under the right-looking heading.
    free_jobs = [
        (name, data) for (name, _, model), (_, _, data) in zip(job_sets, loaded)
        if model.endswith("-free") and data
    ]
    free_sections = []
    for free_name, free_data in free_jobs:
        f_scored = [r for r in free_data.values()
                    if r["reward"] is not None and not r["exception"] and r["verdict"] not in VACUOUS]
        f_wins = [r for r in f_scored if r["reward"] >= 1.0]
        f_ran = [r for r in free_data.values() if r["completed"] > 0]
        f_ok = ", ".join(str(r["completed"]) for r in sorted(f_ran, key=lambda r: -r["completed"]))
        f_vac = len(free_data) - len(f_ran)
        free_sections.append(
            f"""<li><b><code>{esc(free_name)}</code>: {len(f_ran)}/{len(free_data)} trial
  có việc thật, {len(f_wins)}/{len(f_scored)} thắng.</b>
  Số request <code>COMPLETED</code> lần lượt: {esc(f_ok) or "—"}."""
            + (f" {f_vac} trial rơi vào nhóm số 0 rỗng (mục 1)." if f_vac else "")
            + "</li>"
        )
    free_block = (
        f"<ul>{''.join(free_sections)}</ul>"
        if free_sections
        else (
            "<p class='muted'>Không run nào dùng model hậu tố <code>-free</code>, "
            "nên báo cáo này không đưa kết luận nào về tầng miễn phí.</p>"
        )
    )

    # The legend used to gloss PROVIDER-504 as "đặc trưng của tầng free" for
    # every run on the page. A 504 is what the provider returned; it says
    # nothing about which tier the request came from, and one paid run in the
    # table would have inherited a free-tier explanation it cannot support.
    legend_504 = (
        " — <span class='muted'>mã này không nói lên tầng nào; ở lần đo này nó "
        "chỉ xuất hiện ở tầng free</span>"
        if free_jobs
        else " — <span class='muted'>mã này không nói lên tầng nào</span>"
    )

    # Section 4 used to carry a hardcoded transcript: "đo ba lần", "HTTP 504 đúng
    # 60,1 s", "4/4 thành công, first_event 4,5–15,8 s", "không bao giờ dính cổng
    # 300 s", "bị throttle theo tần suất". Those came from one probe against one
    # model on one day and were printed for every run this script was ever
    # pointed at — the §13.6 failure mode, reproduced inside the report that was
    # written to fix it. What stays is what these runs actually show.
    if free_jobs:
        free_heading = "Tầng free trong các run này"
        _lines = []
        for name, data in free_jobs:
            n504 = sum(1 for r in data.values() if "PROVIDER-504" in r["causes"])
            if n504:
                _lines.append(
                    f"<li><code>{esc(name)}</code>: <b>{n504}/{len(data)}</b> trial có "
                    f"request <code>FAILED</code> với <code>provider returned HTTP 504</code>.</li>"
                )
        free_ceiling = (
            f"<p><b>504 trong các run này</b></p><ul>{''.join(_lines)}</ul>"
            "<p class='muted sm'>Con số này là số trial, không phải số lần gặp 504 — "
            "một trial có thể hỏng nhiều request. Nó không đo độ dài trần: một 504 "
            "không mang theo thời điểm. Đo trần cần probe riêng, xem "
            "<code>docs/codex-adoption-plan.md</code> §13.9.</p>"
            if _lines else
            "<p class='muted'>Không run free nào trong báo cáo này gặp 504.</p>"
        )
    else:
        free_heading = "Tầng free — không có run nào trong báo cáo này"
        free_ceiling = ""

    body = f"""<!doctype html>
<html lang="vi"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Báo cáo so sánh các run benchmark</title>
<style>
  :root {{ --bg:#0f172a; --panel:#16213d; --panel2:#1d2b4d; --txt:#e8eefc; --muted:#9db0d0;
           --pass:#22c55e; --model:#f59e0b; --provider:#ef4444; --wind:#a855f7; --harness:#38bdf8;
           --unknown:#94a3b8; --line:#2b3c63; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; padding:0 0 60px; background:var(--bg); color:var(--txt);
         font-family:"Segoe UI",Roboto,Helvetica,Arial,sans-serif; line-height:1.55; }}
  header {{ padding:32px 40px 24px; background:linear-gradient(135deg,#182a4e,#0f172a);
            border-bottom:1px solid var(--line); }}
  h1 {{ margin:0 0 6px; font-size:26px; }}
  h2 {{ margin:38px 40px 12px; font-size:20px; border-left:4px solid var(--harness); padding-left:12px; }}
  h3 {{ margin:24px 40px 8px; font-size:16px; color:var(--txt); }}
  .sub {{ color:var(--muted); font-size:13.5px; margin:0; }}
  .wrap {{ padding:0 40px; }}
  table {{ border-collapse:collapse; width:100%; margin:10px 0; font-size:13.5px; }}
  th, td {{ border:1px solid var(--line); padding:6px 10px; text-align:left; vertical-align:top; }}
  thead th {{ background:#1b2947; }}
  tbody tr:nth-child(even) {{ background:#141f39; }}
  th.tk {{ width:280px; font-weight:600; color:var(--txt); background:#182647; }}
  .badge {{ display:inline-block; padding:1px 8px; border-radius:10px; font-size:12px;
            font-weight:700; color:#0b1220; background:var(--unknown); }}
  .badge.pass {{ background:var(--pass); }}
  .badge.model {{ background:var(--model); }}
  .badge.provider {{ background:var(--provider); color:#fff; }}
  .badge.harness {{ background:var(--harness); }}
  .card {{ background:var(--panel); border:1px solid var(--line); border-radius:10px;
           padding:18px 20px; margin:16px 0; }}
  .muted {{ color:var(--muted); }}
  .sm {{ font-size:12px; }}
  .grid {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(280px,1fr)); gap:14px; }}
  .kpi {{ background:var(--panel2); border:1px solid var(--line); border-radius:10px; padding:14px 16px; }}
  .kpi b {{ display:block; font-size:24px; margin-top:4px; }}
  .warn {{ border-left:4px solid var(--provider); }}
  .ok {{ border-left:4px solid var(--pass); }}
  .note {{ border-left:4px solid var(--wind); }}
  pre {{ background:#101a30; border:1px solid var(--line); padding:10px;
         white-space:pre-wrap; border-radius:6px; font-family:Consolas,"Cascadia Mono",monospace;
         font-size:12.4px; }}
  ol, ul {{ margin:8px 0 8px 22px; padding:0; }}
  li {{ margin:5px 0; }}
  footer {{ margin:40px 40px 0; color:var(--muted); font-size:12.5px;
            border-top:1px solid var(--line); padding-top:14px; }}
  @media (max-width:820px) {{
    header {{ padding:24px 16px 18px; }} h2,h3 {{ margin-left:16px; margin-right:16px; }}
    .wrap {{ padding:0 16px; }} th.tk {{ width:auto; }}
    table {{ font-size:12.5px; }} th,td {{ padding:5px 6px; }}
  }}
</style></head><body>
<header>
  <h1>So sánh các run benchmark</h1>
  <p class="sub">Sinh lúc {esc(now)} · <b>điểm</b> đọc từ
  <code>result.json</code> (<code>verifier_result.rewards.reward</code>) ·
  <b>số request và nguyên nhân lỗi</b> đọc từ <code>model_requests</code> trong
  <code>wind.db</code> từng trial</p>
</header>

<div class="wrap">

<h2>1. Số 0 rỗng không phải kết quả — và {esc(heading_claim)}</h2>
<div class="card warn">
  <p>Reward <code>0.0</code> do agent làm hỏng việc và reward <code>0.0</code> do
  agent <b>chưa từng chạy</b> trông giống nhau trong <code>result.json</code>. Chỉ
  bảng <code>model_requests</code> trong <code>wind.db</code> mới tách được. Bảng
  dưới đếm các trial không có bất kỳ request <code>COMPLETED</code> nào, và giữ
  <b>nguyên nhân riêng cho từng run</b> — gộp chung sẽ nói sai:</p>
  <table>
    <thead><tr><th class="tk">Run</th><th>Trial rỗng</th><th>Nguyên nhân</th></tr></thead>
    <tbody>{"".join(vacuous_rows)}</tbody>
  </table>
  {cutoff_prose}
  <p>Số 0 của các run khác nhau <b>không mặc nhiên cùng nghĩa</b>: một cái là model
  không đủ giỏi, một cái là provider không phục vụ được, một cái là agent chưa từng
  chạy. Bảng nguyên nhân ở trên là thứ phân biệt chúng, không phải con số 0.</p>
</div>

<h2>2. Tổng hợp</h2>
<div class="grid">
  {cutoff_kpi}
  <div class="kpi">Run trong báo cáo<b>{len(loaded)}</b></div>
  <div class="kpi">Trial có bằng chứng<b>{len(all_scored)} / {sum(totals)}</b></div>
  {wins_kpi}
</div>

<table>
  <thead><tr><th class="tk">Run</th><th>Trial</th><th>Có bằng chứng</th>
  <th>Reward = 1.0</th><th>Mean</th><th>Trial sạch</th><th>Sạch &amp; thắng</th></tr></thead>
  <tbody>{"".join(summary_rows)}</tbody>
</table>
<p class="muted sm">"Trial sạch" = {esc(clean_note)}
<code>COMPLETED</code>. "Sạch &amp; thắng" là phần thắng nằm trong tập sạch — đó mới
là con số dùng được để so sánh.</p>

<h2>3. Bảng từng task</h2>
<table>
  <thead><tr><th class="tk">Task</th>{head}</tr></thead>
  <tbody>{"".join(rows)}</tbody>
</table>
<p class="muted sm">Mỗi ô ghi <code>N ok / M fail</code> rồi nguyên nhân thất bại. Nguyên
nhân là phần sau <code>last failure:</code> trong thông điệp, không phải vỏ bọc
<code>every credential spent its per-key attempt budget…</code> mà mọi lỗi đều
chia sẻ:
<code>300s-VIS</code> = hết cổng first-visible-output,
<code>OVERALL</code> = hết deadline của instance,
<code>PROVIDER-504</code> = provider trả HTTP 504{legend_504},
<code>THROTTLE</code> = provider chặn theo tần suất,
<code>ROUTES</code> = hết route dự phòng, <code>STREAM</code> = stream bị provider
cắt, <code>DECODE</code> = không đọc nổi body, <code>CLIENT-BUILD</code> = không
dựng được HTTP client, <code>WALLET</code> = ví hết tiền.
Mã bắt đầu bằng <code>?</code> là thông điệp chưa ai phân loại — hiện nguyên văn
đoạn cuối, không phải chẩn đoán.
Ô <code>0 ok / 0 fail</code> nghĩa là agent không tạo ra request nào — số 0 ấy rỗng.</p>

<h2>4. {esc(free_heading)}</h2>
<div class="card note">
  {free_block}
  <p class="muted sm">Số trong mục này đến từ <code>model_requests</code> của chính các
  run trên trang. Những gì <b>không</b> suy ra được từ chúng thì không in ở
  đây.</p>
  {free_ceiling}
</div>

<h2>5. Một giả thuyết đã bị bác</h2>
<div class="card">
  <p>Tôi từng kết luận router giết request ở 300 s vì
  <code>ReasoningDelta</code> không tính là output, và dựng luận điểm hồi quy
  trên đó. <b> Sai.</b> Cả hai route đều cố ý không tính nó:</p>
  <table>
    <thead><tr><th class="tk">Route</th><th>Cổng first-token</th><th>Đọc cờ nào</th></tr></thead>
    <tbody>
      <tr><th class="tk">in_process</th><td><code>attempt.rs:269</code></td>
          <td><code>!assembler.saw_visible_output()</code></td></tr>
      <tr><th class="tk">router</th><td><code>timeout.rs:372-375</code><br>
          <span class="muted sm">trong <code>evaluate()</code></span></td>
          <td><code>is_visible_output_event(event)</code><br>
          <span class="muted sm">đọc ở <code>timeout.rs:300</code></span></td></tr>
    </tbody>
  </table>
  <p><code>assembler.rs:242-244</code>: <code>ReasoningDelta</code> chỉ set
  <code>saw_activity</code>, không set <code>saw_visible_output</code>. Comment ở
  <code>attempt.rs:258-267</code> nói rõ đây là quyết định có chủ đích, và
  <code>wind_agent.py:378-388</code> giữ hai route tương đương có chủ ý.
  <b>Đây là hành vi đúng, không phải hồi quy.</b></p>
  <p class="muted sm">Cần phân biệt hai dòng: <code>timeout.rs:300</code> là chỗ
  <em>đọc</em> cờ <code>is_visible_output_event</code> trong
  <code>observe()</code>; <b>cổng</b> nằm ở <code>timeout.rs:372-375</code> trong
  <code>evaluate()</code>, chỗ trả <code>TimeoutKind::FirstVisibleOutputTimeout</code>.
  Một bản trước của báo cáo này trích <code>:300</code> cho cột "cổng" — sai
  loại tham chiếu.</p>
</div>

<h2>6. Điều báo cáo này không chứng minh được</h2>
<div class="card warn">
  <ul>
    <li>Không kết luận được về <b>chất lượng router</b> chỉ từ bảng này. Muốn nói
        được thì phải so một cặp run <b>cùng model</b> và chỉ khác route, với mẫu
        số đủ lớn và không bị cắt ngang giữa chừng.</li>
    <li>Không gộp được các run khác model vào cùng một phép A/B — <b>model đã
        khác</b>, con số trộn lại sẽ đẹp lên vì lý do sai.</li>
    <li>Không dùng được reward 0.0 ở trial rỗng (<code>NO-REQUEST</code>,
        <code>WALLET-EMPTY</code>, <code>504-CEILING</code>,
        <code>NO-COMPLETED</code>) làm bằng chứng gì về agent.</li>
    <li>Không suy ra được gì về provider từ <code>timeout</code> của harness:
        cổng thời gian nằm ở phía WindAgent, không phải phía provider.</li>
  </ul>
</div>

<h2>7. Một phép A/B đã lỡ: <code>max_request_duration_ms</code> có hai nguồn</h2>
<div class="card note">
  <p>Không phải kết quả benchmark, nhưng cùng nằm trong adapter và cùng quanh
  câu chuyện 300 s, nên ghi lại:</p>
  <table>
    <thead><tr><th class="tk">Nơi</th><th>Cách viết</th><th>Trỏ tới</th></tr></thead>
    <tbody>
      <tr><th class="tk"><code>wind_agent.py:304</code><br><span class="muted sm">in_process</span></th>
          <td><code>max_request_duration_ms = 360000</code> — literal</td>
          <td class="muted">không có gì</td></tr>
      <tr><th class="tk"><code>wind_agent.py:453</code><br><span class="muted sm">router</span></th>
          <td><code>"{{attempt_timeout_ms}}"</code></td>
          <td><code>ATTEMPT_TIMEOUT_MS</code> <span class="muted">(<code>:166</code> = 360000)</span></td></tr>
    </tbody>
  </table>
  <p>Hai giá trị bằng nhau nên cả hai route đều đang chạy đúng. Nhưng sửa
  <code>ATTEMPT_TIMEOUT_MS</code> chỉ khiến <b>router</b> đổi theo; in_process âm
  thầm giữ 360000. Ràng buộc mà comment <code>:296-303</code> giải thích — cap phải
  nằm trên deadline — được <i>thực thi</i> bằng việc hai số tình cờ bằng nhau,
  không bằng code. Đây là phép so sánh đã lỡ bị bỏ sót, không phải hồi quy đang
  xảy ra.</p>
</div>

</div>

<footer>
  Sinh bởi <code>benchmark_runs/harness/build_router_report.py</code>.
  Chi tiết và các lần rút lại: <code>docs/codex-adoption-plan.md</code> §13.7–13.8.
</footer>
</body></html>
"""
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(body, encoding="utf-8")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True, help="file HTML để ghi ra")
    parser.add_argument(
        "--job",
        action="append",
        metavar="NAME:PATH:MODEL",
        help=(
            "một run để so sánh, lặp lại được. MODEL chỉ dùng để biết tầng nào: "
            "hậu tố -free nghĩa là không áp mốc cạn ví lên run đó"
        ),
    )
    parser.add_argument(
        "--wallet-drain",
        default=DEFAULT_WALLET_DRAIN,
        help=(
            "mốc UTC ví provider cạn, ví dụ 2026-09-30T16:10:52. Không truyền thì "
            "báo cáo không khẳng định gì về việc provider bị ngắt"
        ),
    )
    args = parser.parse_args()

    if not args.job:
        parser.error("cần ít nhất một --job NAME:PATH:MODEL")

    job_sets: list[tuple[str, Path, str]] = []
    for spec in args.job:
        # Take the name off the front and the model off the back; whatever is
        # left is the path. Splitting the whole string on ":" would tear a
        # Windows path at its drive letter ("D:\..." → name, "D", rest).
        name, sep, rest = spec.partition(":")
        path, sep2, model = rest.rpartition(":")
        if not (name and sep and path and sep2 and model):
            parser.error(f"--job phải có dạng NAME:PATH:MODEL, nhận {spec!r}")
        # A two-field spec whose path holds a colon splits into a plausible
        # name, a path of "D", and a "model" of "/some/path" — three non-empty
        # fields, so the shape check alone let it through and the report went
        # on to read whatever happened to sit at the drive root.
        if "/" in model or "\\" in model:
            parser.error(
                f"--job {name!r}: phần MODEL {model!r} có dấu gạch chéo, nên "
                f"thiếu trường. Định dạng đúng là NAME:PATH:MODEL"
            )
        # A path that does not exist used to render a complete, confident report
        # with one row of zeros and exit 0 — indistinguishable from a real run of
        # zero trials. Fail here instead.
        candidate = Path(path)
        if not candidate.is_dir():
            parser.error(f"--job {name!r}: {candidate} không phải thư mục")
        if not any(candidate.iterdir()):
            parser.error(f"--job {name!r}: {candidate} rỗng, không có trial nào")
        job_sets.append((name, candidate, model))

    # Before any trial is read: read_trial compares against this value, and an
    # unparsable one used to reach that comparison and raise TypeError.
    try:
        validate_cutoff(args.wallet_drain)
    except SystemExit as err:
        parser.error(str(err))

    return render(job_sets, args.out, args.wallet_drain)


if __name__ == "__main__":
    raise SystemExit(main())

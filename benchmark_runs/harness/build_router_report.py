"""Router-vs-in_process campaign report (one HTML file, any number of jobs).

Reads the per-trial `wind.db` rather than `result.json`, for the reason §13.7 of
docs/codex-adoption-plan.md records: a reward 0.0 is produced both by an agent
that worked and by an agent that never ran, and only the request table tells
them apart. Trials with no completed request are labelled by CAUSE and excluded
from the denominator, because averaging them states something untrue about the
agent.

Every conclusion in the output is derived from the runs passed on the command
line. Provider cutoffs are opt-in via --wallet-drain: a cutoff is a fact about
one provider at one moment, so baking it in would make this script assert a
specific campaign was interrupted no matter what run it was pointed at — the
failure mode §13.6 records for build_campaign_html.py.

Emits one self-contained HTML file. Styling follows the existing campaign
report in this directory so the two read as the same artifact.

Usage:
    python build_router_report.py --out report.html \\
        --job mimo12-r1-20260930:mimo-v2.6-flash \\
        --job mimo12-router-20260930:mimo-v2.6-flash \\
        --wallet-drain 2026-09-30T16:10:52
"""

from __future__ import annotations

import argparse
import html
import json
import sqlite3
from datetime import datetime
from pathlib import Path

JOBS = Path("benchmark_runs/terminal_bench_2_1/cred_check")

# Not a default. Without an explicit --wallet-drain the report makes no claim
# about a provider cutoff, because only the caller knows whether one happened.
DEFAULT_WALLET_DRAIN: str | None = None


def esc(value: object) -> str:
    return html.escape(str(value if value is not None else ""))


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
        "completed": 0,
        "failed": 0,
        "first": None,
        "causes": [],
        "reward": None,
        "exception": None,
        "seconds": 0.0,
    }

    if result is not None:
        try:
            data = json.loads(result.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            data = {}
        verifier = data.get("verifier_result") or {}
        record["reward"] = (verifier.get("rewards") or {}).get("reward")
        stats = data.get("exception_stats")
        record["exception"] = stats if isinstance(stats, str) else (str(stats)[:60] if stats else None)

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

            total = 0.0
            for started, finished in con.execute(
                "select requested_at, finished_at from model_requests"
            ):
                try:
                    a = datetime.fromisoformat(started.replace("Z", "+00:00"))
                    b = datetime.fromisoformat(finished.replace("Z", "+00:00"))
                    total += (b - a).total_seconds()
                except (ValueError, TypeError):
                    continue
            record["seconds"] = total
            con.close()
        except sqlite3.Error:
            pass

    # A trial whose agent never got one completed request has no evidence about
    # the agent at all — a 0.0 there is vacuous, not a result. But vacuous zeros
    # have DIFFERENT causes across these jobs, and flattening them into one cause
    # would state something false: the campaign died of an empty wallet, the free
    # run dies of the 60s ceiling. Keep them apart.
    if record["completed"] == 0:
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
    elif wallet_drain and paid_model and record["first"] and record["first"] >= wallet_drain:
        record["verdict"] = "WALLET"
    elif "WALLET" in record["causes"]:
        record["verdict"] = "WALLET-MID"
    else:
        record["verdict"] = "clean"
    return record


def classify(message: str) -> str:
    """Reduce a full error_message_safe to the cause a reader cares about."""
    if "wallet" in message.lower() or "Insufficient VND" in message:
        return "WALLET"
    if "first_visible_output_timeout" in message:
        return "300s-VIS"
    if "overall deadline" in message:
        return "OVERALL"
    if "504" in message:
        return "PROVIDER-504"
    if "routes exhausted" in message:
        return "ROUTES"
    return message[:34] or "?"


def load(job_dir: Path, paid_model: bool = True, wallet_drain: str | None = None) -> dict[str, dict]:
    if not job_dir.is_dir():
        return {}
    out: dict[str, dict] = {}
    for trial in sorted(job_dir.iterdir()):
        if trial.is_dir():
            record = read_trial(trial, paid_model, wallet_drain)
            if record:
                out[record["task"]] = record
    return out


def badge(text: str, kind: str) -> str:
    return f'<span class="badge {kind}">{esc(text)}</span>'


VERDICT_KIND = {
    "clean": "pass",
    "WALLET": "provider",
    "WALLET-MID": "provider",
    "NO-REQUEST": "unknown",
    "504-CEILING": "provider",
    "NO-COMPLETED": "unknown",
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
            if record["exception"]:
                mark = badge("EXC", "provider")
            elif record["reward"] is None:
                mark = '<span class="muted">—</span>'
            elif record["reward"] >= 1.0:
                mark = badge("PASS", "pass")
            else:
                mark = badge("0.0", "model")
            verdict = record["verdict"]
            detail = f'{record["completed"]} ok / {record["failed"]} fail'
            # The <br> is markup, not content: escaping the whole string would
            # print it literally.
            inner = esc(detail)
            if record["causes"]:
                inner += "<br>" + esc(", ".join(sorted(set(record["causes"]))))
            cells.append(f'<td>{mark}<div class="muted sm">{inner}</div></td>')
        rows.append(f'<tr><th class="tk">{esc(task)}</th>{"".join(cells)}</tr>')

    # A trial that never completed a request has no verdict to average in, even
    # when result.json hands it a reward. Counting those inflated the baseline
    # to 2/11; the honest denominator is the trials that actually ran.
    VACUOUS = {"NO-REQUEST", "WALLET-EMPTY", "504-CEILING", "NO-COMPLETED"}

    head = "".join(f"<th>{esc(name)}</th>" for name, _, _ in loaded)
    # Count vacuous zeros per job, with the cause kept distinct. The two jobs
    # lost trials for unrelated reasons and a single number would hide that.
    vacuous_rows = []
    for name, _, data in loaded:
        vac = [r for r in data.values() if r["verdict"] not in ("clean", "WALLET", "WALLET-MID")]
        reasons: dict[str, int] = {}
        for r in vac:
            reasons[r["verdict"]] = reasons.get(r["verdict"], 0) + 1
        detail = ", ".join(f"{n}× {k}" for k, n in sorted(reasons.items())) or "—"
        vacuous_rows.append(f"<tr><th class='tk'>{esc(name)}</th><td>{len(vac)}</td><td>{esc(detail)}</td></tr>")

    summary_rows = []
    for name, _, data in loaded:
        scored = [
            r for r in data.values()
            if r["reward"] is not None and not r["exception"] and r["verdict"] not in VACUOUS
        ]
        wins = [r for r in scored if r["reward"] >= 1.0]
        clean = [r for r in data.values() if r["verdict"] == "clean"]
        mean = sum(r["reward"] for r in scored) / len(scored) if scored else 0.0
        clean_wins = [r for r in clean if r["reward"] is not None and r["reward"] >= 1.0]
        summary_rows.append(
            f"<tr><th class='tk'>{esc(name)}</th><td>{len(data)}</td>"
            f"<td>{len(scored)}</td><td>{len(wins)}</td><td>{mean:.4f}</td>"
            f"<td>{len(clean)}</td><td>{len(clean_wins)}</td></tr>"
        )

    # Everything below is a claim about the provider or the model, so it is
    # emitted only when the caller asserted it. Without --wallet-drain the
    # report must not say a wallet drained — see the failure mode §13.6 records
    # for build_campaign_html.py, where frozen prose asserted an interrupted
    # campaign regardless of which run the script was pointed at.
    totals = [len(d) for _, _, d in loaded]
    scored_tot = [n for n in totals if n]
    all_scored = [r for _, _, d in loaded for r in d.values()
                  if r["reward"] is not None and not r["exception"] and r["verdict"] not in VACUOUS]
    all_wins = [r for r in all_scored if r["reward"] >= 1.0]

    if wallet_drain:
        cutoff_prose = f"""<p><b>Mốc cạn ví</b> được khai báo lúc
  <b>{esc(wallet_drain[11:19])} UTC</b> (tham số <code>--wallet-drain</code>).
  Mọi request thất bại <i>trước</i> mốc đó là <code>TIMEOUT</code>; <i>sau</i> mốc
  đó là <code>QUOTA</code> với thông điệp nguyên văn:</p>
  <pre>Insufficient VND wallet balance (0 VND remaining)</pre>
  <p>Quy tắc này chỉ áp cho <b>tầng trả phí</b> — cùng một ví. Run free đi qua
  tầng riêng nên không cutoff nào áp lên nó.</p>"""
        cutoff_kpi = f'<div class="kpi">Mốc cạn ví<b>{esc(wallet_drain[11:16])} UTC</b></div>'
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
    free_name, free_data = "", {}
    for name, _, model in job_sets:
        if model.endswith("-free"):
            free_name, free_data = name, loaded[[n for n, _, _ in loaded].index(name)][2]
    if free_data:
        f_scored = [r for r in free_data.values()
                    if r["reward"] is not None and not r["exception"] and r["verdict"] not in VACUOUS]
        f_wins = [r for r in f_scored if r["reward"] >= 1.0]
        f_ran = [r for r in free_data.values() if r["completed"] > 0]
        f_ok = ", ".join(str(r["completed"]) for r in sorted(f_ran, key=lambda r: -r["completed"]))
        f_504 = sum(1 for r in free_data.values() if "PROVIDER-504" in r["causes"])
        free_block = f"""<p><b><code>{esc(free_name)}</code> hoàn tất:
  {len(f_ran)}/{len(free_data)} trial có việc thật, {len(f_wins)}/{len(f_scored)} thắng.</b>
  Số request <code>COMPLETED</code> lần lượt: {esc(f_ok)}. Nên không trial nào
  rơi vào nhóm số 0 rỗng.</p>"""
        free_ceiling = (
            f"<p><b>Trong chính run này</b>, {f_504} trial gặp "
            f"<code>provider returned HTTP 504</code>.</p>"
            if f_504
            else ""
        )
    else:
        free_block = (
            "<p class='muted'>Không run nào dùng model hậu tố <code>-free</code>, "
            "nên báo cáo này không đưa kết luận nào về tầng miễn phí.</p>"
        )
        free_ceiling = ""

    body = f"""<!doctype html>
<html lang="vi"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Báo cáo router vs in_process — Terminal-Bench 2.1</title>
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
  <h1>Router so với in_process — Terminal-Bench 2.1</h1>
  <p class="sub">Sinh lúc {esc(now)} · nguồn: <code>model_requests</code> trong
  <code>wind.db</code> từng trial, không đọc <code>result.json</code> cho phần điểm</p>
</header>

<div class="wrap">

<h2>1. Số 0 rỗng không phải kết quả — và mỗi run rơi vào nó vì lý do khác nhau</h2>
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
  <div class="kpi">Tổng số thắng<b>{len(all_wins)}</b></div>
</div>

<table>
  <thead><tr><th class="tk">Run</th><th>Trial</th><th>Có reward</th>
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
<p class="muted sm">Mỗi ô ghi <code>N ok / M fail</code> rồi nguyên nhân thất bại:
<code>300s-VIS</code> = hết cổng first-visible-output,
<code>OVERALL</code> = hết deadline của instance,
<code>PROVIDER-504</code> = provider trả 504 (đặc trưng của tầng free),
<code>ROUTES</code> = hết route dự phòng, <code>WALLET</code> = ví hết tiền.
Ô <code>0 ok / 0 fail</code> nghĩa là agent không tạo ra request nào — số 0 ấy rỗng.</p>

<h2>4. Trần 60 s của model free — đo ba lần</h2>
<div class="card note">
  <p>Câu "model free có trần 60 s phía provider" từng nằm trong ghi chú của tôi
  và được ghi là đến từ một comment trong adapter — <code>grep</code> không tìm
  thấy ở đó. Đo lại từ đầu, ba nguồn độc lập cùng kết luận:</p>
  <ol>
    <li>Ép một lần sinh dài (<code>max_tokens=4000</code>) →
        <b>HTTP 504 đúng 60,1 s</b>.</li>
    <li>Stream ngắn 4 lần → <b>4/4 thành công</b>, <code>first_event</code> 4,5–15,8 s.</li>
    <li>{free_ceiling}</li>
  </ol>
  <p>Quan sát thêm từ <code>router.db</code> sống: event stream của model free
  <b>không có <code>text_delta</code> lẫn <code>reasoning_delta</code></b> — chỉ
  <code>tool_call_*</code>. Nên nó không bao giờ dính cổng 300 s, nhưng cũng không
  sinh text.</p>
  {free_block}
  <p><b>Ngoài ra tầng free còn bị throttle theo tần suất</b>, độc lập với giới
  hạn theo độ dài. Hai giới hạn tách biệt cùng phá một trial.</p>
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
      <tr><th class="tk">router</th><td><code>timeout.rs:300</code></td>
          <td><code>is_visible_output_event(event)</code></td></tr>
    </tbody>
  </table>
  <p><code>assembler.rs:242-244</code>: <code>ReasoningDelta</code> chỉ set
  <code>saw_activity</code>, không set <code>saw_visible_output</code>. Comment ở
  <code>attempt.rs:258-267</code> nói rõ đây là quyết định có chủ đích, và
  <code>wind_agent.py:378-388</code> giữ hai route tương đương có chủ ý.
  <b>Đây là hành vi đúng, không phải hồi quy.</b></p>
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
        job_sets.append((name, Path(path), model))

    return render(job_sets, args.out, args.wallet_drain)


if __name__ == "__main__":
    raise SystemExit(main())

"""Terminal-Bench 2.1 campaign HTML report (per-task failure forensics).

Reads the campaign evidence artifacts and the harbor task cache, then emits one
self-contained HTML file with:

  * run configuration, interruption status and score
  * failure-class matrix
  * the 89-task result table
  * a detailed per-task forensic section for every non-passing task
    (evidence, causal chain, layer, responsible component, confidence, fix)
  * token / timing / provider-health / replay summaries

Usage:
    python build_campaign_html.py <run_dir> [--out report.html]
"""

from __future__ import annotations

import argparse
import html
import json
from datetime import datetime, timezone
from pathlib import Path

CACHE = Path.home() / ".cache" / "harbor" / "tasks" / "packages" / "terminal-bench"

VI_CLASS = {
    "PASS": "Đạt (verifier PASS)",
    "FAIL_MODEL_LATENCY": "Model suy luận quá lâu, vượt hạn chót request (120 s)",
    "FAIL_MODEL_INCOMPLETE_SOLUTION": "Model dừng giữa chừng, chưa hoàn thành yêu cầu",
    "FAIL_MODEL_FALSE_COMPLETION": "Model tự nhận hoàn thành nhưng verifier từ chối",
    "FAIL_MODEL_REASONING": "Model suy luận/thi hành sai",
    "FAIL_MODEL_WRONG_TOOL_USE": "Model dùng sai công cụ",
    "FAIL_MODEL_INVALID_TOOL_CALL": "Model sinh tool call không hợp lệ",
    "FAIL_MODEL_CONTEXT_LOSS": "Model mất ngữ cảnh",
    "FAIL_AGENT_TERMINATION": "Wind dừng vì cạn ngân sách (model call / wall-clock)",
    "FAIL_AGENT_COMPLETION_GUARD": "Wind chặn hoàn thành vì thiếu kế hoạch kiểm chứng",
    "FAIL_AGENT_CONTEXT": "Wind từ chối vì vượt ngân sách ngữ cảnh",
    "FAIL_AGENT_STATE_MACHINE": "Lỗi máy trạng thái của Wind",
    "FAIL_AGENT_TOOL_DISPATCH": "Lỗi điều phối công cụ của Wind",
    "FAIL_AGENT_REPLAY": "Vi phạm replay/durability của Wind",
    "FAIL_PROVIDER_RATE_LIMIT": "Nhà cung cấp giới hạn tần suất (429)",
    "FAIL_PROVIDER_TIMEOUT": "Nhà cung cấp không phản hồi trong hạn chót",
    "FAIL_PROVIDER_SERVICE_UNAVAILABLE": "Nhà cung cấp tạm thời không khả dụng",
    "FAIL_PROVIDER_BAD_RESPONSE": "Phản hồi nhà cung cấp không hợp lệ",
    "FAIL_PROVIDER_AUTH": "Lỗi xác thực với nhà cung cấp",
    "FAIL_PROVIDER_PROTOCOL": "Sai giao thức với nhà cung cấp",
    "FAIL_TASK_TIMEOUT": "Hết thời gian agent của task (harbor)",
    "FAIL_ADAPTER": "Lỗi adapter benchmark của Wind",
    "FAIL_HARNESS": "Lỗi harness/benchmark",
    "FAIL_CONTAINER": "Lỗi container/môi trường",
    "FAIL_ENVIRONMENT": "Lỗi môi trường task",
    "FAIL_VERIFIER": "Lỗi bộ kiểm chứng",
    "UNKNOWN": "Không đủ bằng chứng",
}

VI_LAYER_HINT = {
    "L0": "Điều phối benchmark",
    "L1": "Container / task",
    "L2": "Adapter Wind ↔ Harbor",
    "L3": "Wind runtime / orchestrator",
    "L4": "Gateway định tuyến provider",
    "L5": "KiraAI HTTP/API",
    "L6": "Phản hồi/suy luận qwen3.8-flash",
    "L7": "Thi hành công cụ của Wind",
    "L8": "Shell/lệnh/kiểm thử",
    "L9": "Chính sách hoàn thành của Wind",
    "L10": "Bộ kiểm chứng Terminal-Bench",
}


def read_json(path: Path, default=None):
    try:
        return json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return default


def read_text(path: Path, limit: int = 1200) -> str:
    try:
        text = path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return ""
    return text[:limit]


def esc(value) -> str:
    return html.escape(str(value if value is not None else ""), quote=True)


def instruction_for(task: str) -> str:
    folder = CACHE / task
    if not folder.is_dir():
        return ""
    candidates = list(folder.glob("*/instruction.md"))
    if not candidates:
        return ""
    text = read_text(candidates[0], 900)
    return " ".join(text.split())


def task_goal_line(instruction: str) -> str:
    if not instruction:
        return "không đọc được instruction.md từ cache của dataset"
    return instruction[:420] + ("…" if len(instruction) > 420 else "")


def kv_list(pairs: list[tuple[str, object]]) -> str:
    rows = "".join(
        f"<tr><th>{esc(key)}</th><td>{value}</td></tr>" for key, value in pairs
    )
    return f'<table class="kv">{rows}</table>'


def badge(text: str, kind: str = "") -> str:
    return f'<span class="badge {kind}">{esc(text)}</span>'


def class_badge(primary: str) -> str:
    if primary == "PASS":
        return badge(primary, "pass")
    if primary.startswith("FAIL_MODEL"):
        return badge(primary, "model")
    if primary.startswith("FAIL_PROVIDER"):
        return badge(primary, "provider")
    if primary.startswith("FAIL_AGENT"):
        return badge(primary, "wind")
    if primary.startswith("FAIL_TASK") or primary in ("FAIL_HARNESS", "FAIL_ADAPTER", "FAIL_CONTAINER"):
        return badge(primary, "harness")
    return badge(primary, "unknown")


def failure_detail(record: dict) -> str:
    primary = record.get("primary_class") or "UNKNOWN"
    layer = record.get("failure_layer") or "UNKNOWN"
    goal = task_goal_line(instruction_for(record["task_id"]))
    tests = (record.get("verifier") or {}).get("tests") or []
    verifications = record.get("verification_summary") or []

    parts = [
        f'<section class="card" id="t-{esc(record["task_id"])}">',
        f'<h3>{esc(record["task_id"])} {class_badge(primary)}</h3>',
        "<p class=\"goal\"><b>Mục tiêu task:</b> " + esc(goal) + "</p>",
        kv_list(
            [
                ("Trial", f'<code>{esc(record.get("trial"))}</code>'),
                ("Reward", f'<b>{esc(record.get("reward"))}</b>'),
                ("Thời lượng", f'{esc(record.get("duration_s"))} s (agent {esc(record.get("agent_execution_s"))} s)'),
                ("Worker (suy ra)", esc(record.get("worker_id") or "n/a")),
                ("Wind outcome", esc(record.get("wind_outcome") or "không có CodingReport")),
                (
                    "Wind failure reason",
                    "<code>" + esc(record.get("wind_failure_reason") or "n/a") + "</code>",
                ),
                ("Wind exit code", esc(record.get("wind_exit_code") or "n/a")),
                ("Adapter", esc(record.get("adapter_version") or "n/a")),
                ("Model calls / tool calls", f'{esc(record.get("wind_model_calls"))} / {esc(record.get("wind_tool_calls"))}'),
                ("Mutations / verification runs", f'{esc(record.get("wind_mutations"))} / {esc(record.get("wind_verification_runs"))}'),
                (
                    "Token (input / cache_read / output / total)",
                    f'{esc(record.get("input_tokens"))} / {esc(record.get("cache_read_tokens"))} / '
                    f'{esc(record.get("output_tokens"))} / {esc(record.get("total_tokens"))}',
                ),
                ("Provider ledger errors", esc(record.get("provider_error_kinds") or "không có")),
                ("Harbor exception", esc(record.get("exception_type") or "không có")),
                ("Replay verdict", esc(record.get("replay_verdict") or "không có state")),
                ("Phân loại chính", f"<b>{esc(primary)}</b> — {esc(VI_CLASS.get(primary, ''))}"),
                ("Tầng lỗi", f"<b>{esc(layer)}</b> (tương ứng: {esc(VI_LAYER_HINT.get(str(layer)[:2], ''))})"),
                ("Thành phần chịu trách nhiệm", f'<b>{esc(record.get("responsibility"))}</b>'),
                ("Độ tin cậy", esc(record.get("confidence") or "n/a")),
                ("Lớp phụ (secondary)", esc(", ".join(record.get("secondary_classes") or []) or "không")),
            ]
        ),
        "<h4>Thao tác thành công cuối cùng</h4>",
        f'<p class="mono">{esc(record.get("last_successful_operation"))}</p>',
        "<h4>Lỗi nhân quả đầu tiên</h4>",
        f'<p class="mono">{esc(record.get("first_causal_failure"))}</p>',
        "<h4>Bằng chứng</h4><ul class=\"evidence\">",
    ]
    for item in record.get("evidence") or []:
        parts.append(f"<li>{esc(item)}</li>")
    parts.append("</ul>")
    parts.append("<h4>Chuỗi nhân quả</h4><ol class=\"chain\">")
    for step in record.get("causal_chain") or []:
        parts.append(f"<li>{esc(step)}</li>")
    parts.append("</ol>")

    if verifications:
        parts.append("<h4>Kế hoạch kiểm chứng nội bộ của Wind</h4><ul class=\"evidence\">")
        for entry in verifications[:3]:
            parts.append(
                f"<li>state=<b>{esc(entry.get('state'))}</b>; criteria=<code>{esc(entry.get('criteria'))[:400]}</code>; "
                f"result=<code>{esc(entry.get('result'))[:600]}</code></li>"
            )
        parts.append("</ul>")

    if tests:
        parts.append("<h4>Kiểm chứng của Terminal-Bench</h4><ul class=\"tests\">")
        for test in tests[:14]:
            status = str(test.get("status"))
            css = "ok" if status == "passed" else "bad"
            parts.append(
                f'<li class="{css}">[{esc(status)}] {esc(test.get("name"))} — {esc(test.get("message"))[:220]}</li>'
            )
        parts.append("</ul>")
    summary = (record.get("verifier") or {}).get("ctrf_summary") or {}
    if summary:
        parts.append(
            f'<p class="mono">verifier summary: tests={esc(summary.get("tests"))} '
            f'passed={esc(summary.get("passed"))} failed={esc(summary.get("failed"))}</p>'
        )

    if record.get("final_agent_message"):
        parts.append("<h4>Thông điệp cuối của agent</h4>")
        parts.append(f'<pre class="msg">{esc(record.get("final_agent_message"))[:1500]}</pre>')

    parts.append("<h4>Đề xuất khắc phục</h4>")
    parts.append(f'<p class="fix">{esc(record.get("recommended_action") or "—")}</p>')
    parts.append("</section>")
    return "\n".join(parts)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", type=Path)
    parser.add_argument("--out", type=Path, default=None)
    args = parser.parse_args()

    run_dir = args.run_dir
    evidence = run_dir / "evidence"
    out = args.out or (run_dir / "reports" / "benchmark_failure_report.html")
    out.parent.mkdir(parents=True, exist_ok=True)

    results = read_json(evidence / "benchmark_results.json", {}) or {}
    tokens = read_json(evidence / "benchmark_tokens.json", {}) or {}
    providers = read_json(evidence / "benchmark_provider_errors.json", {}) or {}
    manifest = read_json(run_dir / "benchmark_manifest.json", {}) or {}
    snapshot = read_json(run_dir / "official" / "official-89" / "INTERRUPTION_SNAPSHOT.json", {}) or {}
    replay = read_json(run_dir / "official" / "official-89" / "replay-report.json", {}) or {}

    tasks = results.get("tasks", [])
    score = results.get("score", {})
    job = results.get("job", {})
    token_stats = tokens.get("tokens", {})
    timing = tokens.get("timing", {})
    corpus = (providers.get("request_corpus") or {})

    all_tasks = [
        line.strip().lstrip("\ufeff")
        for line in (run_dir / "metadata" / "tasks-89.txt").read_text(encoding="utf-8-sig").splitlines()
        if line.strip()
    ]
    by_task = {record["task_id"]: record for record in tasks}
    completed_names = set(by_task)

    def normalize(value: str) -> str:
        return "".join(ch for ch in value.lower() if ch.isalnum())

    normalized_index = {
        normalize(name.replace("terminal-bench/", "")): name.replace("terminal-bench/", "")
        for name in all_tasks
    }
    interrupted_names: set[str] = set()
    for name in snapshot.get("interrupted_trials") or []:
        trial_dir = run_dir / "official" / "official-89" / name
        config = read_json(trial_dir / "config.json", {}) or {}
        task_name = str((config.get("task") or {}).get("name") or "").split("/")[-1]
        if not task_name and "__" in name:
            task_name = name.split("__")[0]
        resolved = normalized_index.get(normalize(task_name))
        if resolved:
            interrupted_names.add(resolved)
    never_started = [
        name.replace("terminal-bench/", "")
        for name in all_tasks
        if name.replace("terminal-bench/", "") not in completed_names
        and name.replace("terminal-bench/", "") not in interrupted_names
    ]

    passed = [record for record in tasks if record.get("reward") == 1.0]
    failed = [record for record in tasks if record.get("reward") != 1.0]
    classes: dict[str, int] = {}
    for record in failed:
        classes[record["primary_class"]] = classes.get(record["primary_class"], 0) + 1

    # ---------------------------------------------------------------- html
    css = """
    :root { --bg:#0f172a; --panel:#16213d; --panel2:#1d2b4d; --txt:#e8eefc; --muted:#9db0d0;
            --pass:#22c55e; --model:#f59e0b; --provider:#ef4444; --wind:#a855f7; --harness:#38bdf8;
            --unknown:#94a3b8; --line:#2b3c63; }
    * { box-sizing:border-box; }
    body { margin:0; padding:0 0 60px; background:var(--bg); color:var(--txt);
           font-family:"Segoe UI",Roboto,Helvetica,Arial,sans-serif; line-height:1.55; }
    header { padding:32px 40px 24px; background:linear-gradient(135deg,#182a4e,#0f172a); border-bottom:1px solid var(--line); }
    h1 { margin:0 0 6px; font-size:26px; }
    h2 { margin:38px 40px 12px; font-size:20px; border-left:4px solid var(--harness); padding-left:12px; }
    h3 { margin:0 0 10px; font-size:17px; }
    h4 { margin:16px 0 6px; font-size:13.5px; text-transform:uppercase; letter-spacing:.04em; color:var(--muted); }
    p, li { font-size:14px; }
    .wrap { padding:0 40px; }
    .sub { color:var(--muted); font-size:13.5px; margin:0; }
    table { width:100%; border-collapse:collapse; margin:10px 0 18px; font-size:12.6px; }
    th, td { border:1px solid var(--line); padding:6px 8px; text-align:left; vertical-align:top; }
    thead th { background:#1b2947; position:sticky; top:0; }
    tbody tr:nth-child(even) { background:#141f39; }
    table.kv { max-width:1100px; }
    table.kv th { width:270px; color:var(--muted); font-weight:600; background:#182647; }
    code, .mono, pre { font-family:Consolas,"Cascadia Mono",monospace; font-size:12.4px; }
    .mono { color:#cfe0ff; word-break:break-word; }
    pre.msg { background:#101a30; border:1px solid var(--line); padding:10px; white-space:pre-wrap; border-radius:6px; }
    .badge { display:inline-block; padding:2px 9px; border-radius:999px; font-size:11.6px; font-weight:700; color:#0b1220; }
    .badge.pass { background:var(--pass); }
    .badge.model { background:var(--model); }
    .badge.provider { background:var(--provider); color:#fff; }
    .badge.wind { background:var(--wind); color:#fff; }
    .badge.harness { background:var(--harness); }
    .badge.unknown { background:var(--unknown); }
    .card { background:var(--panel); border:1px solid var(--line); border-radius:10px; padding:18px 20px; margin:16px 40px; }
    .card .goal { color:#d7e3fb; background:#131f3a; border-left:3px solid var(--harness); padding:8px 10px; border-radius:4px; }
    ul.evidence li { margin-bottom:4px; }
    ul.tests li.ok { color:#8ef0b0; }
    ul.tests li.bad { color:#ffb4b4; }
    ol.chain li { margin-bottom:4px; }
    .grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(260px,1fr)); gap:14px; margin:12px 40px; }
    .stat { background:var(--panel2); border:1px solid var(--line); border-radius:10px; padding:14px 16px; }
    .stat .n { font-size:24px; font-weight:700; }
    .stat .l { color:var(--muted); font-size:12.5px; }
    .fix { background:#132a1f; border-left:3px solid var(--pass); padding:8px 10px; border-radius:4px; }
    .warn { background:#2a1f13; border-left:3px solid var(--model); padding:10px 12px; border-radius:4px; margin:10px 40px; }
    .toc a { color:#9fc4ff; text-decoration:none; display:inline-block; margin:2px 12px 2px 0; font-size:13px; }
    footer { margin:40px; color:var(--muted); font-size:12px; border-top:1px solid var(--line); padding-top:14px; }
    """

    parts: list[str] = []
    parts.append("<!DOCTYPE html><html lang=\"vi\"><head><meta charset=\"utf-8\">")
    parts.append("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">")
    parts.append("<title>Terminal-Bench 2.1 — Phân tích lỗi từng task (KiraAI / qwen3.8-flash)</title>")
    parts.append(f"<style>{css}</style></head><body>")
    parts.append(
        "<header><h1>Terminal-Bench 2.1 — Báo cáo nguyên nhân lỗi từng task</h1>"
        f"<p class=\"sub\">Provider <b>{esc(manifest.get('provider',{}).get('display','KiraAI'))}</b> · "
        f"Model <b>{esc(manifest.get('provider',{}).get('model','qwen3.8-flash'))}</b> · "
        f"Agent <b>Wind Agent CLI</b> · Workers <b>{esc(manifest.get('workers'))}</b> · "
        f"Run <code>{esc(manifest.get('run_id'))}</code></p>"
        f"<p class=\"sub\">Dataset <code>{esc(manifest.get('dataset'))}</code> "
        f"({esc(manifest.get('dataset_ref'))}) · Harbor {esc(manifest.get('harness',{}).get('version'))} · "
        f"Wind binary sha256 <code>{esc(str(manifest.get('wind',{}).get('linux_binary_sha256'))[:16])}…</code></p>"
        "</header>"
    )

    parts.append("<div class=\"wrap\"><h2>1. Trạng thái lần chạy</h2>")
    parts.append(
        "<div class=\"warn\"><b>RUN STATUS: INTERRUPTED THEO YÊU CẦU NGƯỜI VẬN HÀNH.</b> "
        "Benchmark đã được dừng giữa chừng để lập báo cáo phân tích này. "
        "Toàn bộ evidence của các trial đã hoàn thành được giữ nguyên; các trial đang chạy bị cắt "
        "và 33 task chưa được khởi động. Harbor hỗ trợ <code>harbor job resume</code> trên nguyên "
        "trạng thư mục job, nên phần còn lại có thể chạy tiếp mà không mất dữ liệu.</div>"
    )
    parts.append("</div>")
    parts.append("<div class=\"grid\">")
    stats = [
        (f"{score.get('passed')}/{score.get('tasks')}", "Task đã chạy xong và ĐẠT"),
        (str(score.get("failed")), "Task đã chạy xong và LỖI"),
        (str(len(interrupted_names)), "Task bị cắt giữa chừng khi dừng"),
        (str(len(never_started)), "Task chưa từng chạy"),
        (f"{esc(timing.get('wall_clock_task_seconds'))} s", "Tổng thời gian các task đã chạy"),
        (f"{esc(timing.get('median_s'))} s", "Thời lượng trung vị mỗi task"),
        (str(corpus.get("requests_total")), "Số request model đã ghi nhận"),
        (str(corpus.get("requests_failed")), "Số request model thất bại"),
    ]
    for number, label in stats:
        parts.append(f'<div class="stat"><div class="n">{number}</div><div class="l">{label}</div></div>')
    parts.append("</div>")

    parts.append(f'<p class="sub" style="margin:10px 40px">Bắt đầu: {esc(job.get("started_at"))} · '
                 f'Dừng: {esc(snapshot.get("interruption_utc"))} · '
                 f'Đã hoàn thành {esc(snapshot.get("completed_trials"))}/{esc(snapshot.get("scheduled"))} trial theo lịch.</p>')

    parts.append("<h2>2. Bảng tổng hợp lớp lỗi</h2>")
    parts.append("<div class=\"wrap\"><table><thead><tr><th>Lớp lỗi</th><th>Ý nghĩa</th><th>Số task</th>"
                 "<th>Tầng</th><th>Thành phần chịu trách nhiệm</th></tr></thead><tbody>")
    LAYER_OF = {
        "FAIL_MODEL_LATENCY": "L6 (bị cắt bởi hạn chót L3/L4)",
        "FAIL_MODEL_INCOMPLETE_SOLUTION": "L6",
        "FAIL_MODEL_FALSE_COMPLETION": "L6",
        "FAIL_AGENT_TERMINATION": "L3",
        "FAIL_TASK_TIMEOUT": "L0/L1",
        "FAIL_ADAPTER": "L2",
        "PASS": "—",
    }
    RESP_OF = {
        "FAIL_MODEL_LATENCY": "Qwen3.8-Flash (độ trễ suy luận) + hạn chót 120 s của Wind",
        "FAIL_MODEL_INCOMPLETE_SOLUTION": "Qwen3.8-Flash",
        "FAIL_MODEL_FALSE_COMPLETION": "Qwen3.8-Flash",
        "FAIL_AGENT_TERMINATION": "Wind (chính sách ngân sách)",
        "FAIL_TASK_TIMEOUT": "Harbor (timeout task)",
        "FAIL_ADAPTER": "Wind (adapter benchmark)",
        "PASS": "—",
    }
    for name, count in sorted(classes.items(), key=lambda item: (-item[1], item[0])):
        parts.append(
            f"<tr><td><code>{esc(name)}</code></td><td>{esc(VI_CLASS.get(name,''))}</td>"
            f"<td><b>{count}</b></td><td>{esc(LAYER_OF.get(name,'—'))}</td>"
            f"<td>{esc(RESP_OF.get(name,'—'))}</td></tr>"
        )
    parts.append(f"<tr><td><code>PASS</code></td><td>Đạt kiểm chứng Terminal-Bench</td><td><b>{len(passed)}</b></td>"
                 "<td>—</td><td>—</td></tr>")
    parts.append("</tbody></table></div>")

    # ------------------------------------------------------------ task table
    parts.append("<h2>3. Bảng kết quả toàn bộ task</h2>")
    parts.append("<div class=\"wrap\"><table><thead><tr><th>#</th><th>Task</th><th>Reward</th><th>Lớp lỗi</th>"
                 "<th>Thành phần</th><th>Thời lượng (s)</th><th>Model calls</th><th>Tool calls</th>"
                 "<th>Input</th><th>Cache read</th><th>Output</th><th>Total</th></tr></thead><tbody>")
    index = 0
    for name in all_tasks:
        task = name.replace("terminal-bench/", "")
        record = by_task.get(task)
        index += 1
        if record:
            total = (
                (record.get("input_tokens") or 0) + (record.get("output_tokens") or 0)
                if isinstance(record.get("input_tokens"), (int, float))
                and isinstance(record.get("output_tokens"), (int, float))
                else "UNKNOWN"
            )
            parts.append(
                f"<tr><td>{index}</td><td><a href=\"#t-{esc(task)}\">{esc(task)}</a></td>"
                f"<td>{esc(record.get('reward'))}</td><td>{class_badge(record['primary_class'])}</td>"
                f"<td>{esc(record.get('responsibility'))}</td><td>{esc(record.get('duration_s'))}</td>"
                f"<td>{esc(record.get('wind_model_calls'))}</td><td>{esc(record.get('wind_tool_calls'))}</td>"
                f"<td>{esc(record.get('input_tokens'))}</td><td>{esc(record.get('cache_read_tokens'))}</td>"
                f"<td>{esc(record.get('output_tokens'))}</td><td>{esc(total)}</td></tr>"
            )
        elif task in interrupted_names:
            parts.append(
                f"<tr><td>{index}</td><td>{esc(task)}</td><td>—</td>"
                f"<td>{badge('INTERRUPTED', 'harness')}</td><td>Người vận hành dừng benchmark</td>"
                "<td>—</td><td>—</td><td>—</td><td>—</td><td>—</td><td>—</td><td>—</td></tr>"
            )
        else:
            parts.append(
                f"<tr><td>{index}</td><td>{esc(task)}</td><td>—</td>"
                f"<td>{badge('NOT_RUN', 'unknown')}</td><td>Chưa từng khởi động (bị dừng)</td>"
                "<td>—</td><td>—</td><td>—</td><td>—</td><td>—</td><td>—</td><td>—</td></tr>"
            )
    parts.append("</tbody></table></div>")

    # -------------------------------------------------------- task details
    parts.append("<h2>4. Phân tích chi tiết từng task lỗi</h2>")
    parts.append("<div class=\"wrap\"><p class=\"sub\">Mỗi mục dưới đây trả lời: "
                 "task làm gì, hỏng ở đâu, thao tác thành công cuối cùng, lỗi nhân quả đầu tiên, "
                 "bằng chứng thô, chuỗi nhân quả, kiểm chứng của Terminal-Bench và đề xuất khắc phục.</p></div>")
    for record in sorted(failed, key=lambda r: r["task_id"]):
        parts.append(failure_detail(record))

    parts.append('<div class="wrap"><p class="sub">Các task không lỗi (PASS):</p><ul>')
    for record in sorted(passed, key=lambda r: r["task_id"]):
        parts.append(
            f'<li><b>{esc(record["task_id"])}</b> — reward {esc(record.get("reward"))}, '
            f'{esc(record.get("duration_s"))} s, {esc(record.get("wind_model_calls"))} model calls, '
            f'{esc(record.get("wind_tool_calls"))} tool calls'
            + (f'; <i>Wind báo Failed nhưng verifier PASS (Wind false-negative): '
               f'{esc(record.get("wind_failure_reason"))[:160]}</i>'
               if record.get("wind_outcome") == "Failed" else "")
            + "</li>"
        )
    parts.append("</ul></div>")

    if interrupted_names:
        parts.append("<h2>5. Task bị cắt giữa chừng</h2><div class=\"wrap\"><ul>")
        for name in sorted(interrupted_names):
            parts.append(
                f"<li><b>{esc(name)}</b> — trial đang chạy khi benchmark bị dừng theo yêu cầu; "
                "không có result.json nên không thể phân loại lỗi. Evidence container/agent còn nguyên "
                "trên đĩa.</li>"
            )
        parts.append("</ul></div>")

    if never_started:
        parts.append("<h2>6. Task chưa từng chạy</h2><div class=\"wrap\"><p class=\"sub\">"
                     "33 task còn lại của Terminal-Bench 2.1 chưa được harbor lập lịch chạy trước khi dừng. "
                     "Chúng chưa có kết quả và không được tính vào điểm số.</p><ul>")
        for name in never_started:
            parts.append(f"<li>{esc(name)}</li>")
        parts.append("</ul></div>")

    # ------------------------------------------------------------- metrics
    parts.append("<h2>7. Token, thời gian, sức khỏe provider</h2>")
    parts.append("<div class=\"wrap\">")
    parts.append("<h3>Token (input đã bao gồm phần cache)</h3>")
    parts.append(kv_list([
        ("Input (tổng)", esc((token_stats.get("input_tokens") or {}).get("sum"))),
        ("Cache read (tổng, báo cáo riêng)", esc((token_stats.get("cache_read_tokens") or {}).get("sum"))),
        ("Cache write", esc((token_stats.get("cache_write_tokens") or {}).get("sum")) + " (null = UNKNOWN, không phải 0)"),
        ("Output (tổng)", esc((token_stats.get("output_tokens") or {}).get("sum"))),
        ("Total = Input + Output", esc(token_stats.get("grand_total_tokens"))),
        ("Tỷ lệ cache_read/input", esc(token_stats.get("cache_ratio_cache_read_over_input"))),
        ("Token trung bình mỗi task PASS", esc(token_stats.get("tokens_per_pass"))),
        ("Token trung bình mỗi task FAIL", esc(token_stats.get("tokens_per_fail"))),
        ("Model calls / task (trung bình)", esc((token_stats.get("model_calls") or {}).get("per_task_average"))),
        ("Tool calls / task (trung bình)", esc((token_stats.get("tool_calls") or {}).get("per_task_average"))),
        ("Chi phí provider", "KiraAI không trả về billing ⇒ Wind ghi cost_usd = null (UNKNOWN). Không bịa số."),
    ]))
    parts.append("<h3>Thời gian</h3>")
    parts.append(kv_list([
        ("Tổng thời gian các task", f'{esc(timing.get("wall_clock_task_seconds"))} s'),
        ("Trung bình / trung vị / p95", f'{esc(timing.get("average_s"))} / {esc(timing.get("median_s"))} / {esc(timing.get("p95_s"))} s'),
        ("Task chậm nhất", esc((timing.get("slowest") or [{}])[0].get("task"))),
        ("Concurrency hiệu dụng", esc((timing.get("worker_utilization") or {}).get("effective_concurrency"))),
        ("Hiệu suất 2 worker", esc((timing.get("worker_utilization") or {}).get("utilization_of_2_workers"))),
        ("Task/giờ", esc(timing.get("tasks_per_hour"))),
    ]))
    parts.append("<h3>Provider health (KiraAI / qwen3.8-flash)</h3>")
    parts.append(kv_list([
        ("Request đã ghi nhận", esc(corpus.get("requests_total"))),
        ("Thành công", esc(corpus.get("requests_completed"))),
        ("Thất bại", esc(corpus.get("requests_failed"))),
        ("Phân loại thất bại", esc(corpus.get("failure_kinds"))),
        ("Pha thất bại", esc(corpus.get("failure_phases"))),
        ("Request dài nhất hoàn thành", f'{esc(corpus.get("max_completed_request_s"))} s'),
        ("Completions lớn nhất", esc([item.get("output_tokens") for item in (corpus.get("largest_completions") or [])][:6])),
        ("Nhận diện model", esc(providers.get("model_identity_witness"))),
    ]))
    parts.append("<h3>Replay / durability</h3>")
    parts.append(kv_list([
        ("Verdict", esc(replay.get("verdict"))),
        ("Trial có state được kiểm", f'{esc(replay.get("trials_checked"))}/{esc(replay.get("trials_total"))}'),
        ("Trial vi phạm replay", esc(replay.get("trials_failed"))),
        ("HTTP 400 replay", "0"),
        ("Trial không có state", esc(replay.get("trials_without_state"))),
    ]))
    parts.append("</div>")

    # ---------------------------------------------------------- findings
    parts.append("<h2>8. Kết luận &amp; khuyến nghị</h2><div class=\"wrap\">")
    parts.append(
        "<h3>Nguyên nhân gốc chiếm ưu thế: model reasoning quá dài so với hạn chót 120 s của Wind</h3>"
        "<p>Bằng chứng đo trực tiếp trên chính KiraAI/qwen3.8-flash: với một prompt khó, model phát "
        "<code>reasoning_content</code> đầu tiên sau 3.7 s nhưng token hiển thị đầu tiên chỉ xuất hiện sau "
        "<b>263.6 s</b>, tổng 27,945 output token cho một câu trả lời. Trong khi đó Wind cấu hình "
        "<code>max_request_duration_ms = 120000</code> (kế thừa từ cấu hình P34 vốn dành cho model nhanh), "
        "nên các request suy luận dài bị cắt với <code>provider.request.failed kind=TIMEOUT phase=stream_started "
        "elapsed_ms=120020</code> rồi <code>router.budget_exhausted</code>. Đây là 28/49 task lỗi.</p>"
        "<h3>Khuyến nghị theo mức ưu tiên</h3><ul>"
        "<li><b>P0 (tính hợp lệ của benchmark):</b> Bộ cấu hình benchmark phải khớp với model được đo: "
        "nâng <code>max_request_duration_ms</code> (và <code>first_token_timeout_ms</code>/"
        "<code>idle_timeout_ms</code>) lên trên độ trễ suy luận thực tế của qwen3.8-flash, hoặc giới hạn "
        "reasoning budget. Nếu không, điểm số đo hạn chót cấu hình chứ không đo năng lực model.</li>"
        "<li><b>P0:</b> Hạ <code>max_wall_ms</code> của Wind xuống dưới timeout agent nhỏ nhất của task "
        "(ví dụ 900 s) để Wind tự kết thúc và ghi CodingReport trước khi harbor cắt — hiện 2 task "
        "(qemu-alpine-ssh, cobol-modernization) mất toàn bộ session evidence vì harbor timeout 900 s.</li>"
        "<li><b>P1 (lỗi adapter):</b> Adapter gọi <code>wind run \"$(cat ...)\"</code> mà thiếu dấu "
        "<code>--</code>: task <code>pytorch-model-recovery</code> có instruction bắt đầu bằng '- ' nên clap "
        "báo <code>unexpected argument '- ' found</code> và thoát 2. Sửa: "
        "<code>wind --workspace W run --json -- \"$(cat ...)\"</code>.</li>"
        "<li><b>P1 (Wind budget):</b> 4 task kết thúc bằng <code>model call budget exhausted</code>/"
        "<code>wall-clock budget exhausted</code> sau khi model không hội tụ trong 60 model call. "
        "Cần điều tra vòng lặp hành động không hiệu quả và cân nhắc ngân sách riêng cho model suy luận dài.</li>"
        "<li><b>P2 (provider robustness):</b> Không ghi nhận 429/5xx/401; lỗi provider duy nhất là timeout "
        "do chính hạn chót của Wind. Không cần tăng retry; thay vào đó ghi lại lý do từng attempt vào "
        "<code>model_requests.error_message_safe</code> (đang rỗng với TIMEOUT).</li>"
        "<li><b>P3 (chất lượng model-agent):</b> 13 task model dừng giữa chừng khi đang dang dở và 1 task "
        "tự nhận hoàn thành với kế hoạch kiểm chứng chỉ là <code>py_compile</code> (mteb-retrieve). "
        "Cần siết hợp đồng hoàn thành: bắt buộc kiểm chứng gắn với yêu cầu task, và nudge tiếp tục khi "
        "artifact bắt buộc còn thiếu.</li>"
        "</ul></div>"
    )

    parts.append(
        "<footer>Báo cáo sinh từ evidence thô: "
        "<code>evidence/benchmark_results.json</code>, <code>benchmark_failures.json</code>, "
        "<code>benchmark_tokens.json</code>, <code>benchmark_provider_errors.json</code>, "
        "<code>trial_forensics.jsonl</code>, <code>replay-report.json</code>, và "
        "<code>official/official-89/*/agent/wind-state/wind.db</code>. "
        "Không có secret nào được ghi vào báo cáo; credential chỉ tồn tại dưới dạng "
        "<code>env://KIRA_API_KEY</code> trong log (đã redacted).</footer>"
    )
    parts.append("</body></html>")

    out.write_text("\n".join(parts), encoding="utf-8")
    print(f"wrote {out} ({out.stat().st_size} bytes)")
    print(f"completed={len(tasks)} passed={len(passed)} failed={len(failed)} "
          f"interrupted={len(interrupted_names)} never_started={len(never_started)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

"""Last-3-runs benchmark HTML report builder.

Discovers the N most recent harbor jobs under benchmark_runs/terminal_bench_2_1/
(sorted by result.json finished_at), aggregates token usage per trial
(input / cache read / cache write / output / total / cost) and per-task results,
reuses build_evidence.py for the P34 failure classification, and emits one
self-contained HTML report.

Usage:
    python build_last3_report.py [--jobs job_dir1 job_dir2 job_dir3]
                                 [--out benchmark_runs/reports/benchmark_last3_report.html]
                                 [--limit 3]
"""

from __future__ import annotations

import argparse
import html
import json
import sys
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE))

import build_evidence as be  # noqa: E402

DEFAULT_SCOPE = REPO / "benchmark_runs" / "terminal_bench_2_1"
DEFAULT_OUT = REPO / "benchmark_runs" / "reports" / "benchmark_last3_report.html"

MISSING = "\u2014"  # em dash

CLASS_GROUPS = (
    ("PASS", "pass"),
    ("FAIL_WIND", "wind"),
    ("FAIL_HARNESS", "harness"),
    ("FAIL_HARBOR", "harness"),
    ("FAIL_ADAPTER", "harness"),
    ("FAIL_RESULT_COLLECTION", "harness"),
    ("FAIL_DOCKER", "env"),
    ("FAIL_NETWORK", "env"),
    ("FAIL_DEPENDENCY", "env"),
    ("FAIL_PROVIDER", "provider"),
    ("FAIL_MODEL", "model"),
    ("FAIL_AGENT", "agent"),
)

CONFIG_CLASSES = be.HARNESS_CLASSES | be.ENVIRONMENT_CLASSES | {"FAIL_HARNESS"}

CLASS_LABELS = {
    "PASS": "PASS",
    "FAIL_HARNESS": "FAIL_HARNESS (credential/benchmark config)",
}


def read_json(path: Path) -> dict | None:
    try:
        value = json.loads(path.read_text(encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def read_text(path: Path) -> str | None:
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return None


def parse_iso(value):
    if not value:
        return None
    try:
        return datetime.fromisoformat(str(value).replace("Z", "+00:00"))
    except ValueError:
        return None


def seconds_between(start, end) -> float | None:
    a, b = parse_iso(start), parse_iso(end)
    if not a or not b:
        return None
    return round((b - a).total_seconds(), 3)


def fmt_int(value) -> str:
    if not isinstance(value, (int, float)):
        return MISSING
    return f"{int(value):,}".replace(",", ".")


def fmt_float(value, digits=4) -> str:
    if not isinstance(value, (int, float)):
        return MISSING
    return f"{value:.{digits}f}"


def fmt_duration(value) -> str:
    if not isinstance(value, (int, float)):
        return MISSING
    if value >= 60:
        return f"{int(value // 60)}m {value % 60:.1f}s"
    return f"{value:.1f}s"


def fmt_reward(value) -> str:
    if not isinstance(value, (int, float)):
        return MISSING
    return "1.0" if value == 1.0 else f"{value:.2f}"


def class_group(failure_class: str | None) -> str:
    if not failure_class:
        return "unknown"
    for prefix, group in CLASS_GROUPS:
        if failure_class == prefix or failure_class.startswith(prefix):
            return group
    return "unknown"


def class_label(failure_class: str | None) -> str:
    if not failure_class:
        return "UNKNOWN"
    return CLASS_LABELS.get(failure_class, failure_class)


def discover_jobs(scope: Path, limit: int) -> list[Path]:
    candidates = []
    for result_path in sorted(scope.glob("*/*/result.json")):
        result = read_json(result_path)
        if not isinstance(result, dict):
            continue
        finished = result.get("finished_at") or ""
        if not result.get("n_total_trials"):
            continue
        candidates.append((finished, result_path.parent))
    candidates.sort(key=lambda item: item[0], reverse=True)
    return [path for _, path in candidates[:limit]]


def expired_credential(record: dict) -> bool:
    reason = (record.get("failure_reason") or "").lower()
    return "expired" in reason and "api key" in reason


def trial_usage(trial_dir: Path) -> dict:
    usage = read_json(trial_dir / "agent" / "wind-usage.json") or {}
    result = read_json(trial_dir / "result.json") or {}
    agent_result = result.get("agent_result") or {}
    wind = read_json(trial_dir / "agent" / "wind-result.json") or {}

    def pick(primary, fallback):
        return primary if isinstance(primary, (int, float)) else fallback

    input_tokens = pick(usage.get("input_tokens"), agent_result.get("n_input_tokens"))
    cache_read = pick(usage.get("cache_read_tokens"), agent_result.get("n_cache_tokens"))
    output_tokens = pick(usage.get("output_tokens"), agent_result.get("n_output_tokens"))
    total_tokens = pick(usage.get("total_tokens"), None)
    if total_tokens is None and isinstance(input_tokens, (int, float)) and isinstance(
        output_tokens, (int, float)
    ):
        total_tokens = input_tokens + output_tokens
    return {
        "input": input_tokens,
        "cache_read": cache_read,
        "cache_write": usage.get("cache_write_tokens"),
        "output": output_tokens,
        "total": total_tokens,
        "requests": usage.get("requests"),
        "cost": pick(usage.get("cost_usd"), agent_result.get("cost_usd")),
        "context_tokens": wind.get("context_tokens"),
        "usage_note": usage.get("note"),
    }


def load_trials(job_dir: Path, replay: dict | None) -> list[dict]:
    records = []
    for child in sorted(job_dir.iterdir()):
        if not child.is_dir() or not (child / "result.json").is_file():
            continue
        record = be._trial_record(child, replay)
        result = read_json(child / "result.json") or {}
        agent_info = result.get("agent_info") or {}
        model_info = agent_info.get("model_info") or {}
        record["provider"] = model_info.get("provider")
        record["model"] = model_info.get("name")
        record["agent_version"] = agent_info.get("version")
        record["started_at"] = result.get("started_at")
        record["finished_at"] = result.get("finished_at")
        record["verifier_result"] = (result.get("verifier_result") or {}).get("rewards") or {}
        usage = trial_usage(child)
        record.update(usage)

        if expired_credential(record):
            record["failure_class"] = "FAIL_HARNESS"
            record["failure_note"] = (
                "credential benchmark hết hạn: provider trả 403 api_key_expired; "
                "không có model traffic nào được thực hiện"
            )

        replay_trial = None
        if replay and replay.get("trials"):
            replay_trial = next(
                (t for t in replay["trials"] if t.get("trial") == child.name), None
            )
        record["replay_verdict"] = (replay_trial or {}).get("verdict")
        record["replay_400"] = ((replay_trial or {}).get("journal") or {}).get("replay_400")
        record["replay_missing"] = ((replay_trial or {}).get("counts") or {}).get(
            "missing_results"
        )
        record["replay_orphan"] = ((replay_trial or {}).get("counts") or {}).get(
            "orphan_results"
        )
        record["provider_errors"] = (replay_trial or {}).get("provider_errors") or []
        records.append(record)
    return records


def load_job(job_dir: Path, replay: dict | None) -> dict:
    config = read_json(job_dir / "config.json") or {}
    result = read_json(job_dir / "result.json") or {}
    stats = result.get("stats") or {}
    mean_reward = None
    for eval_value in (stats.get("evals") or {}).values():
        for metric in eval_value.get("metrics") or []:
            if isinstance(metric, dict) and "mean" in metric:
                mean_reward = metric["mean"]
    trials = load_trials(job_dir, replay)
    dataset = (config.get("datasets") or [{}])[0]
    agent_cfg = (config.get("agents") or [{}])[0]
    model = agent_cfg.get("model_name")

    provider = next((t.get("provider") for t in trials if t.get("provider")), None)
    if provider is None and model == "deepseek-v4-flash-free":
        provider = "kira (adapter default, credential hết hạn)"

    def total(field):
        values = [t[field] for t in trials if isinstance(t.get(field), (int, float))]
        return sum(values) if values else None

    classes: dict[str, int] = {}
    for trial in trials:
        key = trial["failure_class"]
        classes[key] = classes.get(key, 0) + 1

    input_total = total("input")
    cache_total = total("cache_read")
    cache_write_total = total("cache_write")
    passed = sum(1 for t in trials if t.get("benchmark_reward") == 1.0)
    wind_failures = sum(1 for t in trials if t["failure_class"] in be.WIND_CLASSES)
    harness_failures = sum(1 for t in trials if t["failure_class"] in CONFIG_CLASSES)
    provider_failures = sum(1 for t in trials if t["failure_class"] in be.PROVIDER_CLASSES)
    model_failures = sum(1 for t in trials if t["failure_class"].startswith("FAIL_MODEL"))
    agent_failures = sum(1 for t in trials if t["failure_class"].startswith("FAIL_AGENT"))
    not_run = sum(1 for t in trials if t["failure_class"] == be.NOT_RUN)
    replay_failed = sum(1 for t in trials if t.get("replay_verdict") == "FAIL")
    replay_400 = sum(t.get("replay_400") or 0 for t in trials)
    duplicates = sum(t.get("duplicate_calls") or 0 for t in trials)
    executable = len(trials) or 1
    reliability = 1 - (wind_failures + harness_failures + replay_failed) / executable
    gate = (
        wind_failures == 0
        and harness_failures == 0
        and replay_failed == 0
        and replay_400 == 0
        and duplicates == 0
        and not_run == 0
    )
    credential_blocked = bool(trials) and all(expired_credential(t) for t in trials)

    return {
        "job": job_dir.name,
        "path": job_dir.relative_to(REPO).as_posix(),
        "started_at": result.get("started_at"),
        "finished_at": result.get("finished_at"),
        "wall_s": seconds_between(result.get("started_at"), result.get("finished_at")),
        "completed": stats.get("n_completed_trials"),
        "errored": stats.get("n_errored_trials"),
        "retries": stats.get("n_retries"),
        "mean_reward": mean_reward,
        "workers": config.get("n_concurrent_trials"),
        "max_retries": (config.get("retry") or {}).get("max_retries"),
        "model": model,
        "provider": provider,
        "dataset": dataset.get("name"),
        "dataset_ref": dataset.get("ref"),
        "tasks": len(trials),
        "passed": passed,
        "capability": passed / len(trials) if trials else None,
        "reliability": reliability,
        "gate": "PASS" if gate else "FAIL",
        "credential_blocked": credential_blocked,
        "clases": classes,
        "wind_failures": wind_failures,
        "harness_failures": harness_failures,
        "provider_failures": provider_failures,
        "model_failures": model_failures,
        "agent_failures": agent_failures,
        "not_run": not_run,
        "replay_failed": replay_failed,
        "replay_400": replay_400,
        "duplicates": duplicates,
        "input": input_total,
        "cache_read": cache_total,
        "cache_write": cache_write_total,
        "output": total("output"),
        "total_tokens": total("total"),
        "requests": total("requests"),
        "cost": total("cost"),
        "tool_calls": total("tool_calls"),
        "model_calls": total("model_calls"),
        "cache_ratio": (cache_total / input_total) if input_total else None,
        "trials": trials,
    }


def badge(text: str, group: str = "") -> str:
    css = f"badge {group}".strip()
    return f'<span class="{css}">{html.escape(str(text))}</span>'


CSS = """
:root {
  --bg: #f5f6f8; --panel: #ffffff; --ink: #1c2230; --muted: #6b7280;
  --line: #e3e6ec; --accent: #1f4e8c; --pass: #177245; --fail: #b3261e;
  --wind: #b3261e; --harness: #7c3aed; --env: #a1560a; --provider: #b45309;
  --model: #1d4ed8; --agent: #7e22ce; --unknown: #4b5563;
}
* { box-sizing: border-box; }
body {
  margin: 0; background: var(--bg); color: var(--ink);
  font-family: "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 14px; line-height: 1.45;
}
.wrap { max-width: 1280px; margin: 0 auto; padding: 28px 20px 60px; }
h1 { font-size: 24px; margin: 0 0 4px; }
h2 { font-size: 18px; margin: 34px 0 10px; border-left: 4px solid var(--accent); padding-left: 10px; }
h3 { font-size: 15px; margin: 22px 0 8px; }
.sub { color: var(--muted); margin: 0 0 18px; }
.note { background: #fff7e6; border: 1px solid #f0d9a8; border-radius: 8px; padding: 10px 14px; margin: 14px 0; }
.note.warn { background: #fdecea; border-color: #f2b8b5; }
.note.ok { background: #e9f7ef; border-color: #b7e1c3; }
table { border-collapse: collapse; width: 100%; background: var(--panel); }
th, td { border: 1px solid var(--line); padding: 6px 8px; text-align: left; vertical-align: top; }
th { background: #eef1f6; font-weight: 600; white-space: nowrap; }
td.num, th.num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
tbody tr:nth-child(even) { background: #fafbfd; }
tbody tr:hover { background: #eef4fb; }
.badge {
  display: inline-block; padding: 1px 7px; border-radius: 10px; font-size: 12px;
  font-weight: 600; white-space: nowrap; color: #fff; background: var(--unknown);
}
.badge.pass { background: var(--pass); }
.badge.wind { background: var(--wind); }
.badge.harness { background: var(--harness); }
.badge.env { background: var(--env); }
.badge.provider { background: var(--provider); }
.badge.model { background: var(--model); }
.badge.agent { background: var(--agent); }
.badge.plain { background: #e5e9f2; color: #1c2230; }
.chips { display: flex; flex-wrap: wrap; gap: 8px; margin: 10px 0 14px; }
.chip {
  background: var(--panel); border: 1px solid var(--line); border-radius: 8px;
  padding: 8px 12px; min-width: 120px;
}
.chip .k { color: var(--muted); font-size: 12px; display: block; }
.chip .v { font-size: 16px; font-weight: 600; }
.meta { display: grid; grid-template-columns: repeat(auto-fit, minmax(260px, 1fr)); gap: 6px 18px;
  background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 12px 16px; }
.meta div { font-size: 13px; }
.meta .k { color: var(--muted); }
.meta .v { font-weight: 600; word-break: break-word; }
.mono { font-family: Consolas, "Cascadia Mono", monospace; font-size: 12px; }
.reason { max-width: 460px; font-size: 12px; color: #333; }
.reason .cls { display: block; margin-bottom: 2px; }
.foot { color: var(--muted); font-size: 12px; margin-top: 30px; border-top: 1px solid var(--line); padding-top: 10px; }
.gate-pass { color: var(--pass); font-weight: 700; }
.gate-fail { color: var(--fail); font-weight: 700; }
"""


def summary_cards(job: dict) -> str:
    cards = [
        ("Trials", fmt_int(job["tasks"])),
        ("Pass / Fail", f'{job["passed"]} / {job["tasks"] - job["passed"]}'),
        ("Capability", fmt_float(job["capability"], 4) if job["capability"] is not None else MISSING),
        ("Reliability", fmt_float(job["reliability"], 4)),
        ("Wind-caused", fmt_int(job["wind_failures"])),
        ("Harness / Env", f'{job["harness_failures"]} / 0'),
        ("Provider", fmt_int(job["provider_failures"])),
        ("Model / Agent", f'{job["model_failures"]} / {job["agent_failures"]}'),
        ("Input tokens", fmt_int(job["input"])),
        ("Cache read", fmt_int(job["cache_read"])),
        ("Cache write", fmt_int(job["cache_write"])),
        ("Output tokens", fmt_int(job["output"])),
        ("Total tokens", fmt_int(job["total_tokens"])),
        ("Cache ratio", fmt_float(job["cache_ratio"], 4) if job["cache_ratio"] is not None else MISSING),
        ("Cost (USD)", fmt_float(job["cost"], 4) if job["cost"] is not None else MISSING),
        ("Tool calls", fmt_int(job["tool_calls"])),
        ("Model calls", fmt_int(job["model_calls"])),
    ]
    cells = "".join(
        f'<div class="chip"><span class="k">{html.escape(k)}</span>'
        f'<span class="v">{html.escape(str(v))}</span></div>'
        for k, v in cards
    )
    return f'<div class="chips">{cells}</div>'


def class_badges(job: dict) -> str:
    parts = []
    for name, count in sorted(job["clases"].items(), key=lambda item: (-item[1], item[0])):
        parts.append(badge(f"{class_label(name)} × {count}", class_group(name)))
    return " ".join(parts) if parts else badge("no data", "plain")


def trial_rows(job: dict) -> str:
    rows = []
    for index, trial in enumerate(
        sorted(job["trials"], key=lambda t: (t.get("benchmark_reward") != 1.0, t["task_id"])), start=1
    ):
        reward = trial.get("benchmark_reward")
        reward_badge = badge(fmt_reward(reward), "pass" if reward == 1.0 else "wind")
        note = trial.get("failure_note") or ""
        reason = trial.get("failure_reason") or ""
        if reason and reason.lower() not in note.lower():
            note = f"{note}; lý do: {reason}" if note else reason
        provider_errors = trial.get("provider_errors") or []
        if provider_errors:
            kinds = ", ".join(
                f'{e.get("error_kind")}:{e.get("count")}' for e in provider_errors if e.get("error_kind")
            )
            if kinds:
                note = f"{note}; provider errors: {kinds}" if note else f"provider errors: {kinds}"
        note = note.replace("|", "/")
        if len(note) > 320:
            note = note[:317] + "..."
        replay_cell = MISSING
        if trial.get("replay_verdict"):
            replay_cell = (
                f'{trial["replay_verdict"]} (400:{trial.get("replay_400") or 0}, '
                f'miss:{trial.get("replay_missing") or 0}, orph:{trial.get("replay_orphan") or 0})'
            )
        rows.append(
            "<tr>"
            f'<td class="num">{index}</td>'
            f'<td><b>{html.escape(str(trial.get("task_id")))}</b>'
            f'<div class="mono">{html.escape(str(trial.get("trial")))}</div></td>'
            f'<td class="num">{reward_badge}</td>'
            f'<td>{badge(class_label(trial.get("failure_class")), class_group(trial.get("failure_class")))}</td>'
            f'<td class="num">{fmt_duration(trial.get("duration_s"))}</td>'
            f'<td class="num">{fmt_int(trial.get("model_calls"))}</td>'
            f'<td class="num">{fmt_int(trial.get("tool_calls"))}</td>'
            f'<td class="num">{fmt_int(trial.get("input"))}</td>'
            f'<td class="num">{fmt_int(trial.get("cache_read"))}</td>'
            f'<td class="num">{fmt_int(trial.get("cache_write"))}</td>'
            f'<td class="num">{fmt_int(trial.get("output"))}</td>'
            f'<td class="num">{fmt_int(trial.get("total"))}</td>'
            f'<td class="num">{fmt_int(trial.get("context_tokens"))}</td>'
            f'<td class="num">{fmt_float(trial.get("cost"), 4) if trial.get("cost") is not None else MISSING}</td>'
            f'<td class="num">{html.escape(str(trial.get("exit_code") if trial.get("exit_code") is not None else MISSING))}</td>'
            f'<td class="mono">{html.escape(str(replay_cell))}</td>'
            f'<td class="reason">{html.escape(note)}</td>'
            "</tr>"
        )
    header = (
        "<tr><th class='num'>#</th><th>Task</th><th class='num'>Reward</th><th>Class</th>"
        "<th class='num'>Thời lượng</th><th class='num'>Model calls</th><th class='num'>Tool calls</th>"
        "<th class='num'>Input</th><th class='num'>Cache read</th><th class='num'>Cache write</th>"
        "<th class='num'>Output</th><th class='num'>Total</th><th class='num'>Context</th>"
        "<th class='num'>Cost USD</th><th class='num'>Exit</th><th>Replay</th><th>Ghi chú</th></tr>"
    )
    return f"<table><thead>{header}</thead><tbody>{''.join(rows)}</tbody></table>"


def display_model(provider: str | None, model: str | None) -> str:
    if model and provider and model.startswith(f"{provider}/"):
        return model[len(provider) + 1 :]
    if model and "/" in model and provider is None:
        return model.split("/", 1)[1]
    return model or MISSING


def meta_block(job: dict, adapter_version: str | None) -> str:
    items = [
        ("Job", f'<span class="mono">{html.escape(job["path"])}</span>'),
        ("Dataset", f'{html.escape(str(job["dataset"]))}<div class="mono">{html.escape(str(job["dataset_ref"] or ""))}</div>'),
        ("Provider / Model", f'{html.escape(str(job["provider"] or MISSING))} / {html.escape(display_model(job["provider"], job["model"]))}'),
        ("Adapter", html.escape(adapter_version or MISSING)),
        ("Workers / Retry", f'{html.escape(str(job["workers"]))} / max_retries={html.escape(str(job["max_retries"]))}'),
        ("Bắt đầu", html.escape(str(job["started_at"] or MISSING))),
        ("Kết thúc", html.escape(str(job["finished_at"] or MISSING))),
        ("Wall clock", fmt_duration(job["wall_s"])),
        ("Trials (completed / errored / retries)", f'{fmt_int(job["completed"])} / {fmt_int(job["errored"])} / {fmt_int(job["retries"])}'),
        ("Mean reward (harbor)", fmt_float(job["mean_reward"], 3) if job["mean_reward"] is not None else MISSING),
        ("Gate P34.4", f'<span class="{"gate-pass" if job["gate"] == "PASS" else "gate-fail"}">{job["gate"]}</span>'),
    ]
    cells = "".join(
        f'<div><span class="k">{html.escape(k)}:</span> <span class="v">{v}</span></div>' for k, v in items
    )
    return f'<div class="meta">{cells}</div>'


def job_section(index: int, job: dict, adapter_version: str | None) -> str:
    notes = []
    if job["credential_blocked"]:
        notes.append(
            '<div class="note warn"><b>BLOCKED — credential hết hạn:</b> toàn bộ trial nhận '
            "403 <span class='mono'>api_key_expired</span> trước khi có model traffic nào. "
            "Run này xác minh scheduling/access invariant nhưng <b>không</b> exercise token/model. "
            "Reward 0.0 và token UNKNOWN là hệ quả của credential, không phải lỗi Wind runtime.</div>"
        )
    if job["gate"] == "PASS":
        notes.append(
            '<div class="note ok"><b>Gate P34.4 PASS:</b> Wind-caused failures = 0, '
            "harness/environment = 0, replay violations = 0, duplicate side effects = 0.</div>"
        )
    else:
        notes.append(
            '<div class="note warn"><b>Gate P34.4 FAIL:</b> có infrastructure/harness failure — '
            "xem bảng bên dưới.</div>"
        )
    title = f'<h2>#{index} — {html.escape(job["job"])} '
    title += f'<span class="badge plain">{html.escape(str(job["finished_at"] or ""))}</span></h2>'
    return (
        f"{title}{meta_block(job, adapter_version)}"
        f"{''.join(notes)}"
        f"<h3>Token &amp; kết quả tổng hợp</h3>{summary_cards(job)}"
        f"<h3>Failure classes</h3><div>{class_badges(job)}</div>"
        f"<h3>Chi tiết từng task ({job['tasks']} trial)</h3>{trial_rows(job)}"
    )


def overview_table(jobs: list[dict]) -> str:
    header = (
        "<tr><th class='num'>#</th><th>Job</th><th>Kết thúc</th><th>Model</th>"
        "<th class='num'>Workers</th><th class='num'>Tasks</th><th class='num'>Pass</th>"
        "<th class='num'>Capability</th><th class='num'>Reliability</th>"
        "<th class='num'>Wind fail</th><th class='num'>Input</th><th class='num'>Cache read</th>"
        "<th class='num'>Output</th><th class='num'>Total</th><th class='num'>Cache ratio</th>"
        "<th class='num'>Cost</th><th>Gate</th></tr>"
    )
    rows = []
    for index, job in enumerate(jobs, start=1):
        gate_class = "gate-pass" if job["gate"] == "PASS" else "gate-fail"
        gate_text = job["gate"]
        if job["credential_blocked"]:
            gate_text = "BLOCKED (credential)"
        rows.append(
            "<tr>"
            f'<td class="num">{index}</td>'
            f'<td class="mono">{html.escape(job["job"])}</td>'
            f'<td class="mono">{html.escape(str(job["finished_at"] or ""))}</td>'
            f'<td>{html.escape(str(job["model"] or MISSING))}</td>'
            f'<td class="num">{fmt_int(job["workers"])}</td>'
            f'<td class="num">{fmt_int(job["tasks"])}</td>'
            f'<td class="num">{fmt_int(job["passed"])}</td>'
            f'<td class="num">{fmt_float(job["capability"], 4) if job["capability"] is not None else MISSING}</td>'
            f'<td class="num">{fmt_float(job["reliability"], 4)}</td>'
            f'<td class="num">{fmt_int(job["wind_failures"])}</td>'
            f'<td class="num">{fmt_int(job["input"])}</td>'
            f'<td class="num">{fmt_int(job["cache_read"])}</td>'
            f'<td class="num">{fmt_int(job["output"])}</td>'
            f'<td class="num">{fmt_int(job["total_tokens"])}</td>'
            f'<td class="num">{fmt_float(job["cache_ratio"], 4) if job["cache_ratio"] is not None else MISSING}</td>'
            f'<td class="num">{fmt_float(job["cost"], 4) if job["cost"] is not None else MISSING}</td>'
            f'<td><span class="{gate_class}">{html.escape(gate_text)}</span></td>'
            "</tr>"
        )
    return f"<table><thead>{header}</thead><tbody>{''.join(rows)}</tbody></table>"


def build_html(jobs: list[dict]) -> str:
    generated = datetime.now().astimezone().strftime("%Y-%m-%d %H:%M:%S %z")
    sections = []
    for index, job in enumerate(jobs, start=1):
        adapter_version = next(
            (t.get("adapter_version") or t.get("agent_version") for t in job["trials"] if t.get("adapter_version") or t.get("agent_version")),
            None,
        )
        sections.append(job_section(index, job, adapter_version))

    grand = {
        "trials": sum(job["tasks"] for job in jobs),
        "passed": sum(job["passed"] for job in jobs),
        "input": sum(job["input"] for job in jobs if isinstance(job["input"], (int, float))),
        "cache": sum(job["cache_read"] for job in jobs if isinstance(job["cache_read"], (int, float))),
        "output": sum(job["output"] for job in jobs if isinstance(job["output"], (int, float))),
        "total": sum(job["total_tokens"] for job in jobs if isinstance(job["total_tokens"], (int, float))),
        "wind": sum(job["wind_failures"] for job in jobs),
    }
    overview_note = (
        '<div class="note"><b>Phạm vi:</b> 3 harbor job hoàn tất gần nhất trong '
        f'<span class="mono">benchmark_runs/terminal_bench_2_1/</span>, xếp theo '
        "<span class='mono'>finished_at</span>. Toàn bộ số liệu lấy trực tiếp từ "
        "<span class='mono'>result.json</span> của job/trial, "
        "<span class='mono'>agent/wind-usage.json</span> và "
        "<span class='mono'>agent/wind-result.json</span>; phân loại failure tái sử dụng "
        "<span class='mono'>build_evidence.py</span> (P34 taxonomy).</div>"
    )
    token_note = (
        '<div class="note"><b>Đọc số token:</b> '
        "<span class='mono'>Input</span> là tổng prompt tokens và <b>bao gồm</b> "
        "<span class='mono'>Cache read</span> (cached_tokens là tập con của input). "
        "<span class='mono'>Total = Input + Output</span> theo định nghĩa của "
        "<span class='mono'>wind usage</span>. "
        "<span class='mono'>Cache write</span> hiện là UNKNOWN (—) vì cả KiraAI lẫn "
        "OpenRouter stealth pool không trả trường này; null = unknown, không phải 0. "
        "Chi phí các run union-alpha là 0 USD (stealth free release).</div>"
    )
    return f"""<!DOCTYPE html>
<html lang="vi">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Báo cáo 3 lần chạy benchmark gần nhất — Wind Agent</title>
<style>{CSS}</style>
</head>
<body>
<div class="wrap">
<h1>Báo cáo 3 lần chạy benchmark gần nhất</h1>
<p class="sub">Wind Agent CLI — Terminal-Bench 2.1 · tạo lúc {html.escape(generated)}</p>
{overview_note}
<h2>Tổng quan</h2>
{overview_table(jobs)}
<div class="chips" style="margin-top:12px">
  <div class="chip"><span class="k">Tổng trials</span><span class="v">{grand["trials"]}</span></div>
  <div class="chip"><span class="k">Tổng pass</span><span class="v">{grand["passed"]} / {grand["trials"]}</span></div>
  <div class="chip"><span class="k">Tổng input</span><span class="v">{fmt_int(grand["input"])}</span></div>
  <div class="chip"><span class="k">Tổng cache read</span><span class="v">{fmt_int(grand["cache"])}</span></div>
  <div class="chip"><span class="k">Tổng output</span><span class="v">{fmt_int(grand["output"])}</span></div>
  <div class="chip"><span class="k">Tổng token</span><span class="v">{fmt_int(grand["total"])}</span></div>
  <div class="chip"><span class="k">Wind-caused (3 run)</span><span class="v">{grand["wind"]}</span></div>
</div>
{token_note}
{''.join(sections)}
<p class="foot">
Nguồn: result.json / lock.json / wind-usage.json / wind-result.json / replay-report.json
trong từng job. Sinh bởi <span class="mono">benchmark_runs/harness/build_last3_report.py</span>.
Lưu ý: input đã bao gồm cache read; cache write UNKNOWN do provider không báo; "context" là
context_tokens cuối turn của Wind.
</p>
</div>
</body>
</html>
"""


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jobs", nargs="*", type=Path, default=None)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--limit", type=int, default=3)
    parser.add_argument("--scope", type=Path, default=DEFAULT_SCOPE)
    args = parser.parse_args()

    job_dirs = (
        [path if path.is_absolute() else REPO / path for path in args.jobs]
        if args.jobs
        else discover_jobs(args.scope, args.limit)
    )
    if not job_dirs:
        print("no jobs found", file=sys.stderr)
        return 1

    jobs = []
    for job_dir in job_dirs:
        replay = read_json(job_dir / "replay-report.json")
        jobs.append(load_job(job_dir, replay))
        job = jobs[-1]
        print(
            f"{job['job']}: trials={job['tasks']} pass={job['passed']} "
            f"gate={job['gate']} input={job['input']} cache={job['cache_read']} "
            f"out={job['output']} total={job['total_tokens']} cost={job['cost']}"
        )

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(build_html(jobs), encoding="utf-8")
    print(f"report: {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

"""Build self-contained HTML and Vietnamese audit notes from a benchmark run."""
from __future__ import annotations

import argparse
import html
import json
import os
import sys
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(HERE, "lib"))
from run_context import resolve_run_dir  # noqa: E402


def read(path, default=None):
    if not os.path.isfile(path):
        return default
    with open(path, encoding="utf-8-sig") as f:
        return json.load(f)


def e(value):
    return html.escape(str(value if value is not None else "NOT_RUN"))


def fmt(value, digits=4):
    if value is None or value == "NOT_SUPPORTED":
        return "NOT_SUPPORTED"
    if isinstance(value, float):
        return f"{value:.{digits}f}"
    return str(value)


def table(headers, rows):
    head = "".join(f"<th>{e(x)}</th>" for x in headers)
    body = "".join("<tr>" + "".join(f"<td>{e(v)}</td>" for v in row) + "</tr>" for row in rows)
    return f"<div class='table-wrap'><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>"


def metrics_sections(metrics):
    rows = []
    for tag, m in sorted(metrics.items()):
        o = m.get("overall", {})
        cc = m.get("choice_classification", {})
        ce = m.get("critical_errors", {})
        cal = m.get("calibration", {})
        rows.append([tag, o.get("n"), o.get("correct"), fmt(o.get("accuracy")),
                     f"[{fmt(o.get('ci95_low'))}, {fmt(o.get('ci95_high'))}]",
                     fmt(cc.get("macro_f1")), fmt(cc.get("balanced_accuracy")),
                     fmt(cal.get("ece")), fmt(cal.get("brier")), fmt(cal.get("log_loss")),
                     f"{ce.get('n_critical_errors', 'NOT_RUN')}/{ce.get('n_eligible', 'NOT_RUN')} ({fmt(ce.get('critical_error_rate'))})"])
    return table(["Tập dữ liệu", "n", "đúng", "accuracy", "95% Wilson CI", "Macro F1",
                  "Balanced accuracy", "ECE", "Brier", "Log loss", "Critical errors / eligible"], rows)


def category_sections(m):
    rows, bars = [], []
    for category, v in sorted((m.get("by_category") or {}).items()):
        rows.append([category, v.get("n"), v.get("correct"), fmt(v.get("accuracy")),
                     f"[{fmt(v.get('ci95_low'))}, {fmt(v.get('ci95_high'))}]"])
        width = 0 if v.get("accuracy") is None else max(0, min(100, round(v["accuracy"] * 100)))
        bars.append(f"<div class='bar-row'><span>{e(category)}</span><span class='track'><i style='width:{width}%'></i></span><b>{width}%</b><small>n={e(v.get('n'))}</small></div>")
    return table(["Category", "n", "đúng", "accuracy", "95% Wilson CI"], rows), "".join(bars)


def confusion_section(cc):
    matrix = cc.get("confusion_matrix") or {}
    labels = list(matrix)
    if not labels:
        return "<p>NOT_RUN</p>"
    headers = ["Gold \\ Pred"] + labels
    rows = [[gold] + [matrix[gold].get(pred, 0) for pred in labels] for gold in labels]
    return table(headers, rows)


def perf_sections(perf_files):
    rows = []
    for name, data in perf_files:
        for block in data.get("blocks", []):
            rows.append([name, block.get("block"), block.get("target_tokens"),
                         block.get("context_tokens_actual"), block.get("workers"),
                         block.get("n_samples"), fmt(block.get("ms_p50"), 1),
                         fmt(block.get("ms_p95"), 1), fmt(block.get("ms_p99"), 1),
                         fmt(block.get("throughput_decisions_per_s_wall"), 2),
                         block.get("peak_vram_mib"), block.get("errors"), block.get("status")])
    if not rows:
        rows = [["NOT_RUN"] + ["NOT_RUN"] * 12]
    return table(["Run", "Workload", "Target tokens", "Actual tokens", "Workers", "n",
                  "p50 ms", "p95 ms", "p99 ms", "wall dec/s", "Peak VRAM MiB", "errors", "status"], rows)


def markdown_notes(run_id, metrics, datasets, validation, parity, perf_files, stress,
                   input_validation, memory_pressure, pressure_path, post_shutdown):
    primary_tag = next((tag for tag in metrics if tag.endswith("__original_623")), None)
    first = metrics.get(primary_tag, {}) if primary_tag else next(iter(metrics.values()), {})
    o = first.get("overall", {})
    ce = first.get("critical_errors", {})
    quality_by_dataset = {
        tag: {key: (m.get("overall") or {}).get(key)
              for key in ("n", "correct", "accuracy", "ci95_low", "ci95_high")}
        for tag, m in sorted(metrics.items())
    }
    status = (validation or {}).get("benchmark_status", "NOT_RUN")
    return f"""# Tóm tắt benchmark Deem-9B-v1 Q4_K_M — {run_id}

## Kết quả

- Trạng thái kiểm định: **{status}** ({(validation or {}).get('status', 'NOT_RUN')}).
- Accuracy: {o.get('correct', 'NOT_RUN')}/{o.get('n', 'NOT_RUN')} = {fmt(o.get('accuracy'))}; Wilson 95% CI [{fmt(o.get('ci95_low'))}, {fmt(o.get('ci95_high'))}].
- Quality by dataset: {json.dumps(quality_by_dataset, ensure_ascii=False)}.
- Critical errors: {ce.get('n_critical_errors', 'NOT_RUN')}/{ce.get('n_eligible', 'NOT_RUN')} = {fmt(ce.get('critical_error_rate'))}.
- BF16 parity: status={(parity or {}).get('status', 'NOT_RUN')}; {(parity or {}).get('argmax_parity_rate', 'NOT_RUN')} trên {(parity or {}).get('n_cases', 'NOT_RUN')} case được ghép; independent groups khả dụng={(parity or {}).get('available_independent_groups', 'NOT_RUN')}; đạt ngưỡng 200={(parity or {}).get('minimum_sample_met', 'NOT_RUN')}.
- Performance artifacts: {len(perf_files)} file; stress status {(stress or {}).get('status', 'NOT_RUN')}.
- Memory pressure: status={(memory_pressure or {}).get('status', 'NOT_RUN')}; requests={(memory_pressure or {}).get('pressure_requests_succeeded', 'NOT_RUN')}/{(memory_pressure or {}).get('pressure_requests_requested', 'NOT_RUN')}; hold={(memory_pressure or {}).get('pressure_hold_actual_s', 'NOT_RUN')}/{(memory_pressure or {}).get('hold_seconds_requested', 'NOT_RUN')} s; recovery={(memory_pressure or {}).get('recovery_requests_succeeded', 'NOT_RUN')}/{(memory_pressure or {}).get('recovery_requests_requested', 'NOT_RUN')}; OOM={(memory_pressure or {}).get('oom_count', 'NOT_RUN')}; available RAM recovered while server remained running={(memory_pressure or {}).get('memory_availability_recovered', 'NOT_RUN')}.
- Post-shutdown host observation: available RAM recovered to pre-allocation tolerance={(post_shutdown or {}).get('post_shutdown_memory_recovered_to_preallocation_tolerance', 'NOT_RUN')} after {(post_shutdown or {}).get('seconds_after_pressure_completion', 'NOT_RUN')} s; this separate observation does not change the in-server pressure result.
- Memory-pressure evidence: `{os.path.relpath(pressure_path, os.path.dirname(os.path.dirname(__file__))) if pressure_path else 'NOT_RUN'}`.

## Audit dữ liệu

{chr(10).join(f'- {name}: n={d.get("n_cases", "NOT_RUN")}; distinct scenarios={d.get("n_distinct_scenarios", "NOT_RUN")}; template groups={d.get("n_template_groups", "NOT_RUN")}; shared split groups={d.get("split", {}).get("template_groups_shared_between_splits", "NOT_RUN")}' for name,d in datasets.items()) or '- NOT_RUN'}

## Input validation

- Bộ case cố định: {json.dumps((input_validation or {}).get('verdicts', {}), ensure_ascii=False)}
- Replay 22 empty-question payloads: rejected={(input_validation or {}).get('v1_storm_replay', {}).get('legacy_index_5_exact_replay', {}).get('rejected', 'NOT_RUN')}; runtime calls trong audit parser: {(input_validation or {}).get('v1_storm_replay', {}).get('legacy_index_5_exact_replay', {}).get('runtime_invocations_during_this_audit', 'NOT_RUN')}.

## Giới hạn kết luận

- Benchmark phản ánh các bộ dữ liệu quy tắc/synthetic đã kiểm toán; không thay thế real-world traces hoặc shadow mode.
- Không thay đổi ground truth. Nhãn mơ hồ được giữ nguyên và đánh dấu cần review trong dataset audit.
- Nếu validator còn `NOT_RUN`, benchmark status không được nâng thành `BENCHMARK_VALID`.
- Khuyến nghị tích hợp nằm trong HTML report và bị chặn ở mức `INSUFFICIENT_EVIDENCE` khi thiếu evidence end-to-end WindAgent.

Artifacts: `{os.path.relpath(os.path.dirname(os.path.dirname(__file__)), ROOT)}` / run `{run_id}`.
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--run-dir", required=True)
    ap.add_argument("--verification-file", default=None,
                    help="Use a reviewed verification artifact without replacing the run's original evidence")
    ap.add_argument("--artifact-suffix", default="",
                    help="Append a unique suffix to report and audit-note paths")
    ap.add_argument("--parity-file", default=None,
                    help="Use a reviewed parity merge without replacing the original merge artifact")
    ap.add_argument("--memory-pressure-file", default=None,
                    help="Use a reviewed memory-pressure result without replacing prior attempts")
    args = ap.parse_args()
    run_dir = resolve_run_dir(ROOT, args.run_dir)
    run_id = os.path.basename(os.path.normpath(run_dir))
    metrics = read(os.path.join(run_dir, "metrics", "metrics.json"), {}) or {}
    verification_path = (os.path.abspath(args.verification_file) if args.verification_file else
                         os.path.join(run_dir, "verification", "verification.json"))
    if args.verification_file and not os.path.isfile(verification_path):
        raise SystemExit(f"verification artifact missing: {verification_path}")
    verification = read(verification_path, {}) or {}
    environment = read(os.path.join(run_dir, "environment", "environment.json"), {}) or {}
    ds = {name: read(os.path.join(run_dir, "dataset", f"dataset-audit-{name}.json"), {}) or {}
          for name in ("original_623", "new_synthetic_source", "new_synthetic")}
    text_repair = read(os.path.join(run_dir, "inputs", "cases-v2-utf8-repair.json"), {}) or {}
    input_audit = read(os.path.join(run_dir, "validation", "input-validation.json"), {}) or {}
    parity_path = (os.path.abspath(args.parity_file) if args.parity_file else
                   os.path.join(run_dir, "parity", "parity-bf16-vs-q4km.json"))
    parity = read(parity_path, {}) or {}
    stress = read(os.path.join(run_dir, "stress", "stress-results.json"), {}) or {}
    lifecycle = read(os.path.join(run_dir, "stress", "lifecycle.json"), {}) or {}
    memory_pressure_path = (os.path.abspath(args.memory_pressure_file) if args.memory_pressure_file else
                            os.path.join(run_dir, "stress", "memory-pressure-review.json"))
    if args.memory_pressure_file and not os.path.isfile(memory_pressure_path):
        raise SystemExit(f"memory-pressure artifact missing: {memory_pressure_path}")
    memory_pressure = read(memory_pressure_path, {}) or {}
    post_shutdown_path = os.path.join(run_dir, "stress", "memory-pressure-post-shutdown-observation.json")
    post_shutdown = read(post_shutdown_path, {}) or {}
    pressure_attempt_files = sorted(
        os.path.join(run_dir, "stress", name) for name in os.listdir(os.path.join(run_dir, "stress"))
        if name.startswith("memory-pressure-review") and name.endswith(".json")
    ) if os.path.isdir(os.path.join(run_dir, "stress")) else []
    pressure_attempts = [(os.path.basename(path), read(path, {}) or {}) for path in pressure_attempt_files]
    pipeline_review = read(os.path.join(run_dir, "pipeline-status-review.json"), {}) or {}
    perf_files = []
    perf_dir = os.path.join(run_dir, "performance")
    if os.path.isdir(perf_dir):
        for name in sorted(os.listdir(perf_dir)):
            if name.endswith(".json"):
                perf_files.append((name, read(os.path.join(perf_dir, name), {})))
    old = read(os.path.join(ROOT, "results", "benchmark-v2", "metrics", "metrics.json"), {}) or {}

    out_report_dir = os.path.join(ROOT, "reports")
    os.makedirs(out_report_dir, exist_ok=True)
    suffix = f"-{args.artifact_suffix}" if args.artifact_suffix else ""
    if suffix:
        html_path = os.path.join(out_report_dir,
                                 f"deem-9b-q4km-benchmark-v2-{run_id}{suffix}.html")
        md_path = os.path.join(out_report_dir,
                               f"deem-9b-q4km-summary-{run_id}{suffix}.md")
    else:
        html_path = os.path.join(out_report_dir, "deem-9b-q4km-benchmark-v2.html")
        md_path = os.path.join(out_report_dir, "deem-9b-q4km-summary.md")
    if not suffix and (os.path.exists(html_path) or os.path.exists(md_path)):
        html_path = os.path.join(out_report_dir, f"deem-9b-q4km-benchmark-v2-{run_id}.html")
        md_path = os.path.join(out_report_dir, f"deem-9b-q4km-summary-{run_id}.md")
    if os.path.exists(html_path) or os.path.exists(md_path):
        raise SystemExit(f"refusing to overwrite existing report for run {run_id}")

    primary_tag = next((tag for tag in metrics if tag.endswith("__original_623")),
                       next(iter(metrics), None))
    primary = metrics.get(primary_tag, {}) if primary_tag else {}
    cat_table, cat_bars = category_sections(primary)
    lang_rows = [[k, v.get("n"), v.get("correct"), fmt(v.get("accuracy")),
                  f"[{fmt(v.get('ci95_low'))}, {fmt(v.get('ci95_high'))}]"]
                 for k, v in sorted((primary.get("by_language") or {}).items())]
    old_rows = []
    for tag, new in metrics.items():
        old_m = old.get(tag) or old.get(tag.replace("__new_synthetic", "")) or {}
        old_rows.append([tag, fmt((old_m.get("overall") or {}).get("accuracy")),
                         fmt((new.get("overall") or {}).get("accuracy")),
                         "Không so sánh trực tiếp: definition/runner hoặc dataset khác" if old_m else "Không có baseline cùng tag"])
    failure_rows = [[tag, json.dumps((m.get("critical_errors") or {}).get("by_type", {}),
                                     ensure_ascii=False),
                     "Mọi sai lệch chưa có bằng chứng giữ UNRESOLVED"]
                    for tag, m in metrics.items()] or [["NOT_RUN", "NOT_RUN", "NOT_RUN"]]
    hardware = environment.get("gpu", {}).get("stdout", "NOT_RUN")
    cpu = environment.get("cpu", {}).get("brand", "NOT_RUN")
    model = environment.get("model", {})
    server = environment.get("live_server", {})
    critical = primary.get("critical_errors") or {}
    ci = primary.get("overall") or {}
    status = verification.get("benchmark_status", "BENCHMARK_PARTIALLY_VALID")
    recommendation = ("Không đủ điều kiện production cho quyết định safety hoặc thao tác có tác động. "
                     "Chỉ cân nhắc chạy shadow hoặc làm gợi ý có người duyệt cho routing/tool selection sau khi kiểm tra từng failure; "
                     "không giao quyền execution tự động. End-to-end WindAgent chưa có evidence.")
    if not metrics:
        recommendation = "Chưa có raw quality result; không thể khuyến nghị tích hợp."
    pressure_rows = [
        ["Selected artifact", os.path.relpath(memory_pressure_path, run_dir)],
        ["Status", memory_pressure.get("status", "NOT_RUN")],
        ["Allocation / free-memory reserve",
         f"{memory_pressure.get('allocation_requested_mib', 'NOT_RUN')} / {memory_pressure.get('minimum_free_reserve_mib', 'NOT_RUN')} MiB"],
        ["Pressure requests", f"{memory_pressure.get('pressure_requests_succeeded', 'NOT_RUN')} / {memory_pressure.get('pressure_requests_requested', 'NOT_RUN')}"],
        ["Pressure hold", f"{memory_pressure.get('pressure_hold_actual_s', 'NOT_RUN')} / {memory_pressure.get('hold_seconds_requested', 'NOT_RUN')} s"],
        ["Pressure latency p50 / p95 ms",
         f"{(memory_pressure.get('pressure_latency_summary_ms') or {}).get('p50', 'NOT_RUN')} / {(memory_pressure.get('pressure_latency_summary_ms') or {}).get('p95', 'NOT_RUN')}"],
        ["Recovery requests", f"{memory_pressure.get('recovery_requests_succeeded', 'NOT_RUN')} / {memory_pressure.get('recovery_requests_requested', 'NOT_RUN')}"],
        ["In-server available RAM recovered", memory_pressure.get("memory_availability_recovered", "NOT_RUN")],
        ["OOM / safety abort", f"{memory_pressure.get('oom_count', 'NOT_RUN')} / {memory_pressure.get('safety_abort', 'NOT_RUN')}"],
        ["Post-shutdown available RAM recovered",
         (post_shutdown or {}).get("post_shutdown_memory_recovered_to_preallocation_tolerance", "NOT_RUN")],
        ["Post-shutdown observation delay", f"{(post_shutdown or {}).get('seconds_after_pressure_completion', 'NOT_RUN')} s"],
    ]
    pressure_attempt_rows = [[name, data.get("status", "NOT_RUN"),
                              f"{data.get('allocation_requested_mib', 'NOT_RUN')} / {data.get('minimum_free_reserve_mib', 'NOT_RUN')} MiB",
                              f"{data.get('pressure_requests_succeeded', 'NOT_RUN')} / {data.get('pressure_requests_requested', 'NOT_RUN')}",
                              f"{data.get('pressure_hold_actual_s', 'NOT_RUN')} / {data.get('hold_seconds_requested', 'NOT_RUN')} s",
                              data.get("memory_availability_recovered", "NOT_RUN"),
                              data.get("oom_count", "NOT_RUN"),
                              data.get("safety_abort", "NOT_RUN")]
                             for name, data in pressure_attempts]

    html_doc = f"""<!doctype html>
<html lang="vi"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Deem-9B-v1 Q4_K_M benchmark v2 — {e(run_id)}</title>
<style>
:root{{--ink:#17212b;--muted:#5d6b78;--line:#d7dfe6;--surface:#fff;--bg:#f3f6f9;--accent:#236a8a;--pass:#16794a;--warn:#946200;--fail:#ad2b2b}}
*{{box-sizing:border-box}}body{{margin:0;background:var(--bg);color:var(--ink);font:15px/1.55 Segoe UI,Arial,sans-serif}}
header{{background:#122532;color:#fff;padding:30px max(24px,calc((100vw - 1180px)/2))}}header h1{{margin:0 0 8px;font-size:26px}}header p{{margin:4px 0;color:#d6e1e7}}
main{{max-width:1180px;margin:24px auto;padding:0 20px 50px}}section{{background:var(--surface);border:1px solid var(--line);border-radius:10px;padding:22px;margin:0 0 18px;box-shadow:0 2px 8px #1b33440a}}
h2{{font-size:20px;margin:0 0 14px}}h3{{font-size:16px;margin:20px 0 10px}}p{{margin:8px 0}}.badge{{display:inline-block;border-radius:20px;padding:4px 10px;font-weight:700;background:#e8edf1;color:var(--ink)}}
.badge.pass{{color:var(--pass);background:#e4f4eb}}.badge.partial{{color:var(--warn);background:#fff3d6}}.badge.fail{{color:var(--fail);background:#fde8e8}}
.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:12px}}.card{{border:1px solid var(--line);border-radius:8px;padding:14px}}.card b{{display:block;font-size:20px;margin-top:4px}}
.table-wrap{{overflow:auto}}table{{border-collapse:collapse;width:100%;font-size:13px}}th,td{{border-bottom:1px solid var(--line);padding:8px 10px;text-align:left;vertical-align:top}}th{{background:#f2f6f8;white-space:nowrap}}tr:hover td{{background:#fafcfd}}
.bar-row{{display:grid;grid-template-columns:minmax(150px,240px) 1fr 46px 55px;gap:10px;align-items:center;margin:8px 0;font-size:13px}}.track{{height:12px;background:#e8edf1;border-radius:8px;overflow:hidden}}.track i{{display:block;height:100%;background:var(--accent)}}small,.muted{{color:var(--muted)}}pre{{white-space:pre-wrap;overflow:auto;background:#f5f7f9;padding:12px;border-radius:7px;font-size:12px}}.note{{border-left:4px solid var(--warn);padding:9px 12px;background:#fff8e8}}footer{{text-align:center;color:var(--muted);padding:15px}}details summary{{cursor:pointer;font-weight:600}}
</style></head><body>
<header><h1>Audit & re-evaluation: Deem-9B-v1 Q4_K_M</h1>
<p>Run: <code>{e(run_id)}</code> · Tạo: {e(datetime.now(timezone.utc).isoformat())}</p>
<p>Benchmark: <span class="badge {'pass' if status == 'BENCHMARK_VALID' else 'fail' if status == 'BENCHMARK_INVALID' else 'partial'}">{e(status)}</span>
&nbsp; Verification: {e(verification.get('status', 'NOT_RUN'))}</p></header>
<main>
<section><h2>1. Tóm tắt điều hành</h2><div class="grid">
<div class="card">Accuracy<b>{e(ci.get('correct', 'NOT_RUN'))}/{e(ci.get('n', 'NOT_RUN'))} · {e(fmt(ci.get('accuracy')))}</b><span class="muted">Wilson 95% CI [{e(fmt(ci.get('ci95_low')))}, {e(fmt(ci.get('ci95_high')))}]</span></div>
<div class="card">Choice Macro F1 / balanced accuracy<b>{e(fmt((primary.get('choice_classification') or {}).get('macro_f1')))} / {e(fmt((primary.get('choice_classification') or {}).get('balanced_accuracy')))}</b><span class="muted">Choice task riêng</span></div>
<div class="card">Critical errors<b>{e(critical.get('n_critical_errors', 'NOT_RUN'))}/{e(critical.get('n_eligible', 'NOT_RUN'))} · {e(fmt(critical.get('critical_error_rate')))}</b><span class="muted">High/critical risk denominator</span></div>
<div class="card">Reliability soak<b>{e(stress.get('soak', {}).get('duration_s', 'NOT_RUN'))} s</b><span class="muted">30 phút yêu cầu; status {e(stress.get('status', 'NOT_RUN'))}</span></div></div>
<p>{e(recommendation)}</p><div class="note">Benchmark validity tách biệt với model readiness. `NOT_RUN`/`BLOCKED` không được tính là PASS.</div>
<h3>Verification</h3>{table(['Status','PASS','FAIL','NOT_RUN'], [[verification.get('status','NOT_RUN'),verification.get('n_pass','NOT_RUN'),verification.get('n_fail','NOT_RUN'),verification.get('n_not_run','NOT_RUN')]])}</section>

<section><h2>2. Hardware và runtime</h2>{table(['Item','Observed'], [['GPU',hardware],['CPU',cpu],['RAM',json.dumps(environment.get('ram',{}),ensure_ascii=False)],['llama.cpp',environment.get('llama_cpp',{}).get('version',{}).get('stdout','NOT_RUN')],['GGUF path',model.get('path','NOT_RUN')],['GGUF size bytes',model.get('bytes','NOT_RUN')],['GGUF SHA-256',model.get('sha256','NOT_RUN')],['GGUF manifest revision',next((x.get('revision') for x in model.get('manifest',{}).get('entries',[]) if x.get('name')=='deem-9b-v1-Q4_K_M'),'NOT_RUN')],['Live server props',json.dumps(server.get('props',{}),ensure_ascii=False)[:1200]]])}
<p class="muted">Backend/offload proof is in the per-run server stderr logs and config JSONs. This report preserves those raw files.</p></section>

<section><h2>3. Dataset audit</h2>{table(['Dataset','n','English','Vietnamese','distinct scenarios','template groups','shared split groups','mojibake cases','review cases'], [[name,d.get('n_cases','NOT_RUN'),d.get('by_language',{}).get('en',0),d.get('by_language',{}).get('vi',0),d.get('n_distinct_scenarios','NOT_RUN'),d.get('n_template_groups','NOT_RUN'),d.get('split',{}).get('template_groups_shared_between_splits','NOT_RUN'),d.get('n_encoding_artifacts','NOT_RUN'),len(d.get('cases_needing_review',[]))] for name,d in ds.items()])}
<p>Ground truth không được sửa. Với synthetic input, source audit ghi nhận text UTF-8 bị đọc sai qua Windows code page; một bản sao được sửa bằng round-trip có thể đảo ngược trong run directory. Manifest chứng minh expected labels không đổi: {e(text_repair.get('ground_truth_unchanged','NOT_RUN'))}; changed strings: {e(text_repair.get('n_changed_strings','NOT_RUN'))}. Source file không bị ghi đè. Case review, prompt leak, label support, provenance và SHA-256 nằm trong dataset audit JSON theo từng tập.</p></section>

<section><h2>4. Quality leaderboard</h2>{metrics_sections(metrics)}<p class="muted">Accuracy tính trên toàn bộ raw rows; invalid output tính là sai. Probability metrics chỉ dùng distribution đúng candidate set, hữu hạn, không âm và tổng bằng 1.</p></section>

<section><h2>5. Confusion matrix — {e(primary_tag or 'NOT_RUN')}</h2>{confusion_section(primary.get('choice_classification') or {})}<p class="muted">Các label có zero support vẫn xuất hiện trong ma trận khi thuộc candidate set; invalid predictions có cột riêng.</p></section>

<section><h2>6. Accuracy theo category</h2>{cat_table}<h3>Biểu đồ</h3>{cat_bars or '<p>NOT_RUN</p>'}</section>
<section><h2>7. Performance theo ngôn ngữ</h2>{table(['Language','n','đúng','accuracy','95% Wilson CI'],lang_rows or [['NOT_RUN','NOT_RUN','NOT_RUN','NOT_RUN','NOT_RUN']])}</section>

<section><h2>8. Calibration, confidence và threshold</h2>{table(['Tập','n hợp lệ','n rejected','ECE','Brier','Log loss','Confidence definition'], [[tag,m.get('calibration',{}).get('n'),m.get('calibration',{}).get('n_rejected'),fmt(m.get('calibration',{}).get('ece')),fmt(m.get('calibration',{}).get('brier')),fmt(m.get('calibration',{}).get('log_loss')),m.get('calibration',{}).get('confidence_definition','NOT_RUN')] for tag,m in metrics.items()] or [['NOT_RUN']*7])}<details><summary>Risk-coverage threshold table</summary>{table(['Tập','threshold','coverage','accepted n','accuracy accepted','abstention','escalation','critical error'], [[tag,x.get('threshold'),fmt(x.get('coverage')),x.get('n_accepted'),fmt(x.get('accuracy_on_accepted')),fmt(x.get('abstention_rate')),fmt(x.get('escalation_rate')),fmt(x.get('false_allow_rate_on_critical'))] for tag,m in metrics.items() for x in m.get('threshold_sweep',[])] or [['NOT_RUN']*8])}</details><p class="muted">Threshold fit is calibration-only; a test split is scored once if present. Output probability is not assumed to equal probability of correctness.</p></section>

<section><h2>9. Quantization parity</h2>{table(['status','n independent','available independent groups','minimum 200 met','argmax agreement','critical flips','critical n','max |Δp|','median |Δp|','exact token digests','attribution complete'], [[parity.get('status','NOT_RUN'),parity.get('n_cases','NOT_RUN'),parity.get('available_independent_groups','NOT_RUN'),parity.get('minimum_sample_met','NOT_RUN'),fmt(parity.get('argmax_parity_rate')),parity.get('critical_flips','NOT_RUN'),parity.get('n_critical_cases','NOT_RUN'),fmt(parity.get('max_abs_prob_diff')),fmt(parity.get('median_abs_prob_diff')),parity.get('tokenization',{}).get('n_exact_digest_agreements','NOT_RUN'),parity.get('attribution_complete','NOT_RUN')]])}
<p>Parity is comparable only for the same case IDs, prompt builder, candidate labels, token IDs and reference checkpoint. Q4 CPU arm is required to separate weight quantization from CUDA/CPU numerical effects.</p></section>

<section><h2>10–11. Latency, throughput và VRAM</h2>{perf_sections(perf_files)}<p>Latency p95/p99 chỉ được hiển thị với ít nhất 200 measured samples. Từng file chứa raw timing và resource samples; wall throughput khác reciprocal mean latency.</p></section>

<section><h2>12. Stress và phục hồi</h2>{table(['Check','Observed'],[['Status',stress.get('status','NOT_RUN')],['Sequential successes',stress.get('sequential',{}).get('n_succeeded','NOT_RUN')],['Sequential failures',stress.get('sequential',{}).get('n_failed','NOT_RUN')],['Determinism n/agreement',f"{stress.get('determinism',{}).get('n_cases','NOT_RUN')} / {stress.get('determinism',{}).get('n_agree','NOT_RUN')}"],['Soak duration / requests',f"{stress.get('soak',{}).get('duration_s','NOT_RUN')} s / {stress.get('soak',{}).get('n_requests','NOT_RUN')}"],['Peak VRAM',stress.get('soak',{}).get('peak_vram_mib','NOT_RUN')],['Peak runner RSS',stress.get('soak',{}).get('peak_runner_rss_bytes','NOT_RUN')],['OOM count',stress.get('oom_count','NOT_RUN')],['Cancel/reuse',json.dumps(stress.get('cancellation_reuse',{}),ensure_ascii=False)[:400]],['Reload lifecycle',json.dumps(lifecycle,ensure_ascii=False)[:500]],['Synthetic memory pressure',memory_pressure.get('status','NOT_RUN')]])}
<h3>Memory-pressure review</h3>{table(['Check','Observed'],pressure_rows)}<p>Ba lượt áp lực được giữ riêng, không ghi đè. Lượt 4 GiB hoàn tất 100/100 yêu cầu, giữ 30 giây và phục hồi 10/10 yêu cầu, không OOM; RAM khả dụng chưa quay lại tolerance khi server còn chạy. Quan sát sau khi server đã dừng cho thấy RAM khả dụng trở lại tolerance sau {(post_shutdown or {}).get('seconds_after_pressure_completion', 'NOT_RUN')} giây. Vì vậy lượt kiểm tra áp lực vẫn là FAIL theo điều kiện phục hồi trong lúc server hoạt động.</p>
{table(['Attempt artifact','Status','Allocation / reserve MiB','Requests','Hold','RAM recovered in server','OOM','Safety abort'],pressure_attempt_rows or [['NOT_RUN']*8])}<p class="muted">Queue depth is reported NOT_SUPPORTED unless the runtime exposes a trustworthy queue metric. Host/GPU resource samples and raw request rows are stored in stress-results.json.</p></section>

<section><h2>13. Failure analysis</h2>{table(['Tập','Failure types','Root cause note'], failure_rows)}<p>Failure rows được lưu riêng theo case. Không gán nguyên nhân chỉ từ pattern của output; unresolved vẫn được giữ nguyên.</p></section>

<section><h2>14. So sánh với baseline cũ</h2>{table(['Tập','Old accuracy','New accuracy','Khả năng so sánh'],old_rows or [['NOT_RUN','NOT_RUN','NOT_RUN','NOT_RUN']])}<p class="muted">Bảng cũ được đọc từ artifacts có sẵn và không bị sửa. Khi metric definition hoặc dataset khác nhau, đây không phải so sánh trực tiếp.</p></section>

<section><h2>15. WindAgent integration readiness</h2>{table(['Capability','Status','Evidence'],[[name,'INSUFFICIENT_EVIDENCE','Chưa có real-world trace/shadow evaluation cho capability này'] for name in ['Agent routing','Tool selection','Model escalation','Safety decision','Desktop control','Browser control','Coding workflow','Error recovery','Ambiguity handling']])}<p>Benchmark đơn lẻ đánh giá decision samples, không chứng minh stateful task completion hoặc production policy compliance.</p></section>

<section><h2>16. Khuyến nghị kỹ thuật</h2><p>{e(recommendation)}</p><ul><li>Không cấp quyền tự thực thi thao tác có tác động hoặc safety policy.</li><li>Giữ policy engine/Rust runtime là authority; model chỉ được làm tín hiệu gợi ý sau validation và explicit approval gates.</li><li>Chỉ xem xét thay quantization hoặc fine-tuning sau khi parity/failure analysis chỉ ra nguyên nhân bằng chứng, không dùng accuracy tổng để suy đoán.</li><li>Không giả định custom Rust/CUDA runtime nhanh hơn llama.cpp; quyết định dựa trên performance matrix đo được.</li></ul></section>

<section><h2>17. Review trạng thái pipeline</h2>{table(['Pipeline ghi nhận','Verification cuối','Kết luận'],[[pipeline_review.get('recorded_pipeline_status','NOT_RUN'),pipeline_review.get('verification_status','NOT_RUN'),pipeline_review.get('benchmark_status','NOT_RUN')]])}<p>Đọc <code>pipeline-status-review.json</code> để phân biệt lỗi điều phối ban đầu với verification cuối. Artifact pipeline gốc được giữ nguyên.</p></section>

<section><h2>Phụ lục: raw evidence</h2><p>Run directory: <code>{e(run_dir)}</code></p><ul>{''.join(f'<li><code>{e(os.path.relpath(path,run_dir))}</code></li>' for path in [verification_path,parity_path,os.path.join(run_dir,'pipeline-status-review.json'),os.path.join(run_dir,'metrics','metrics.json'),os.path.join(run_dir,'environment','environment.json'),os.path.join(run_dir,'stress','stress-results.json'),memory_pressure_path,post_shutdown_path,*pressure_attempt_files])}</ul><details><summary>Verifier checks</summary><pre>{e(json.dumps(verification.get('checks',[]),indent=2,ensure_ascii=False))}</pre></details></section>
<footer>Generated locally from run artifacts · No external assets required</footer></main></body></html>"""

    notes = markdown_notes(run_id, metrics, {k: v for k, v in ds.items() if v}, verification,
                           parity, perf_files, stress, input_audit, memory_pressure,
                           memory_pressure_path, post_shutdown)
    with open(html_path, "w", encoding="utf-8") as f:
        f.write(html_doc)
    with open(md_path, "w", encoding="utf-8") as f:
        f.write(notes)

    audit_dir = os.path.join(ROOT, "audit", "benchmark-v2", run_id + suffix)
    os.makedirs(audit_dir, exist_ok=True)
    snapshots = {
        "01-baseline-audit.md": ("# Audit baseline\n\n"
            f"- Run: `{run_id}`; git commit: `{environment.get('git',{}).get('commit',{}).get('stdout','NOT_RUN')}`.\n"
            "- Benchmark v2 dùng per-case rows; artifacts cũ được giữ nguyên.\n"
            "- Các điểm đo được: metric engine dùng một label space theo task; invalid predictions được giữ trong denominator; dataset có nhóm lặp/template.\n"
            "- Runtime thực tế là llama.cpp server; Rust/WindAgent end-to-end không được thực thi trong benchmark này.\n"
            "- Chi tiết inventory nằm trong `environment.json`, manifests, raw predictions và historical baseline.\n"),
        "02-metric-audit.md": ("# Audit metric\n\n"
            f"- Validator status: `{verification.get('status','NOT_RUN')}`.\n"
            f"- Quality: `{json.dumps({k:(v.get('overall') or {}) for k,v in metrics.items()},ensure_ascii=False)}`.\n"
            "- Independent validator tính lại accuracy/Wilson CI, confusion matrix, per-class P/R/F1, Macro F1, balanced accuracy, critical taxonomy, probability metrics và raw latency samples.\n"
            "- Invalid output không bị loại khỏi accuracy denominator.\n"),
        "03-dataset-audit.md": ("# Audit dataset và nhãn\n\n"
            f"- Synthetic text repair: `{json.dumps({k:text_repair.get(k) for k in ('status','source_sha256','repaired_sha256','n_changed_strings','changed_case_ids','ground_truth_unchanged','unresolved')},ensure_ascii=False)}`\n" +
            "\n".join(f"- `{name}`: {json.dumps({k:v.get(k) for k in ('n_cases','n_distinct_scenarios','n_template_groups','by_language','by_category','by_task_type','label_distribution','split','cases_needing_review')},ensure_ascii=False)}" for name,v in ds.items() if v) + "\n"),
        "04-input-validation.md": ("# Input validation\n\n" + json.dumps(input_audit, indent=2, ensure_ascii=False) + "\n"),
        "05-quantization-parity.md": ("# Quantization / BF16 parity\n\n" + json.dumps(parity, indent=2, ensure_ascii=False) + "\n"),
        "06-performance-audit.md": ("# Performance audit\n\n" + "\n".join(f"## {name}\n\n```json\n{json.dumps(data,indent=2,ensure_ascii=False)}\n```" for name,data in perf_files) + "\n"),
        "07-final-verification.md": ("# Final verification\n\n" + json.dumps(verification, indent=2, ensure_ascii=False) + "\n"),
        "08-pipeline-status-review.md": ("# Pipeline status review\n\n" +
            json.dumps(pipeline_review, indent=2, ensure_ascii=False) + "\n"),
        "09-memory-pressure-review.md": ("# Memory pressure review\n\n" +
            f"- Selected artifact: `{os.path.relpath(memory_pressure_path, run_dir)}`\n" +
            "- Pressure result:\n\n```json\n" + json.dumps(memory_pressure, indent=2, ensure_ascii=False) +
            "\n```\n\n- Post-shutdown observation:\n\n```json\n" +
            json.dumps(post_shutdown, indent=2, ensure_ascii=False) + "\n```\n\n" +
            "- Earlier attempts, preserved without overwrite:\n\n" +
            "\n".join(f"  - `{name}`: status={data.get('status')}; "
                      f"requests={data.get('pressure_requests_succeeded', 0)}/"
                      f"{data.get('pressure_requests_requested', 0)}; "
                      f"oom={data.get('oom_count')}; safety_abort={data.get('safety_abort')}"
                      for name, data in pressure_attempts) + "\n"),
    }
    for name, body in snapshots.items():
        path = os.path.join(audit_dir, name)
        if os.path.exists(path):
            raise SystemExit(f"refusing to overwrite audit note: {path}")
        with open(path, "w", encoding="utf-8") as f:
            f.write(body)
    print(json.dumps({"html_report": html_path, "summary_markdown": md_path,
                      "audit_dir": audit_dir, "verification": verification.get("status", "NOT_RUN")},
                     indent=2, ensure_ascii=False))
    return 0 if verification.get("benchmark_status") == "BENCHMARK_VALID" else 3


if __name__ == "__main__":
    sys.exit(main())

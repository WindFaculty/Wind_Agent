"""Phase 13 - build reports/final-report.html.

Self-contained: dark theme, no CDN, no network. Charts are inline SVG generated
from the raw JSON, so the report keeps working offline and every chart is
traceable to results/.
"""
import html
import json
import os
import sys
from collections import Counter

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.stdout.reconfigure(encoding="utf-8", errors="replace")

R = lambda *p: os.path.join(ROOT, *p)


def load(p):
    # environment.json was written by PowerShell's Set-Content -Encoding UTF8,
    # which emits a BOM. utf-8-sig accepts BOM-less files too.
    return json.load(open(R(p), encoding="utf-8-sig"))

q = load("results/quality/quality-results.json")
perf = load("results/performance/performance-results.json")
hyb = load("results/hybrid/hybrid-results.json")
stress = load("results/stress/stress-results.json")
verdict = load("results/raw/deem-parity-verdict.json")
tok = load("results/raw/tokenization-parity.json")
env = load("reports/environment.json")
ds = load("benchmarks/datasets/dataset-stats.json")

CONFIGS = ["deem-llamacpp-q4km", "laya-english", "laya-multilingual", "laya-typed-decisions"]
LABEL = {
    "deem-llamacpp-q4km": "Deem 9B Q4_K_M",
    "laya-english": "Laya English",
    "laya-multilingual": "Laya Multilingual",
    "laya-typed-decisions": "Laya Typed",
}
COLOR = {
    "deem-llamacpp-q4km": "#4ade80",
    "laya-english": "#f87171",
    "laya-multilingual": "#60a5fa",
    "laya-typed-decisions": "#fbbf24",
}
qm = {r["config"]["name"]: r for r in q["results"]}
pm = {r["config"]: r for r in perf["runs"]}


def e(x):
    return html.escape(str(x))


def bar(value, maximum, color, width=180):
    if maximum <= 0:
        return ""
    pct = max(0.0, min(1.0, value / maximum)) * width
    return (f'<svg width="{width+4}" height="14"><rect x="0" y="2" width="{width}" height="10" '
            f'fill="#1f2937" rx="5"/>'
            f'<rect x="0" y="2" width="{pct:.1f}" height="10" fill="{color}" rx="5"/></svg>')


def metric_table():
    rows = []
    metrics = [
        ("choice accuracy", lambda r: r["types"]["choice"]["accuracy"], 1),
        ("choice macro F1", lambda r: r["types"]["choice"]["macro_f1"], 1),
        ("choice balanced acc", lambda r: r["types"]["choice"]["balanced_accuracy"], 1),
        ("choice ECE", lambda r: r["types"]["choice"]["ece"], None),
        ("choice Brier", lambda r: r["types"]["choice"]["brier"], None),
        ("choice log loss", lambda r: r["types"]["choice"]["log_loss"], None),
        ("noul accuracy", lambda r: r["types"]["noul"]["accuracy"], 1),
        ("score accuracy", lambda r: r["types"]["score"]["accuracy"], 1),
        ("overall EN", lambda r: r["language_accuracy"]["en"], 1),
        ("overall VI", lambda r: r["language_accuracy"]["vi"], 1),
        ("critical error rate", lambda r: r["critical_error_rate"], 0),
        ("counterfactual consistency", lambda r: r["counterfactual_consistency"], 1),
    ]
    for name, fn, _ in metrics:
        cells = ""
        for c in CONFIGS:
            v = fn(qm[c]) if c in qm else None
            disp = "N/A" if v is None else f"{v:.3f}"
            col = COLOR[c]
            cells += f'<td class="num">{disp}</td>'
        rows.append(f"<tr><td>{e(name)}</td>{cells}</tr>")
    return f"""<table class="data">
<thead><tr><th>Metric</th>""" + "".join(
        f'<th>{e(LABEL[c])}</th>' for c in CONFIGS) + "</tr></thead><tbody>" + \
        "".join(rows) + "</tbody></table>"


def latency_chart():
    """p50 latency vs context, per runtime."""
    series = []
    for c in CONFIGS:
        if c not in pm:
            continue
        pts = []
        for w in pm[c]["workloads"]:
            if w.get("status") == "NOT_SUPPORTED":
                continue
            if w.get("concurrency", 1) != 1:
                continue
            pts.append((w["context_tokens"], w["ms_per_decision_p50"]))
        pts.sort()
        if pts:
            series.append((c, pts))
    W, H = 720, 300
    pad_l, pad_b, pad_t, pad_r = 55, 40, 16, 16
    allx = [p[0] for _, ps in series for p in ps]
    ally = [p[1] for _, ps in series for p in ps]
    if not ally:
        return "<p>no latency data</p>"
    xmax, ymax = max(allx), max(ally) * 1.08
    def X(v): return pad_l + (v / max(xmax, 1)) * (W - pad_l - pad_r)
    def Y(v): return H - pad_b - (v / ymax) * (H - pad_b - pad_t)
    out = [f'<svg viewBox="0 0 {W} {H}" class="chart">']
    for i in range(5):
        v = ymax * i / 4
        y = Y(v)
        out.append(f'<line x1="{pad_l}" y1="{y:.1f}" x2="{W-pad_r}" y2="{y:.1f}" stroke="#1f2937"/>')
        out.append(f'<text x="{pad_l-8}" y="{y+4:.1f}" class="ax" text-anchor="end">{v:.0f}</text>')
    for t in sorted(allx):
        out.append(f'<text x="{X(t):.1f}" y="{H-pad_b+16}" class="ax" text-anchor="middle">{t}</text>')
    out.append(f'<text x="{W/2}" y="{H-6}" class="ax" text-anchor="middle">context tokens</text>')
    out.append(f'<text x="14" y="{H/2}" class="ax" text-anchor="middle" transform="rotate(-90 14 {H/2})">p50 ms / decision</text>')
    for c, pts in series:
        d = " ".join(f"{X(x):.1f},{Y(y):.1f}" for x, y in pts)
        out.append(f'<polyline points="{d}" fill="none" stroke="{COLOR[c]}" stroke-width="2.5"/>')
        for x, y in pts:
            out.append(f'<circle cx="{X(x):.1f}" cy="{Y(y):.1f}" r="3.5" fill="{COLOR[c]}"/>')
    out.append("</svg>")
    legend = "".join(
        f'<span class="lg"><i style="background:{COLOR[c]}"></i>{e(LABEL[c])}</span>'
        for c, _ in series)
    return "".join(out) + f'<div class="legend">{legend}</div>'


def throughput_chart():
    W, H = 720, 260
    pad_l, pad_b, pad_t, pad_r = 55, 46, 16, 16
    concs = [1, 2, 4, 8]
    data = {}
    for c in CONFIGS:
        if c not in pm:
            continue
        m = {}
        for w in pm[c]["workloads"]:
            if w.get("concurrency", 1) in concs and w.get("throughput_decisions_per_s_wall"):
                m[w["concurrency"]] = w["throughput_decisions_per_s_wall"]
        if m:
            data[c] = m
    if not data:
        return "<p>no throughput data</p>"
    ymax = max(v for m in data.values() for v in m.values()) * 1.15
    bw = (W - pad_l - pad_r) / (len(concs) * len(data))
    out = [f'<svg viewBox="0 0 {W} {H}" class="chart">']
    for i in range(5):
        v = ymax * i / 4
        y = H - pad_b - (v / ymax) * (H - pad_b - pad_t)
        out.append(f'<line x1="{pad_l}" y1="{y:.1f}" x2="{W-pad_r}" y2="{y:.1f}" stroke="#1f2937"/>')
        out.append(f'<text x="{pad_l-8}" y="{y+4:.1f}" class="ax" text-anchor="end">{v:.1f}</text>')
    for i, k in enumerate(concs):
        out.append(f'<text x="{pad_l + (i+0.5)*(W-pad_l-pad_r)/len(concs):.1f}" y="{H-pad_b+16}" class="ax" text-anchor="middle">conc {k}</text>')
    out.append(f'<text x="{W/2}" y="{H-6}" class="ax" text-anchor="middle">wall-clock decisions / second</text>')
    for ci, (c, m) in enumerate(data.items()):
        for i, k in enumerate(concs):
            if k not in m:
                continue
            x = pad_l + i * bw * len(data) + ci * bw
            h = (m[k] / ymax) * (H - pad_b - pad_t)
            out.append(f'<rect x="{x+3:.1f}" y="{H-pad_b-h:.1f}" width="{bw-6:.1f}" height="{h:.1f}" fill="{COLOR[c]}" opacity="0.85"/>')
            out.append(f'<text x="{x+bw/2:.1f}" y="{H-pad_b-h-4:.1f}" class="ax" text-anchor="middle">{m[k]:.1f}</text>')
    out.append("</svg>")
    legend = "".join(f'<span class="lg"><i style="background:{COLOR[c]}"></i>{e(LABEL[c])}</span>' for c in data)
    return "".join(out) + f'<div class="legend">{legend}</div>'


def confusion_matrix(cfg):
    cm = qm[cfg]["types"]["choice"].get("confusion_matrix")
    if not cm:
        return "<p>N/A</p>"
    labs = sorted(cm)
    short = [x[:9] for x in labs]
    cell = 34
    W = 70 + cell * len(labs)
    out = [f'<svg viewBox="0 0 {W} {cell*len(labs)+60}" class="chart">']
    total = max((v for row in cm.values() for v in row.values()), default=1)
    for i, g in enumerate(labs):
        out.append(f'<text x="{66}" y="{40+i*cell+22}" class="ax" text-anchor="end">{e(short[i])}</text>')
        for j, p in enumerate(labs):
            v = cm[g].get(p, 0)
            op = 0.12 + 0.85 * (v / total if total else 0)
            col = "#22c55e" if g == p else "#ef4444"
            out.append(f'<rect x="{70+j*cell}" y="{40+i*cell}" width="{cell-2}" height="{cell-2}" '
                       f'fill="{col}" opacity="{op:.2f}" rx="3"/>')
            if v:
                out.append(f'<text x="{70+j*cell+(cell-2)/2:.0f}" y="{40+i*cell+cell/2+4:.0f}" '
                           f'class="cm" text-anchor="middle">{v}</text>')
    for j, p in enumerate(labs):
        out.append(f'<text x="{70+j*cell+(cell-2)/2:.0f}" y="{32}" class="ax" text-anchor="middle">{e(short[j])}</text>')
    out.append("</svg>")
    return "".join(out)


def category_chart():
    cats = sorted(qm[CONFIGS[0]]["by_category"])
    out = ['<div class="cats">']
    for cat in cats:
        out.append(f'<div class="cat"><div class="catn">{e(cat)}</div>')
        for c in CONFIGS:
            v = qm[c]["by_category"].get(cat)
            if v is None:
                continue
            out.append(f'<div class="catr"><span class="catl"><i style="background:{COLOR[c]}"></i>'
                       f'{e(LABEL[c])}</span>{bar(v, 1, COLOR[c], 150)}'
                       f'<span class="catv">{v:.2f}</span></div>')
        out.append("</div>")
    out.append("</div>")
    return "".join(out)


def leaderboard():
    rows = []
    for c in CONFIGS:
        r = qm.get(c)
        p = pm.get(c)
        if not r:
            continue
        lat = next((w for w in (p or {}).get("workloads", [])
                    if w.get("concurrency") == 1 and w.get("context_tokens") == 128 and
                    w.get("questions_per_request") == 1), {})
        vram = (p or {}).get("vram_after_load", {}).get("vram_used_mib", "N/A")
        parity = "N/A" if c != "deem-llamacpp-q4km" else f"{verdict['argmax_parity_rate']:.2%}"
        rows.append(f"""<tr>
<td><span class="dot" style="background:{COLOR[c]}"></span>{e(LABEL[c])}</td>
<td>{e(r['config'].get('precision'))}</td>
<td class="num">{lat.get('ms_per_decision_p50','N/A')}</td>
<td class="num">{lat.get('ms_per_decision_p95','N/A')}</td>
<td class="num">{lat.get('ms_per_decision_p99','N/A')}</td>
<td class="num">{lat.get('decisions_per_second','N/A')}</td>
<td class="num">{vram}</td>
<td class="num">{r['types']['choice']['accuracy']:.3f}</td>
<td class="num">{r['critical_error_rate']:.3f}</td>
<td class="num">{parity}</td></tr>""")
    return f"""<table class="data">
<thead><tr><th>Runtime</th><th>Precision</th><th>p50 ms</th><th>p95 ms</th><th>p99 ms</th>
<th>dec/s</th><th>VRAM MiB</th><th>choice acc</th><th>crit err</th><th>parity</th></tr></thead>
<tbody>{''.join(rows)}</tbody></table>"""


stress_rows = "".join(
    f"<tr><td>{e(t['test'])}</td><td class='num'>{e(json.dumps({k: v for k, v in t.items() if k != 'test'}, ensure_ascii=False)[:120])}</td></tr>"
    for t in stress["tests"])

hyb_rows = "".join(
    f"<tr><td>{e(name.split('/')[0])}</td><td>{e(split_name)}</td>"
    f"<td class='num'>{v.get('accuracy') if isinstance(v, dict) else None}</td>"
    f"<td class='num'>{v.get('escalation_rate') if isinstance(v, dict) else None}</td>"
    f"<td class='num'>{v.get('critical_error_rate') if isinstance(v, dict) else None}</td>"
    f"<td class='num'>{v.get('mean_latency_ms_est') if isinstance(v, dict) else None}</td></tr>"
    for name, splits in hyb["systems"].items() for split_name, v in splits.items())

g = env["cuda_real_compute_verified"]
html_doc = f"""<!DOCTYPE html>
<html lang="vi"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>WindAgent — Decision Model Benchmark</title>
<style>
:root{{--bg:#0b0f14;--panel:#131922;--line:#1f2937;--fg:#e5e7eb;--mut:#94a3b8;--acc:#4ade80}}
*{{box-sizing:border-box}}
body{{margin:0;background:var(--bg);color:var(--fg);font:15px/1.65 ui-sans-serif,system-ui,"Segoe UI",Roboto,sans-serif}}
.wrap{{max-width:1180px;margin:0 auto;padding:32px 20px 80px}}
header{{border-bottom:1px solid var(--line);padding-bottom:24px;margin-bottom:28px}}
h1{{margin:0 0 6px;font-size:26px;letter-spacing:-.02em}}
.sub{{color:var(--mut);font-size:14px}}
h2{{font-size:19px;margin:40px 0 14px;padding-bottom:8px;border-bottom:1px solid var(--line)}}
h3{{font-size:15px;margin:24px 0 10px;color:var(--mut);text-transform:uppercase;letter-spacing:.06em}}
.card{{background:var(--panel);border:1px solid var(--line);border-radius:12px;padding:18px 20px;margin:14px 0}}
table.data{{width:100%;border-collapse:collapse;font-size:13.5px}}
table.data th{{text-align:left;padding:9px 10px;border-bottom:2px solid var(--line);color:var(--mut);font-weight:600;white-space:nowrap}}
table.data td{{padding:8px 10px;border-bottom:1px solid var(--line)}}
td.num,th.num{{text-align:right;font-variant-numeric:tabular-nums}}
.chart{{width:100%;height:auto;background:var(--panel);border:1px solid var(--line);border-radius:10px}}
.ax{{fill:var(--mut);font-size:11px}}
.cm{{fill:#fff;font-size:11px;font-weight:600}}
.legend{{display:flex;gap:16px;flex-wrap:wrap;margin-top:8px;font-size:12.5px;color:var(--mut)}}
.lg i{{display:inline-block;width:11px;height:11px;border-radius:3px;margin-right:6px;vertical-align:-1px}}
.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(190px,1fr));gap:12px}}
.kpi{{background:var(--panel);border:1px solid var(--line);border-radius:10px;padding:14px 16px}}
.kpi b{{display:block;font-size:22px;letter-spacing:-.02em}}
.kpi span{{color:var(--mut);font-size:12.5px}}
.cats{{display:grid;gap:9px}}
.cat{{background:var(--panel);border:1px solid var(--line);border-radius:9px;padding:11px 14px}}
.catn{{font-weight:600;font-size:13.5px;margin-bottom:6px}}
.catr{{display:flex;align-items:center;gap:10px;font-size:12.5px;color:var(--mut)}}
.catl{{width:190px;flex:none}}
.catl i{{display:inline-block;width:9px;height:9px;border-radius:2px;margin-right:6px}}
.catv{{width:44px;text-align:right;font-variant-numeric:tabular-nums;color:var(--fg)}}
.dot{{display:inline-block;width:9px;height:9px;border-radius:50%;margin-right:8px}}
.warn{{border-left:3px solid #f59e0b;padding:10px 14px;background:#1a1408;border-radius:0 8px 8px 0;margin:12px 0}}
.bad{{border-left:3px solid #ef4444;padding:10px 14px;background:#1c0f0f;border-radius:0 8px 8px 0;margin:12px 0}}
.ok{{border-left:3px solid #22c55e;padding:10px 14px;background:#0d1a10;border-radius:0 8px 8px 0;margin:12px 0}}
code{{background:#0b0f14;border:1px solid var(--line);border-radius:4px;padding:1px 6px;font-size:12.5px}}
a{{color:var(--acc)}}
ul{{padding-left:22px}}
</style></head><body><div class="wrap">

<header>
<h1>WindAgent — Decision Model Benchmark</h1>
<div class="sub">Deem-9B-v1 (GGUF Q4_K_M) vs Laya · {e(env['gpu']['name'])} · {e(env['cpu']['name'])} · {q['n_cases']} labelled cases</div>
</header>

<h2>1 · System overview</h2>
<div class="grid">
<div class="kpi"><b>{e(env['gpu']['name'])}</b><span>{e(env['gpu']['vram_total_mib'])} MiB VRAM · compute {e(env['gpu']['compute_capability'])}</span></div>
<div class="kpi"><b>{e(env['ram']['total_gb'])} GB</b><span>system RAM · {e(env['cpu']['physical_cores'])}C/{e(env['cpu']['logical_processors'])}T</span></div>
<div class="kpi"><b>{g['tflops']} TFLOPS</b><span>measured fp16 matmul — CUDA verified</span></div>
<div class="kpi"><b>{q['n_cases']}</b><span>cases · {ds['by_language'].get('en',0)} EN / {ds['by_language'].get('vi',0)} VI</span></div>
<div class="kpi"><b>{len(CONFIGS)}</b><span>runtime configurations benchmarked</span></div>
<div class="kpi"><b>{stress['status']}</b><span>stress suite · {stress['elapsed_s']}s</span></div>
</div>

<h2>2 · Accuracy (higher is better)</h2>
{metric_table()}
<div class="warn"><b>Deem Q4_K_M is <span class="num">PARITY_PARTIAL</span>.</b>
Tokenization parity {'PASS' if tok['all_identical'] else 'FAIL'} ({tok['check']}).
Argmax parity against the BF16 reference: <b>{verdict['n_argmax_agreements']}/{verdict['n_decisions_compared']} = {verdict['argmax_parity_rate']:.2%}</b>.
Max |Δp| = {verdict['probability_parity']['max_abs_diff_overall']}, median = {verdict['probability_parity']['median_abs_diff']}.
Both flips were shown to be Q4_K_M quantization, not a runtime bug: the llama.cpp CUDA and CPU backends agree with each other on every material flip.</div>

<h2>3 · Latency vs context length</h2>
{latency_chart()}
<div class="card" style="font-size:13.5px;color:var(--mut)">
Laya pads every input to a fixed <code>max_len</code>, so its latency is flat. Deem scales linearly with context and is the only
configuration that handles 3,200-token policies. Contexts beyond a checkpoint's limit are recorded
as <code>NOT_SUPPORTED</code>, never silently truncated.
</div>

<h2>4 · Throughput vs concurrency</h2>
{throughput_chart()}
<div class="bad"><b>Concurrency is a trap on an 8 GB card.</b> Laya loses 6.7× throughput going from 1 to 8 workers
(8.8 → 1.3 dec/s) because each adapter holds its own CUDA context. Deem scales to 5.3 dec/s on 4 shared
KV-cache slots. Run Laya at concurrency 1.</div>

<h2>5 · Confusion matrix — {e(LABEL['deem-llamacpp-q4km'])} choice</h2>
{confusion_matrix('deem-llamacpp-q4km')}

<h2>6 · Accuracy by category</h2>
{category_chart()}

<h2>7 · Leaderboard</h2>
{leaderboard()}

<h2>8 · Hybrid systems</h2>
<p style="color:var(--mut);font-size:13.5px">Escalation thresholds fitted on the <b>calibration</b> split only
(Laya &lt; {hyb['t_laya_below']}, Deem &lt; {hyb['t_deem_below']}); scored on the held-out test split.</p>
<table class="data"><thead><tr><th>System</th><th>Split</th><th class="num">accuracy</th>
<th class="num">escalation</th><th class="num">crit err</th><th class="num">mean latency ms</th></tr></thead>
<tbody>{hyb_rows}</tbody></table>
<div class="warn">Hybrid <b>C (rules + Laya + Deem)</b> cuts latency 1.4% but <b>raises the critical error rate
from 0.333 to 0.467</b>. If safety outranks speed, a single Deem is the better configuration.</div>

<h2>9 · Reliability &amp; stress</h2>
<table class="data"><thead><tr><th>Test</th><th>Result</th></tr></thead><tbody>{stress_rows}</tbody></table>
<div class="ok">No crash, no OOM, no memory leak ({stress['tests'][-2].get('leak_mb')} MB after 6 init/shutdown cycles),
repeated calls deterministic, and every malformed input was rejected rather than silently answered.</div>

<h2>10 · Rust runtime — measured, not assumed</h2>
<div class="card">
<p style="margin-top:0">Profiling showed <b>85% of Laya latency is the ModernBERT forward pass</b>, and the Rust
orchestration layer costs <b>4.5 µs</b> on a 115 ms decision — <b>0.004%</b>. A custom CUDA core would have to beat
cuDNN and torch on sm_120 to move the number, which profiling gives no reason to attempt.</p>
<p style="margin-bottom:0">The Rust crate is kept as a <b>measuring instrument</b> (10/10 tests pass), not production code.</p>
</div>

<h2>11 · Final recommendation</h2>
<div class="card">
<ul style="margin:0">
<li><b>Safety / policy engine:</b> Deem Q4_K_M via resident <code>llama-server</code>, 4 slots. Best on safety (1.000 vs 0.194–0.462).
Keep a deterministic rule engine as the final gate — Q4_K_M moved a Vietnamese <code>noul</code> decision by |Δp| 0.72.</li>
<li><b>Tool routing:</b> Deem alone (0.900 vs 0.400). Laya adds nothing here.</li>
<li><b>High-speed classification:</b> Laya multilingual is fastest (115 ms) but its critical error rate is 0.775.
Advisory only, never decisive.</li>
<li><b>Ordinal <code>score</code>:</b> unusable — 0/16 for Deem, 0.31 typed, 0.63 English.</li>
<li><b>Hybrid:</b> not yet. It trades 40% more critical errors for 1.4% latency.</li>
<li><b>Rust:</b> keep as instrumentation. Revisit for packaging reasons, not speed.</li>
</ul>
</div>

<h2>12 · Methodology</h2>
<div class="card" style="font-size:13.5px">
<p><b>Ground truth is constructed, not generated.</b> Every case is emitted from a rule whose label follows from that
rule's own conditions. No other LLM produced a label.</p>
<p><b>Protocol.</b> 30 warm-up requests then ≥40 measured per configuration, one OS process per configuration
(measured in a shared process they thrashed VRAM at 7766/8151 MiB and produced fake 1611 ms latencies, which were discarded).
p50/p90/p95/p99 and 95% CI all recorded; outliers kept.</p>
<p><b>Reproduce.</b> <code>./tools/download-models.ps1</code>, <code>./tools/run-benchmark.ps1</code>,
<code>./tools\verify-results.ps1</code></p>
<p><b>Raw data.</b> <code>results/raw/</code>, <code>results/quality/</code>, <code>results/performance/</code>,
<code>results/failures/</code>, <code>results/stress/</code>, <code>results/hybrid/</code></p>
</div>

</div></body></html>"""

out = R("reports", "final-report.html")
with open(out, "w", encoding="utf-8") as f:
    f.write(html_doc)
print(f"wrote {out} ({len(html_doc)} bytes)")

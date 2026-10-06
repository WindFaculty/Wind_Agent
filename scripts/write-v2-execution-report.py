"""Build an evidence index; never promote partial checks to workspace acceptance."""
import datetime as dt
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent
EVIDENCE = ROOT / 'evidence/v2_execution'


def inspect_check(path):
    value = json.loads(path.read_text(encoding='utf-8'))
    logfile = ROOT / value.get('log', str(path.with_suffix('.log').relative_to(ROOT)))
    if logfile.exists():
        log = logfile.read_text(encoding='utf-8', errors='replace')
        matches = re.findall(r'test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;', log)
        value['reported_rust_results'] = {
            'passed': sum(int(x[0]) for x in matches),
            'failed': sum(int(x[1]) for x in matches),
            'ignored': sum(int(x[2]) for x in matches),
            'result_headers': len(matches),
            'not_a_workspace_total': True,
        }
        counts = re.findall(r'Ran (\d+) tests? in', log)
        if counts:
            value['python_unittest_count'] = sum(map(int, counts))
        value['log_sha256_actual'] = hashlib.sha256(logfile.read_bytes()).hexdigest()
    return value


def failures(path):
    lines = path.read_text(encoding='utf-8', errors='replace')
    entries = []
    for name, body in re.findall(r'---- (\S+) stdout ----\n(.*?)(?=\n---- |\nfailures:\n|\ntest result:|\Z)', lines, re.S):
        environmental = 'sandbox profile workspace-write is unavailable' in body or 'FFmpegUnavailable' in body
        entries.append({'test': name, 'primary': 'environment' if environmental else 'UNKNOWN',
                        'secondary': ['USER-owned delegation'] if any(s in name for s in ('parent', 'verifier', 'driver', 'rejection')) else [],
                        'diagnosis': 'sandbox capability unavailable' if 'sandbox profile workspace-write is unavailable' in body
                        else 'FFmpeg missing' if 'FFmpegUnavailable' in body else 'not yet causally confirmed'})
    return entries


inventory = json.loads((EVIDENCE / 'ground-truth.json').read_text(encoding='utf-8'))
baseline = json.loads((ROOT / 'docs/roadmap/BASELINE.json').read_text(encoding='utf-8'))
p0 = baseline.get('current_p0', {})
p1 = baseline.get('current_p1', {})
p0_run = next((r for r in baseline['test_runs'] if r.get('label') == 'p0_workspace_20261006'), None)
checks = [inspect_check(p) for p in sorted((EVIDENCE / 'checks').glob('*.json'))]
workers = [json.loads(p.read_text(encoding='utf-8')) for p in sorted((EVIDENCE / 'workers').glob('*/status.json'))]
snapshot = subprocess.check_output(['git', 'status', '--porcelain=v1', '--untracked-files=all'], cwd=ROOT, text=True)
report = {
    'status': 'PARTIAL_IN_PROGRESS' if p1.get('status') == 'IN_PROGRESS' else 'PARTIAL_WITH_EXTERNAL_BLOCKER',
    'generated_at_utc': dt.datetime.now(dt.timezone.utc).isoformat(),
    'head_sha': inventory['head_sha'], 'worktree_dirty': True,
    'inventory': 'evidence/v2_execution/ground-truth.json',
    'inventory_size': inventory['size'],
    'current_worktree_status_sha256': hashlib.sha256(snapshot.encode()).hexdigest(),
    'acceptance': {'whole_roadmap_completed': False, 'workspace_all_features':
                   {'status': 'MEASURED_FULL', 'passed': p0_run['passed'], 'failed': p0_run['failed'],
                    'ignored': p0_run['ignored'], 'exit_code': p0_run['exit_code'],
                    'evidence': p0_run['summary']} if p0_run else 'NOT_RUN',
                   'workspace_all_targets_all_features_compile': next((c['status'] + ':' + str(c.get('exit_code')) for c in checks if c['name'] == 'opencode-workspace-compile-final'), 'NOT_RUN'),
                   'strict_clippy': 'FAILED: p0-clippy stops at USER-owned join; later crates not certified by that run. Earlier library diagnostics remain historical.',
                   'agent_baseline_accepted': p1.get('baseline_accepted', False), 'agent_score': p1.get('score_median'),
                   'two_model_telemetry_campaign': 'NOT_RUN', 'hosted_ci': p0.get('sandbox_hosted_ci', 'NOT_VERIFIED'),
                   'auto_default_promoted': False, 'coding_parity_claim': False},
    'p0_ground_truth': {'canonical': 'docs/roadmap/BASELINE.json.current_p0',
                        'measurement_status': p0.get('measurement_status', 'NOT_RUN'),
                        'failure_partition': p0.get('failure_partition'),
                        'sandbox_local': p0.get('sandbox_local_status', 'NOT_VERIFIED'),
                        'hosted_evidence': 'evidence/v2_execution/p0/hosted-ci-review.json'},
    'baseline_preflight': {
        'status': 'PASSED_DRY_RUN',
        'evidence': 'evidence/v2_execution/checks/p15-openrouter-dry-frozen.log',
        'oracle_evidence': 'evaluation/reports/p15/20261005T165409035518Z/oracle-preflight.json',
        'source_qa_behavioral_tasks_passed': 31,
        'source_qa_behavioral_tasks_total': 31,
        'provider_calls_made': 0,
        'scope': 'source identifier QA and executable Rust probes; no live model baseline or coding parity',
    },
    'p1_progress': p1,
    'blocked_by': [] if p1.get('baseline_accepted') else [
        {'component': 'P1 Ling runtime baseline', 'evidence': 'evidence/v2_execution/p1/progress.json',
         'reason': p1.get('status', 'NOT_RUN'), 'refused_runs': p1.get('refused_runs', [])}],
    'completed_local_extensions': [
        'P0 inventory/schema expectation reconciliation with historical record retained',
        'P1 bounded parallel task runner and credential/profile identity',
        'P1.6 offline smoke/nightly plus credential-gated manual release workflow',
        'P2.3 exact generated catalog crate ownership, nested/shared-root cases',
        'P3 process-local observed/persisted/refused/unconfigured/tail-loss facade',
        'P3.4 optional caller provenance beside frozen protocol and same-row SQLite persistence (0016)',
        'P5 context read-model measurement and bounded runtime observer; failed-mutation and stale-hash uncertainty',
        'P7 restricted OpenCode source-QA arm, v2 preregistration and one live kernel wiring smoke',
        'architecture size decomposition and generated roadmap HTML',
    ],
    'remaining_work': [
        'P1 valid live baseline with complete physical request coverage and >=3 pinned repeats',
        'P2 disabled advisory experiment and routing A/B after valid baseline',
        'P3 production caller provenance wiring, identity-scoped profile dispatch, verified cost, cancellation and concurrent replay order',
        'P4 shadow/opt-in/A-B/manual comparison before any AUTO default',
        'P5 provider tokens-per-solved-task campaign, refresh timestamps and optimization A/B',
        'P6 USER ownership: no delegation source or gate edits',
        'P7 representative coding corpus, competitor actual identity, verified cost and registered equivalence method',
        'Workspace correctness (11 failures in complete P0 run); hosted CI testing waived by USER',
        'Strict Clippy failures in USER-owned delegation and untouched persistence code',
    ],
    'worker_backend': {'initial_implementation': 'Claude CLI via OpenRouter',
                       'initial_workers': workers,
                       'temporary_codex_repair_workers': 'stopped immediately after USER restriction',
                       'current_policy': 'OpenCode CLI only, opencode/space-bunny-free; root local review/integration/test',
                       'source_destination_authorization': 'USER continuation after explicit OpenCode Zen destination notice; resumed calls accepted by automatic approval review',
                       'worker_exit_is_not_implementation_acceptance': True},
    'live_opencode_smoke': json.loads((EVIDENCE / 'opencode-source-qa-smoke.json').read_text(encoding='utf-8')),
    'checks': checks,
    'runtime_default_sandbox_failure_partition': failures(EVIDENCE / 'checks/runtime-system-final.log'),
    'limitations': [
        'Checks ran on a dirty worktree at different timestamps; use each command/log, not a fictional clean-commit aggregate.',
        'Do not sum retry runs, initial failures, partial timeouts or overlapping targeted tests into workspace totals.',
        'CLI cost estimates are not an OpenRouter invoice; no verified cost-normalized result.',
        'Replay lexical tie order on request IDs is not proof of global concurrent dispatch order.',
    ],
}
path = EVIDENCE / 'execution-report.json'
historical = EVIDENCE / 'execution-report-20261005.json'
if path.exists() and not historical.exists():
    historical.write_bytes(path.read_bytes())
path.write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
for name in ('opencode-context-final', 'opencode-model-provenance-verified', 'opencode-final-adapter-gates', 'opencode-runtime-context-tap', 'opencode-workspace-compile-final'):
    matching = next((c for c in checks if c['name'] == name), None)
    if matching:
        print(name, matching.get('exit_code'), matching.get('reported_rust_results'))
print('Report:', path.relative_to(ROOT))

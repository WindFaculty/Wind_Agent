"""Run the real WindAgent CLI with an ephemeral KiraAI credential."""
import json
import os
from pathlib import Path
import subprocess
import shutil
import sqlite3
import sys
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / 'artifacts/benchmarks/kira-wind-agent'

PROMPT = ('Read tests/acceptance/benchmark_spec_test.ps1, then run it using powershell.exe '
          '-NoProfile -ExecutionPolicy Bypass -File tests/acceptance/benchmark_spec_test.ps1. '
          'Report the actual output and explain whether this script measures model performance. '
          'Do not modify any files.')

VERIFY = ('powershell.exe -NoProfile -ExecutionPolicy Bypass -File '
          'tests/acceptance/benchmark_spec_test.ps1')

# Benchmark workspace policy: the non-interactive acceptance run must let the
# agent and the deterministic verification execute the script end-to-end. The
# interactive approval path (ask.process) is covered by the G04 test suite; it
# cannot be driven from this harness because verification approvals are not
# surfaced to the CLI. The repository default policy is not used here.
BENCHMARK_POLICY = """# Benchmark-only policy (see scripts/kira_agent_benchmark.py).
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true

[[rules]]
rule_id = "deny.external_side_effect"
decision = "DENY"
side_effect_class = "EXTERNAL_SIDE_EFFECT"
priority = 50
reason = "external side effects are out of scope for G04"

[[rules]]
rule_id = "allow.read"
decision = "ALLOW"
tool_id = "read_*"
priority = 1
reason = "workspace reads are allowlisted"
"""


def prepare():
    workspace = OUT / 'workspace'
    (workspace / 'config').mkdir(parents=True, exist_ok=True)
    for source in (ROOT / 'config').glob('*.toml'):
        shutil.copyfile(source, workspace / 'config' / source.name)
    shutil.copyfile(ROOT / 'config/providers.kira.toml.example', workspace / 'config/providers.toml')
    # The benchmark may ask for process execution through the agent and through
    # deterministic verification, so the isolated workspace uses the benchmark
    # policy above instead of the repository default.
    (workspace / 'config' / 'policy.toml').write_text(BENCHMARK_POLICY, encoding='utf-8')
    # Start from a clean durable state so runs are not confused by old turns.
    shutil.rmtree(workspace / '.wind', ignore_errors=True)
    # Copy tracked documentation and the requested acceptance script, preserving
    # relative links. The live agent receives no credentials in its workspace.
    files = subprocess.check_output(['git', 'ls-files'], cwd=ROOT, text=True).splitlines()
    for name in files:
        if name.endswith('.md') or name == 'tests/acceptance/benchmark_spec_test.ps1':
            target = workspace / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, target)
    print('Prepared isolated workspace: ' + str(workspace))


def decode(raw, key):
    return raw.decode('utf-8', errors='replace').replace(key, '[REDACTED]')


def parse_waiting_approval(stdout):
    """Return the WAITING_APPROVAL object from concatenated pretty JSON output."""
    decoder = json.JSONDecoder()
    index = 0
    found = None
    text = stdout
    while index < len(text):
        while index < len(text) and text[index] in ' \r\n\t':
            index += 1
        if index >= len(text):
            break
        try:
            value, index = decoder.raw_decode(text, index)
        except json.JSONDecodeError:
            break
        if isinstance(value, dict) and value.get('status') == 'WAITING_APPROVAL':
            found = value
    return found


def main():
    if sys.argv[1] == 'inspect':
        db = sqlite3.connect('file:' + (OUT / 'workspace/.wind/state/wind.db').as_posix() + '?mode=ro', uri=True)
        queries = {
            'turns': 'SELECT turn_id,state,created_at,updated_at FROM turns',
            'turn_outcomes': 'SELECT state,COUNT(*) AS count FROM turns GROUP BY state',
            'model_requests': 'SELECT provider,model_id,state,COUNT(*) AS count FROM model_requests GROUP BY provider,model_id,state',
            'tools': 'SELECT tool_id,state,policy_reason,COUNT(*) AS count FROM tool_operations GROUP BY tool_id,state,policy_reason',
            'usage': 'SELECT COUNT(*) AS rows,COUNT(total_tokens) AS known_total_token_rows FROM model_usage',
            # P15.5 duplicate-call metric: the same proposed (tool, arguments)
            # more than once in the turn transcript.
            'duplicate_tool_calls': 'SELECT tool_name,arguments_json,COUNT(*) AS count '
                                    'FROM model_tool_calls GROUP BY tool_name,arguments_json '
                                    'HAVING COUNT(*) > 1 ORDER BY count DESC',
        }
        summary = {}
        for name, query in queries.items():
            cursor = db.execute(query)
            summary[name] = [dict(zip([c[0] for c in cursor.description], row)) for row in cursor]
        text = json.dumps(summary, indent=2)
        (OUT / 'agent-summary.json').write_text(text, encoding='utf-8')
        print(text)
        db.close()
        return
    if sys.argv[1] == 'prepare':
        prepare()
        return
    key = sys.stdin.readline().strip()
    if not key:
        raise SystemExit('API key required on stdin')
    OUT.mkdir(parents=True, exist_ok=True)
    if sys.argv[1] == 'metadata':
        req = urllib.request.Request('https://kiraai.vn/api/v1/models', headers={'Authorization': 'Bearer ' + key})
        with urllib.request.urlopen(req, timeout=60) as response:
            data = json.load(response)
        matches = [m for m in data.get('data', []) if 'glm-5.3-flash' in str(m.get('id', ''))]
        text = json.dumps(matches, indent=2, ensure_ascii=True).replace(key, '[REDACTED]')
        (OUT / 'model-metadata.json').write_text(text, encoding='utf-8')
        print(text)
        return
    env = dict(os.environ, KIRA_API_KEY=key)
    args = sys.argv[1:]
    if args == ['benchmark']:
        args = ['task', PROMPT, '--verify', VERIFY]
    workspace = OUT / 'workspace'
    stdout_parts = []
    stderr_parts = []
    final_code = None
    for attempt in range(1, 7):
        command = [str(ROOT / 'target/debug/wind.exe'), '--workspace', str(workspace), '--json', *args]
        result = subprocess.run(command, env=env, capture_output=True, timeout=600, cwd=str(ROOT))
        stdout_parts.append(decode(result.stdout, key))
        stderr_parts.append(decode(result.stderr, key))
        if result.returncode != 11:
            final_code = result.returncode
            break
        waiting = parse_waiting_approval(stdout_parts[-1])
        if waiting is None:
            final_code = result.returncode
            break
        approved = subprocess.run(
            [str(ROOT / 'target/debug/wind.exe'), '--workspace', str(workspace), '--json',
             'approve', waiting['approval_id']],
            env=env, capture_output=True, timeout=120, cwd=str(ROOT))
        stdout_parts.append(decode(approved.stdout, key))
        stderr_parts.append(decode(approved.stderr, key))
        print('attempt %d: approved %s' % (attempt, waiting['approval_id']))
        args = ['task', PROMPT, '--turn', waiting['turn_id'],
                '--resume-operation', waiting['operation_id'], '--verify', VERIFY]
    if final_code is None:
        raise SystemExit('approval loop did not converge')
    output = ''.join(stdout_parts)
    errors = ''.join(stderr_parts)
    (OUT / (sys.argv[1] + '-output.jsonl')).write_text(output, encoding='utf-8')
    (OUT / (sys.argv[1] + '-stderr.txt')).write_text(errors, encoding='utf-8')
    print(output[-2000:].encode('ascii', errors='backslashreplace').decode())
    print(errors[-1000:].encode('ascii', errors='backslashreplace').decode())
    print('exit_code=' + str(final_code))
    raise SystemExit(final_code)


if __name__ == '__main__':
    main()

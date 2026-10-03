"""Make a minimal Claude request using the shared provider configuration."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

settings = json.loads((Path.home()/'.claude/settings.json').read_text(encoding='utf-8'))
env = os.environ.copy()
env.update(settings['env'])
for name in ['CLAUDE_CODE_USE_BEDROCK', 'CLAUDE_CODE_USE_VERTEX', 'CLAUDE_CODE_USE_FOUNDRY']:
    env.pop(name, None)
try:
    result = subprocess.run(
        [shutil.which('claude'), '-p', 'Reply only with OK.', '--output-format', 'json',
         '--tools', '', '--no-session-persistence', '--max-budget-usd', '0.05'],
        env=env, cwd=tempfile.gettempdir(), capture_output=True, text=True, encoding='utf-8', timeout=50,
    )
    try:
        data = json.loads(result.stdout)
        print(json.dumps({key: data.get(key) for key in ['is_error', 'result', 'modelUsage', 'total_cost_usd']}, ensure_ascii=True))
    except json.JSONDecodeError:
        print('Claude exit code:', result.returncode, '; no JSON result returned.')
    raise SystemExit(result.returncode)
except subprocess.TimeoutExpired:
    raise SystemExit('Claude request timed out after 50 seconds; configuration verified, connectivity unconfirmed.')

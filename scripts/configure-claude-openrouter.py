"""Configure the shared Claude CLI/VS Code provider and change its model."""
import argparse
import datetime
import json
import os
from pathlib import Path
import shutil
import sys
import winreg

sys.stdout.reconfigure(encoding='utf-8')
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--model', required=True, help='OpenRouter model ID')
args = parser.parse_args()
if not args.model.strip() or '/' not in args.model or any(c.isspace() for c in args.model):
    parser.error('Use a nonempty OpenRouter model ID in provider/model format')

settings_path = Path.home() / '.claude/settings.json'
editor_path = Path.home() / 'AppData/Roaming/Code/User/settings.json'
settings = json.loads(settings_path.read_text(encoding='utf-8-sig')) if settings_path.exists() else {}
editor = json.loads(editor_path.read_text(encoding='utf-8-sig')) if editor_path.exists() else {}
env = settings.setdefault('env', {})
with winreg.CreateKey(winreg.HKEY_CURRENT_USER, 'Environment') as registry:
    def user_env(name):
        try:
            return winreg.QueryValueEx(registry, name)[0]
        except FileNotFoundError:
            return ''
    token = user_env('OPENROUTER_API_KEY') or os.environ.get('OPENROUTER_API_KEY') or env.get('ANTHROPIC_AUTH_TOKEN', '')
    if not token.startswith('sk-or-'):
        raise SystemExit('No OpenRouter key found in OPENROUTER_API_KEY or shared Claude settings; no files changed.')
    values = {
        'ANTHROPIC_BASE_URL': 'https://openrouter.ai/api',
        'ANTHROPIC_AUTH_TOKEN': token,
        'ANTHROPIC_API_KEY': '',
        'CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY': '1',
    }
    roles = ['ANTHROPIC_MODEL', 'ANTHROPIC_DEFAULT_OPUS_MODEL', 'ANTHROPIC_DEFAULT_SONNET_MODEL',
             'ANTHROPIC_DEFAULT_HAIKU_MODEL', 'ANTHROPIC_DEFAULT_FABLE_MODEL', 'CLAUDE_CODE_SUBAGENT_MODEL',
             'ANTHROPIC_SMALL_FAST_MODEL']
    values.update({role: args.model for role in roles})
    env.update(values)
    provider_flags = ['CLAUDE_CODE_USE_BEDROCK', 'CLAUDE_CODE_USE_VERTEX', 'CLAUDE_CODE_USE_FOUNDRY']
    for name in provider_flags:
        env.pop(name, None)
    settings['model'] = args.model
    editor['claudeCode.disableLoginPrompt'] = True
    # Shared settings own provider/model selection; remove extension overrides.
    overrides = editor.get('claudeCode.environmentVariables', [])
    if overrides:
        editor['claudeCode.environmentVariables'] = [item for item in overrides if item.get('name') not in values]
    editor.pop('claudeCode.selectedModel', None)
    stamp = datetime.datetime.now().strftime('%Y%m%d-%H%M%S-%f')
    for path, data in [(settings_path, settings), (editor_path, editor)]:
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.exists():
            shutil.copy2(path, path.with_name(path.name + '.backup-' + stamp))
        temporary = path.with_name(path.name + '.openrouter-tmp')
        temporary.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
        temporary.replace(path)
    for name, value in values.items():
        winreg.SetValueEx(registry, name, 0, winreg.REG_SZ, value)
    for name in provider_flags:
        try:
            winreg.DeleteValue(registry, name)
        except FileNotFoundError:
            pass
    # Verify without printing credentials.
    actual = json.loads(settings_path.read_text(encoding='utf-8'))
    assert actual['model'] == args.model
    assert all(actual['env'][name] == value for name, value in values.items())
    assert all(user_env(name) == value for name, value in values.items())
print('Configured CLI + VS Code: https://openrouter.ai/api')
print('Model:', args.model)
print('Verified shared settings and Windows user environment. Restart VS Code and terminals.')

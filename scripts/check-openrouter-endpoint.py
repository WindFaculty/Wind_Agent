"""Check the authorized model using a synthetic prompt; never print credentials."""
import json
from pathlib import Path
import urllib.request
import urllib.error
import datetime as dt
import argparse

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--model', default='stealth/space-bunny-alpha')
parser.add_argument('--output', type=Path, default=Path('evidence/v2_execution/provider-status.json'))
args = parser.parse_args()

settings = json.loads((Path.home() / '.claude/settings.json').read_text(encoding='utf-8-sig'))
token = settings['env']['ANTHROPIC_AUTH_TOKEN']
checks = []
requests = [
    ('endpoints', 'https://openrouter.ai/api/v1/models/' + args.model + '/endpoints', None),
    ('messages', 'https://openrouter.ai/api/v1/messages', {'model': args.model, 'max_tokens': 128, 'messages': [{'role': 'user', 'content': 'Reply WORKER_OK'}]}),
]
for name, url, payload in requests:
    headers = {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json', 'anthropic-version': '2023-06-01'}
    req = urllib.request.Request(url, data=json.dumps(payload).encode() if payload else None, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=45) as response:
            status, body = response.status, response.read().decode()
    except urllib.error.HTTPError as error:
        status, body = error.code, error.read().decode()
    except Exception as error:
        status, body = None, str(error)
    checks.append({'check': name, 'model': args.model, 'checked_at_utc': dt.datetime.now(dt.timezone.utc).isoformat(),
                   'status': status, 'body': body.replace(token, '[REDACTED]')})
path = args.output
path.parent.mkdir(parents=True, exist_ok=True)
path.write_text(json.dumps(checks, indent=2) + '\n', encoding='utf-8')
print(json.dumps(checks, indent=2))

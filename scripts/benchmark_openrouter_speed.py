"""Measure OpenRouter token-generation speed with real streaming.

OpenRouter streams in real time and reports exact usage (including reasoning
tokens), so this benchmark captures time-to-first-token and decode tokens per
second. Credential comes from OPENROUTER_API_KEY and is never saved or logged.
"""
import argparse
import datetime
import hashlib
import json
import os
import pathlib
import statistics
import sys
import time
import urllib.error
import urllib.request

BASE = 'https://openrouter.ai/api/v1'
OUT = pathlib.Path('artifacts/benchmarks/openrouter-model-speed')
DEFAULT_MODELS = ['inclusionai/ling-3.0-flash-fin:free', 'nex-agi/nex-n2.5-mini:free']
PROMPT = ('Output the integers from 1 to 1000, each on its own line, in ascending '
          'order. Output nothing else: no commentary, no markdown, no code fence.')


def headers(key):
    return {
        'Authorization': 'Bearer ' + key,
        'Content-Type': 'application/json',
        'X-Title': 'WindAgent-API-Speed-Benchmark',
    }


def list_models(key):
    req = urllib.request.Request(BASE + '/models', headers=headers(key))
    try:
        with urllib.request.urlopen(req, timeout=60) as response:
            data = json.load(response)
        return sorted(str(item.get('id')) for item in data.get('data', []))
    except Exception as exc:
        return ['ERROR ' + type(exc).__name__ + ': ' + str(exc).replace(key, '[REDACTED]')]


def stream_once(key, model, prompt, max_tokens, timeout_s):
    payload = {
        'model': model,
        'messages': [{'role': 'user', 'content': prompt}],
        'max_tokens': max_tokens,
        'temperature': 0,
        'stream': True,
        'usage': {'include': True},
    }
    req = urllib.request.Request(BASE + '/chat/completions', data=json.dumps(payload).encode(), headers=headers(key))
    result = {'ok': False, 'model': model, 'ttft_s': None, 'total_s': None,
              'decode_window_s': None, 'decode_tps': None, 'wall_tps': None,
              'completion_tokens': None, 'reasoning_tokens': None, 'prompt_tokens': None,
              'chunks': 0, 'chars': 0, 'finish_reason': None, 'provider': None,
              'error': None}
    start = time.perf_counter()
    first = last = None
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as response:
            for raw in response:
                line = raw.decode('utf-8', 'replace').strip()
                if not line.startswith('data:'):
                    continue
                data = line[5:].strip()
                if data == '[DONE]':
                    break
                try:
                    event = json.loads(data)
                except ValueError:
                    continue
                if isinstance(event, dict) and event.get('usage'):
                    usage = event['usage']
                    result['completion_tokens'] = usage.get('completion_tokens')
                    result['prompt_tokens'] = usage.get('prompt_tokens')
                    details = usage.get('completion_tokens_details') or {}
                    result['reasoning_tokens'] = details.get('reasoning_tokens')
                if isinstance(event, dict) and event.get('provider'):
                    result['provider'] = event['provider']
                for choice in event.get('choices', []) if isinstance(event, dict) else []:
                    if choice.get('finish_reason'):
                        result['finish_reason'] = choice['finish_reason']
                    delta = choice.get('delta') or {}
                    text = delta.get('content') or delta.get('reasoning') or delta.get('reasoning_content') or ''
                    if not text:
                        continue
                    now = time.perf_counter()
                    if first is None:
                        first = now
                        result['ttft_s'] = round(now - start, 3)
                    last = now
                    result['chunks'] += 1
                    result['chars'] += len(text)
    except urllib.error.HTTPError as exc:
        detail = exc.read(500).decode('utf-8', 'replace').replace(key, '[REDACTED]')
        result['error'] = 'HTTP %d: %s' % (exc.code, detail[:200])
    except Exception as exc:
        result['error'] = type(exc).__name__ + ': ' + str(exc).replace(key, '[REDACTED]')
    result['total_s'] = round(time.perf_counter() - start, 3)
    tokens = result['completion_tokens']
    if first is not None and last is not None and last > first:
        result['decode_window_s'] = round(last - first, 3)
        if isinstance(tokens, int) and tokens > 1:
            result['decode_tps'] = round((tokens - 1) / (last - first), 2)
    if isinstance(tokens, int) and tokens > 0 and result['total_s']:
        result['wall_tps'] = round(tokens / result['total_s'], 2)
        result['ok'] = True
    elif not result['error']:
        result['error'] = 'empty completion (0 tokens)'
    return result


def run_model(key, model, samples, max_attempts, max_tokens, timeout_s, pause_s):
    attempts = []
    while len([item for item in attempts if item['ok']]) < samples and len(attempts) < max_attempts:
        result = stream_once(key, model, PROMPT, max_tokens, timeout_s)
        result['attempt'] = len(attempts) + 1
        attempts.append(result)
        print(json.dumps({'model': model, 'attempt': result['attempt'], 'ok': result['ok'],
                          'ttft_s': result['ttft_s'], 'wall_s': result['total_s'],
                          'completion_tokens': result['completion_tokens'],
                          'reasoning_tokens': result['reasoning_tokens'],
                          'decode_tps': result['decode_tps'], 'wall_tps': result['wall_tps'],
                          'provider': result['provider'], 'status': result['error'] or 'ok'},
                         ensure_ascii=True), flush=True)
        if not result['ok'] and result['error'] and result['error'].startswith('HTTP 429'):
            time.sleep(max(pause_s, 10.0))
        else:
            time.sleep(pause_s)
    ok = [item for item in attempts if item['ok']]

    def median(field):
        values = [item[field] for item in ok if isinstance(item.get(field), (int, float))]
        return round(statistics.median(values), 2) if values else None

    def spread(field, pick):
        values = [item[field] for item in ok if isinstance(item.get(field), (int, float))]
        return round(pick(values), 2) if values else None

    errors = {}
    for item in attempts:
        if not item['ok']:
            errors[item['error']] = errors.get(item['error'], 0) + 1
    return {
        'model': model,
        'requested_samples': samples,
        'ok_samples': len(ok),
        'attempts': len(attempts),
        'ttft_s_median': median('ttft_s'),
        'decode_tps_median': median('decode_tps'),
        'decode_tps_min': spread('decode_tps', min),
        'decode_tps_max': spread('decode_tps', max),
        'wall_tps_median': median('wall_tps'),
        'total_s_median': median('total_s'),
        'completion_tokens_median': median('completion_tokens'),
        'reasoning_tokens_median': median('reasoning_tokens'),
        'providers': sorted(set(str(item['provider']) for item in ok)),
        'finish_reasons': sorted(set(str(item['finish_reason']) for item in ok)),
        'errors': errors,
        'detail': attempts,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--models', default=','.join(DEFAULT_MODELS))
    parser.add_argument('--samples', type=int, default=3)
    parser.add_argument('--max-attempts', type=int, default=8)
    parser.add_argument('--max-tokens', type=int, default=4096)
    parser.add_argument('--timeout', type=float, default=300.0)
    parser.add_argument('--pause', type=float, default=2.0)
    parser.add_argument('--skip-model-check', action='store_true')
    parser.add_argument('--out-dir', default=str(OUT))
    args = parser.parse_args()

    key = os.environ.get('OPENROUTER_API_KEY') or sys.stdin.readline().strip()
    if not key:
        raise SystemExit('Missing API key: set OPENROUTER_API_KEY or pipe it on stdin')
    models = [item.strip() for item in args.models.split(',') if item.strip()]
    available = None
    if not args.skip_model_check:
        available = list_models(key)
        for model in models:
            if model not in available:
                print('WARN model not in /models list: ' + model, file=sys.stderr)

    summaries = []
    out_dir = pathlib.Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    def write_report():
        report = {
            'timestamp_utc': datetime.datetime.now(datetime.timezone.utc).isoformat(),
            'kind': 'openrouter streaming token-generation speed benchmark',
            'endpoint': BASE + '/chat/completions',
            'prompt': PROMPT,
            'prompt_sha256': hashlib.sha256(PROMPT.encode()).hexdigest(),
            'samples_requested': args.samples,
            'max_tokens': args.max_tokens,
            'models_available': available,
            'summaries': summaries,
        }
        (out_dir / 'results.json').write_text(
            json.dumps(report, ensure_ascii=False, indent=2).replace(key, '[REDACTED]'), encoding='utf-8')

    for model in models:
        summary = run_model(key, model, args.samples, args.max_attempts, args.max_tokens,
                            args.timeout, args.pause)
        summaries.append(summary)
        headline = {field: summary[field] for field in
                    ['model', 'ok_samples', 'attempts', 'ttft_s_median', 'decode_tps_median',
                     'decode_tps_min', 'decode_tps_max', 'wall_tps_median', 'completion_tokens_median',
                     'providers', 'errors']}
        print('SUMMARY ' + json.dumps(headline, ensure_ascii=True), flush=True)
        write_report()

    print('wrote ' + str(out_dir / 'results.json'))


if __name__ == '__main__':
    main()

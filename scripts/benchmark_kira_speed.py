"""Measure KiraAI chat-completions token-generation throughput.

Streaming is unusable for timing through this gateway (events arrive in
buffered bursts and usage is not reported on streams), so throughput uses
non-streaming calls: usage.completion_tokens divided by wall time. The
injected system prompt (~4k tokens) is included in every request, so the
reported rate covers queueing + prefill + decode.

Credential is read from KIRA_API_KEY or stdin, never saved or logged.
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

BASE = 'https://kiraai.vn/api/v1'
OUT = pathlib.Path('artifacts/benchmarks/kira-model-speed')
DEFAULT_MODELS = ['qwen3.8-flash-free', 'mimo-v2.5-free', 'glm-5.3-free']
PROMPT = ('Output the integers from 1 to 120, each on its own line, in ascending '
          'order. Output nothing else: no commentary, no markdown, no code fence.')


def headers(key):
    return {
        'Authorization': 'Bearer ' + key,
        'Content-Type': 'application/json',
        'User-Agent': 'WindAgent-API-Speed-Benchmark/1.0',
    }


def list_models(key):
    req = urllib.request.Request(BASE + '/models', headers=headers(key))
    try:
        with urllib.request.urlopen(req, timeout=60) as response:
            data = json.load(response)
        items = data.get('data') if isinstance(data, dict) else data
        return sorted(str(item.get('id')) for item in items or [])
    except Exception as exc:
        return ['ERROR ' + type(exc).__name__ + ': ' + str(exc).replace(key, '[REDACTED]')]


def call_once(key, model, prompt, max_tokens, timeout_s):
    payload = {
        'model': model,
        'messages': [{'role': 'user', 'content': prompt}],
        'max_tokens': max_tokens,
        'temperature': 0,
        'stream': False,
    }
    req = urllib.request.Request(BASE + '/chat/completions', data=json.dumps(payload).encode(), headers=headers(key))
    result = {'ok': False, 'model': model, 'wall_s': None, 'completion_tokens': None,
              'prompt_tokens': None, 'chars': 0, 'finish_reason': None,
              'tps': None, 'error': None}
    start = time.perf_counter()
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as response:
            data = json.loads(response.read().decode('utf-8', 'replace'))
        result['wall_s'] = round(time.perf_counter() - start, 3)
        choice = (data.get('choices') or [{}])[0]
        message = choice.get('message') or {}
        usage = data.get('usage') or {}
        content = str(message.get('content') or '')
        result['completion_tokens'] = usage.get('completion_tokens')
        result['prompt_tokens'] = usage.get('prompt_tokens')
        result['chars'] = len(content)
        result['finish_reason'] = choice.get('finish_reason')
        tokens = result['completion_tokens']
        if isinstance(tokens, int) and tokens > 0 and result['wall_s'] > 0:
            result['tps'] = round(tokens / result['wall_s'], 2)
            result['ok'] = True
        else:
            result['error'] = 'empty completion (0 tokens)'
    except urllib.error.HTTPError as exc:
        result['wall_s'] = round(time.perf_counter() - start, 3)
        result['error'] = 'HTTP ' + str(exc.code)
        exc.read(2000)
    except Exception as exc:
        result['wall_s'] = round(time.perf_counter() - start, 3)
        result['error'] = type(exc).__name__ + ': ' + str(exc).replace(key, '[REDACTED]')
    return result


def run_model(key, model, samples, max_attempts, max_tokens, timeout_s, pause_s):
    attempts = []
    while len([item for item in attempts if item['ok']]) < samples and len(attempts) < max_attempts:
        result = call_once(key, model, PROMPT, max_tokens, timeout_s)
        result['attempt'] = len(attempts) + 1
        attempts.append(result)
        status = 'ok' if result['ok'] else result['error']
        print(json.dumps({'model': model, 'attempt': result['attempt'], 'ok': result['ok'],
                          'wall_s': result['wall_s'], 'completion_tokens': result['completion_tokens'],
                          'tps': result['tps'], 'status': status}, ensure_ascii=True), flush=True)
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
        'tps_median': median('tps'),
        'tps_min': spread('tps', min),
        'tps_max': spread('tps', max),
        'wall_s_median': median('wall_s'),
        'completion_tokens_median': median('completion_tokens'),
        'prompt_tokens_median': median('prompt_tokens'),
        'chars_median': median('chars'),
        'finish_reasons': sorted(set(str(item['finish_reason']) for item in ok)),
        'errors': errors,
        'detail': attempts,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--models', default=','.join(DEFAULT_MODELS))
    parser.add_argument('--samples', type=int, default=5)
    parser.add_argument('--max-attempts', type=int, default=10)
    parser.add_argument('--max-tokens', type=int, default=800)
    parser.add_argument('--timeout', type=float, default=150.0)
    parser.add_argument('--pause', type=float, default=2.0)
    parser.add_argument('--skip-model-check', action='store_true')
    parser.add_argument('--out-dir', default=str(OUT))
    args = parser.parse_args()

    key = os.environ.get('KIRA_API_KEY') or sys.stdin.readline().strip()
    if not key:
        raise SystemExit('Missing API key: set KIRA_API_KEY or pipe it on stdin')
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
            'kind': 'kiraai non-streaming token-generation throughput benchmark',
            'method': 'completion_tokens from usage / wall time; includes queue + prefill + decode',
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
                    ['model', 'ok_samples', 'attempts', 'tps_median', 'tps_min', 'tps_max',
                     'completion_tokens_median', 'wall_s_median', 'errors']}
        print('SUMMARY ' + json.dumps(headline, ensure_ascii=True), flush=True)
        write_report()

    print('wrote ' + str(out_dir / 'results.json'))


if __name__ == '__main__':
    main()

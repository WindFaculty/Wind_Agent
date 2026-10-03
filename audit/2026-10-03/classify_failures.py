import re, os, sys, json, collections

# The Windows console defaults to cp1252, which cannot encode the Unicode in
# Rust panic messages (e.g. '●'). Dying inside print() means the script never
# reaches the json.dump() below, so failures_classified.json would be the
# leftover output of an older run -- an artifact nobody can regenerate.
try:
    sys.stdout.reconfigure(encoding='utf-8')
except (AttributeError, OSError):
    pass

base = os.path.dirname(os.path.abspath(__file__))
lines = open(os.path.join(base, 'rust_remaining.log'), encoding='utf-8', errors='replace').read().splitlines()

NOISE = 'wind-runtime integration capability='
cur = None
tests = []
i = 0
while i < len(lines):
    l = lines[i]
    m = re.match(r'\s*Running\s+(?:unittests\s+)?(\S+)\s+\(', l)
    if m:
        cur = m.group(1)
    elif l.strip().startswith('Doc-tests'):
        cur = l.strip()[10:].strip()
    elif l.startswith('---- ') and ' stdout ----' in l:
        name = l[5:].split(' stdout ----')[0].strip()
        body = []
        j = i + 1
        while j < len(lines) and not lines[j].startswith('---- ') and not lines[j].startswith('failures:'):
            body.append(lines[j]); j += 1
        core = [b.rstrip() for b in body if NOISE not in b]
        msg = []
        for k, b in enumerate(core):
            if 'panicked at' in b:
                # cat dong hien tai + 3 dong tiep theo lam noi dung
                msg = core[k:k + 4]
                break
        if not msg:
            msg = core[:4]
        tests.append({'target': cur, 'test': name,
                      'msg': ' ~ '.join(x.strip() for x in msg if x.strip())})
        i = j
        continue
    i += 1

# rut message that, bo 'thread ... panicked at <file>:<line>:<col>:'
def sig(t):
    m = t['msg']
    m = re.sub(r"thread '[^']*' \(\d+\) panicked at [^:]*:\d+:\d+:\s*", '', m)
    m = re.sub(r'thread \'[^\']*\' \(\d+\) panicked at [^:]*:\d+:\d+:\s*', '', m)
    return m.strip()[:150]

cnt = collections.Counter(sig(t) for t in tests)
print('=== %d FAIL, %d KHAC NGUYEN NHAN KHAC NHAU ===' % (len(tests), len(cnt)))
print()
for k, v in cnt.most_common():
    print('  [%2d] %s' % (v, k))
print()
print('=== NHOM THEO TEN GIONG NHAT ===')
groups = collections.defaultdict(list)
for t in tests:
    groups[sig(t)].append(t)
for k, v in sorted(groups.items(), key=lambda x: -len(x[1])):
    print('\n##### (%d) %s' % (len(v), k))
    for t in v:
        print('    %-34s %s' % (os.path.basename(t['target']), t['test'][:70]))

json.dump(tests, open(os.path.join(base, 'failures_classified.json'), 'w', encoding='utf-8'),
          indent=1, ensure_ascii=False)
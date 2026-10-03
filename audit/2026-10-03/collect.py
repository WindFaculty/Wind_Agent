"""Read-only repository inventory and logged audit commands."""
import collections, datetime, json, os, pathlib, platform, re, subprocess, sys, time, tomllib
sys.stdout.reconfigure(encoding='utf-8', errors='replace')
ROOT = pathlib.Path(__file__).resolve().parents[2]
OUT = pathlib.Path(__file__).resolve().parent
def write(name, value):
    (OUT / name).write_text(json.dumps(value, ensure_ascii=False, indent=2), encoding='utf-8')
def git(*args):
    return subprocess.check_output(['rtk', 'proxy', 'git', *args], cwd=ROOT, text=True, encoding='utf-8', errors='replace').strip()
if len(sys.argv) > 1:
    label, *args = sys.argv[1:]
    start = time.time()
    with (OUT / (label + '.log')).open('w', encoding='utf-8') as log:
        try:
            proc = subprocess.run(['rtk', 'proxy', *args], cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, timeout=1800)
            code = proc.returncode
        except (OSError, subprocess.TimeoutExpired) as exc:
            log.write('\nAUDIT_RUNNER_ERROR: ' + str(exc))
            code = 124 if isinstance(exc, subprocess.TimeoutExpired) else 127
    output = (OUT / (label + '.log')).read_text(encoding='utf-8', errors='replace')
    summaries = re.findall(r'test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out', output)
    totals = {k: sum(int(row[i + 1]) for row in summaries) for i,k in enumerate(['passed','failed','ignored','measured','filtered_out'])}
    result = dict(label=label, command=['rtk','proxy',*args], exit_code=code, seconds=round(time.time()-start,2), log=label+'.log', test_summaries=summaries, test_totals=totals)
    write(label + '.result.json', result)
    print(json.dumps(result,ensure_ascii=False))
    print('\n'.join(output.splitlines()[-35:]))
    sys.exit(code)
files = git('ls-files').splitlines()
workspace = tomllib.loads((ROOT/'Cargo.toml').read_text(encoding='utf-8'))
packages = []
for path in workspace['workspace']['members']:
    cargo = tomllib.loads((ROOT/path/'Cargo.toml').read_text(encoding='utf-8'))
    srcs = [p for p in files if p.startswith(path+'/') and p.endswith('.rs')]
    packages.append(dict(path=path,name=cargo['package']['name'],dependencies=sorted(cargo.get('dependencies',{})), dev_dependencies=sorted(cargo.get('dev-dependencies',{})), features=cargo.get('features',{}), tests=cargo.get('test',[]), bins=cargo.get('bin',[]), source_files=len(srcs)))
extensions = collections.Counter(pathlib.Path(f).suffix or '(none)' for f in files)
langs = {}
markers = collections.Counter()
for ext in ['.rs','.py','.ts','.tsx','.ps1','.sql','.js']:
    paths = [f for f in files if f.endswith(ext)]
    texts = [(ROOT/f).read_text(encoding='utf-8-sig', errors='replace') for f in paths if (ROOT/f).is_file()]
    langs[ext] = dict(files=len(paths),physical_lines=sum(len(t.splitlines()) for t in texts))
    for t in texts:
        markers.update(re.findall(r'\b(?:TODO|FIXME|HACK|XXX)\b',t))
lock = tomllib.loads((ROOT/'Cargo.lock').read_text(encoding='utf-8'))
names=collections.defaultdict(list)
for p in lock['package']: names[p['name']].append(p['version'])
inventory=dict(repository=str(ROOT),head=git('rev-parse','HEAD'),branch=git('branch','--show-current'),commit_date=git('show','-s','--format=%cI','HEAD'),initial_status='?? .claude/settings.local.json',os=platform.platform(),architecture=platform.machine(),tracked_files=len(files),extensions=dict(extensions),languages=langs,markers=dict(markers),workspace_packages=len(packages),packages=packages,capability_manifests=[f for f in files if f.endswith('CAPABILITY.toml')],migrations=[f for f in files if f.startswith('migrations/') and f.endswith('.sql')],test_attributes=sum(len(re.findall(r'#\[(?:tokio::)?test\]',(ROOT/f).read_text(encoding='utf-8',errors='replace'))) for f in files if f.endswith('.rs')),lock_packages=len(lock['package']),duplicate_versions={k:v for k,v in names.items() if len(v)>1},recent_commits=git('log','-15','--format=%h|%cI|%s').splitlines(),tracked_top_level=dict(collections.Counter(f.split('/')[0] if '/' in f else '(root files)' for f in files)),method='git ls-files at snapshot; physical lines include blanks/comments; test_attributes is lexical occurrences, NOT executed tests; Cargo.lock entries include workspace packages and platform/optional transitive dependencies.')
write('inventory.json',inventory)
print(json.dumps({k:v for k,v in inventory.items() if k not in ['packages','duplicate_versions','recent_commits','extensions']},ensure_ascii=False,indent=2))

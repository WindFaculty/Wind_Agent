import collections,json,pathlib,re,sqlite3,subprocess,sys,tomllib
sys.stdout.reconfigure(encoding='utf-8')
base=pathlib.Path(__file__).resolve().parent; root=base.parents[1]
inventory=json.loads((base/'inventory.json').read_text(encoding='utf-8'))
files=subprocess.check_output(['rtk','proxy','git','ls-files'],cwd=root,text=True,encoding='utf-8').splitlines()
proc=subprocess.run(['rtk','proxy','cargo','metadata','--no-deps','--locked','--offline','--format-version','1'],cwd=root,capture_output=True,text=True,encoding='utf-8')
metadata=json.loads(proc.stdout) if proc.returncode==0 else {}
(base/'cargo_metadata.json').write_text(proc.stdout,encoding='utf-8')
packages=metadata.get('packages',[])
names={p['name'] for p in packages}; graph={p['name']:[d['name'] for d in p['dependencies'] if d['name'] in names and d['kind'] is None] for p in packages}
cycles=[]
def visit(node,stack):
    if node in stack: cycles.append(stack[stack.index(node):]+[node]); return
    for n in graph.get(node,[]): visit(n,stack+[node])
for node in graph: visit(node,[])
db=sqlite3.connect(':memory:'); db.execute('PRAGMA foreign_keys=ON')
schema_runs=[]
for f in inventory['migrations']:
    try: db.executescript((root/f).read_text(encoding='utf-8')); schema_runs.append(dict(file=f,status='PASS'))
    except sqlite3.Error as e: schema_runs.append(dict(file=f,status='FAIL',error=str(e))); break
tables=[r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
indexes=[r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='index' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
missing_links=[]; link_count=0; docs_count=0
for f in files:
    if not f.endswith('.md'): continue
    docs_count+=1; t=(root/f).read_text(encoding='utf-8',errors='replace')
    for match in re.finditer(r'\[[^\]]*\]\(([^)]+)\)',t):
        target=match.group(1).strip().strip('<>'); target=target.split(' "')[0]
        if re.match(r'^(?:\w+:|#)',target): continue
        target=target.split('#')[0]
        if not target: continue
        link_count+=1
        if not (root/f).parent.joinpath(target).exists(): missing_links.append(dict(file=f,line=t[:match.start()].count('\n')+1,target=target))
targets=[dict(package=p['name'],name=t['name'],kind=t['kind'],required_features=t.get('required-features',[]),src_path=str(pathlib.Path(t['src_path']).relative_to(root)).replace('\\','/')) for p in packages for t in p['targets']]
data=dict(metadata_exit=proc.returncode,internal_dependency_graph=graph,cycles=cycles,targets=targets,target_kind_counts=dict(collections.Counter(k for t in targets for k in t['kind'])),migration_dry_run=schema_runs,main_tables=tables,main_indexes=indexes,main_table_count=len(tables),main_explicit_index_count=len(indexes),markdown_files_scanned=docs_count,local_link_occurrences=link_count,missing_links=missing_links,missing_link_occurrences=len(missing_links),method='Cargo metadata --no-deps for workspace targets; only normal internal declared dependencies in graph; SQL applied to in-memory sqlite3 (not production), excludes schema_versions created by Rust migration runner; Markdown link parser scans inline local links, excludes anchors and URI schemes; missing path does not validate anchor contents.')
(base/'extra_inventory.json').write_text(json.dumps(data,ensure_ascii=False,indent=2),encoding='utf-8')
print(json.dumps({k:v for k,v in data.items() if k not in ['targets','internal_dependency_graph','missing_links','main_indexes']},ensure_ascii=False,indent=2))
print(json.dumps(missing_links[:15],ensure_ascii=False,indent=2))

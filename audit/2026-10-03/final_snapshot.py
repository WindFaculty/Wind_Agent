from pathlib import Path
import subprocess
import json
import sys
sys.stdout.reconfigure(encoding='utf-8')
root=Path(__file__).resolve().parents[2]
out=Path(__file__).resolve().parent
def git(*args):
    p=subprocess.run(['rtk','proxy','git',*args],cwd=root,capture_output=True,text=True,encoding='utf-8',errors='replace')
    if p.returncode: raise RuntimeError(p.stderr)
    return p.stdout.strip()
old=json.loads((out/'inventory.json').read_text(encoding='utf-8'))
snapshot={'initial_head':old['head'],'final_head':git('rev-parse','HEAD'),'branch':git('branch','--show-current'),'status':git('status','--short'),'diff_stat':git('diff','--stat'),'latest_commit':git('log','-1','--format=%h|%cI|%s'),'report_ignored':git('check-ignore','-v','project_analysis.html')}
(out/'final_snapshot.json').write_text(json.dumps(snapshot,ensure_ascii=False,indent=2),encoding='utf-8')
files={e['path'] for c in json.loads((out/'merged_claims.json').read_text(encoding='utf-8')) for e in c['evidence']}
evidence={}
for file in sorted(files):
    p=subprocess.run(['rtk','proxy','git','show',old['head']+':'+file],cwd=root,capture_output=True,text=True,encoding='utf-8',errors='replace')
    if p.returncode==0: evidence[file]={'version':old['head'],'lines':p.stdout.splitlines()}
    else: evidence[file]={'version':'worktree audit read; not in initial commit','lines':(root/file).read_text(encoding='utf-8-sig',errors='replace').splitlines()}
(out/'source_snapshot.json').write_text(json.dumps(evidence,ensure_ascii=False),encoding='utf-8')
print(json.dumps({k:v for k,v in snapshot.items() if k!='status'},ensure_ascii=False,indent=2))

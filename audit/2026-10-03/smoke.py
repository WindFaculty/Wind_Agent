"""Exercise direct CLI chat in an isolated scripted workspace, never the user's DB."""
import json,os,pathlib,shutil,sqlite3,subprocess,sys,time
sys.stdout.reconfigure(encoding='utf-8')
base=pathlib.Path(__file__).resolve().parent; root=base.parents[1]
workspace=base/'smoke_workspace'; (workspace/'config').mkdir(parents=True,exist_ok=True)
for name in ['wind.toml','providers.toml']:
    shutil.copyfile(root/'config'/name,workspace/'config'/name)
env={k:v for k,v in os.environ.items() if not k.startswith('WIND_')}
cmd=['rtk','proxy',str(root/'target/debug/wind.exe'),'--workspace',str(workspace),'--json','chat']
start=time.time()
proc=subprocess.run(cmd,input='Audit isolated scripted chat\n/exit\n',env=env,cwd=workspace,capture_output=True,text=True,encoding='utf-8',errors='replace',timeout=60)
(base/'chat_smoke.log').write_text(proc.stdout+'\nSTDERR\n'+proc.stderr,encoding='utf-8')
dbpath=workspace/'.wind/state/wind.db'
db=sqlite3.connect(dbpath.as_uri()+'?mode=ro',uri=True)
version=db.execute('SELECT max(version) FROM schema_versions').fetchone()[0]
states=db.execute('SELECT state,count(*) FROM turns GROUP BY state').fetchall()
events=db.execute('SELECT event_type,count(*) FROM events GROUP BY event_type').fetchall() if any(row[1]=='event_type' for row in db.execute('pragma table_info(events)')) else []
result=dict(command=cmd,exit_code=proc.returncode,seconds=round(time.time()-start,2),workspace=str(workspace.relative_to(root)),schema_version=version,turn_states=states,event_types=events,scope='Direct CLI -> in-process runtime -> scripted provider -> durable turn. No live provider/tool side effects, no GUI interaction. Production workspace untouched.')
(base/'chat_smoke.result.json').write_text(json.dumps(result,ensure_ascii=False,indent=2),encoding='utf-8')
print(json.dumps(result,ensure_ascii=False,indent=2)); print(proc.stdout[-4000:]); print(proc.stderr[-1500:])
sys.exit(proc.returncode)

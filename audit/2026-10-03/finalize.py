from pathlib import Path
from datetime import datetime, timezone
import argparse
import hashlib
import json
import subprocess
import sys
sys.stdout.reconfigure(encoding='utf-8')
parser=argparse.ArgumentParser()
parser.add_argument('--root-shell-count',type=int,required=True)
args=parser.parse_args()
root=Path(__file__).resolve().parents[2]
folder=Path(__file__).resolve().parent
def read(n):return json.loads((folder/n).read_text(encoding='utf-8'))
def git(*args):
    result=subprocess.run(['rtk','proxy','git',*args],cwd=root,capture_output=True,text=True,encoding='utf-8',errors='replace')
    assert result.returncode==0,result.stderr
    return result.stdout.strip()
manifest=read('report_manifest.json')
head=git('rev-parse','HEAD');branch=git('branch','--show-current')
assert head==manifest['current_head'],'HEAD changed again; refresh report snapshot before finalizing'
assert branch==manifest['branch']
validation=read('report_validation.json');assert validation['structural_validation']=='PASS'
agent_counts={'root':args.root_shell_count,'apps_services':read('apps_services.json')['execution_metrics']['shell_exec_command_calls'],'runtime_agent':read('runtime_agent.json')['command_count'],'integrations_quality':read('integrations_quality.json')['shell_commands_executed']}
print('Agent count fields:',json.dumps(agent_counts))
manifest['commands_executed']=sum(agent_counts.values())
manifest['command_count_method']='Shell exec_command invocations, including failures; excludes nested subprocesses, polling, apply_patch and browser calls.'
manifest['command_counts_by_agent']=agent_counts
manifest['final_checked_utc']=datetime.now(timezone.utc).isoformat()
manifest['latest_status']=git('status','--short')
report_path=root/'project_analysis.html'
report=report_path.read_text(encoding='utf-8')
summary='<p id="final-audit-metrics">Final audit verification: current HEAD '+head+'; evidence baseline '+manifest['head']+'; agents4; content-inspected files'+str(manifest['files_inspected'])+'; shell invocations'+str(manifest['commands_executed'])+'; observed tests2788/62/17/2867 (pass/fail/ignored/total); critical blockers3; unverified areas11. Latest changed worktree and browser visual layout remain NOT_VERIFIED. See audit/2026-10-03/report_manifest.json and report_validation.json.</p>'
report=report.replace('<footer>',summary+'<footer>',1)
report_path.write_text(report,encoding='utf-8')
check=subprocess.run(['rtk','proxy','python',str(folder/'validate_report.py')],cwd=root,capture_output=True,text=True,encoding='utf-8',errors='replace')
assert check.returncode==0,check.stderr
manifest['bytes']=report_path.stat().st_size
manifest['report_sha256']=hashlib.sha256((root/'project_analysis.html').read_bytes()).hexdigest()
(folder/'report_manifest.json').write_text(json.dumps(manifest,ensure_ascii=False,indent=2),encoding='utf-8')
print(json.dumps({k:v for k,v in manifest.items() if k not in ('files','latest_status')},ensure_ascii=False,indent=2))

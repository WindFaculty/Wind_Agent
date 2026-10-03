import json,pathlib,sys
sys.stdout.reconfigure(encoding='utf-8')
base=pathlib.Path(__file__).resolve().parent
for p in base.glob('*.json'):
    if p.name not in ('runtime_agent.json','apps_services.json','integrations_quality.json'): continue
    data=json.loads(p.read_text(encoding='utf-8'))
    print('\n'+p.name+' '+str(list(data)))
    for c in data.get('claims',data.get('findings',[])):
        print(c.get('id','?')+' | '+c.get('claim',c.get('title','?')))
        if 'file' in c: print('  '+c['file']+':'+str(c['start'])+'-'+str(c['end']))
        for e in c.get('evidence',[]):
            print('  '+str(e) if isinstance(e,str) else '  '+e.get('path',e.get('file','?'))+':'+str(e.get('start','?'))+'-'+str(e.get('end','?')))

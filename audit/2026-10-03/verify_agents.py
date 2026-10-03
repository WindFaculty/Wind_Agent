import json,pathlib,sys
sys.stdout.reconfigure(encoding='utf-8')
base=pathlib.Path(__file__).resolve().parent
root=base.parents[1]
all_claims=[]
for name in ['apps_services','integrations_quality','runtime_agent']:
    p=base/(name+'.json')
    if not p.exists(): continue
    data=json.loads(p.read_text(encoding='utf-8'))
    for c in data.get('claims',data.get('findings',[])):
        if 'file' in c: ev=[dict(path=c['file'],start=c['start'],end=c['end'])]
        else:
            ev=c.get('evidence',[])
            if isinstance(ev,dict): ev=[ev]
            ev=[dict(path=e.get('path',e.get('file')), start=e.get('start',e.get('start_line')), end=e.get('end',e.get('end_line'))) for e in ev]
        all_claims.append(dict(id=c['id'],claim=c['claim'],status=c.get('status','IMPLEMENTED'),confidence=c.get('confidence','HIGH'),severity=c.get('severity','Informational'),evidence=ev,owner=name))
(base/'merged_claims.json').write_text(json.dumps(all_claims,ensure_ascii=False,indent=2),encoding='utf-8')
selected = sys.argv[1:]
ledger_file=base/'parent_reads.json'
ledger=json.loads(ledger_file.read_text(encoding='utf-8')) if ledger_file.exists() else []
for c in all_claims:
    if selected and not any(c['id']==s or (s.endswith('*') and c['id'].startswith(s[:-1])) for s in selected): continue
    print('\n'+c['id']+' '+c['claim'])
    for ev in c['evidence']:
        path=ev['path']; lines=(root/path).read_text(encoding='utf-8-sig').splitlines()
        start,end=ev['start'],min(ev['end'],len(lines))
        print('### '+path+':'+str(start)+'-'+str(end))
        print('\n'.join(str(i+1)+': '+lines[i] for i in range(start-1,end)))
        ledger.append(dict(path=path,start=start,end=end,claim=c['id']))
ledger_file.write_text(json.dumps(ledger,ensure_ascii=False,indent=2),encoding='utf-8')

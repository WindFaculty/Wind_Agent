"""Open selected source ranges and retain a ledger of parent verification."""
import json, pathlib, sys
sys.stdout.reconfigure(encoding='utf-8', errors='replace')
root = pathlib.Path(__file__).resolve().parents[2]
out = pathlib.Path(__file__).resolve().parent
ledger_file = out/'parent_reads.json'
ledger = json.loads(ledger_file.read_text(encoding='utf-8')) if ledger_file.exists() else []
for spec in sys.argv[1:]:
    parts = spec.rsplit(':',2)
    path,start,end = parts if len(parts)==3 else (spec,'1','100000')
    if not (root/path).exists():
        print('NOT_OPENED missing path: '+path)
        continue
    lines=(root/path).read_text(encoding='utf-8-sig').splitlines()
    start,end=int(start),min(int(end),len(lines))
    print('\n### '+path+':'+str(start)+'-'+str(end))
    print('\n'.join(f'{i+1}: {lines[i]}' for i in range(start-1,end)))
    ledger.append(dict(path=path,start=start,end=end))
    ledger_file.write_text(json.dumps(ledger,ensure_ascii=False,indent=2),encoding='utf-8')
ledger_file.write_text(json.dumps(ledger,ensure_ascii=False,indent=2),encoding='utf-8')

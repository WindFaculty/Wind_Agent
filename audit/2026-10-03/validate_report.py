from pathlib import Path
from html.parser import HTMLParser
from collections import Counter
import json
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
sys.stdout.reconfigure(encoding='utf-8')
root=Path(__file__).resolve().parents[2]
folder=Path(__file__).resolve().parent
raw=(root/'project_analysis.html').read_text(encoding='utf-8')
class ReportParser(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.ids=[]; self.links=[]; self.sections=0; self.figures=0; self.stack=[]; self.errors=[]; self.rows=0
    def handle_starttag(self,tag,attrs):
        a=dict(attrs)
        if 'id' in a:self.ids.append(a['id'])
        if tag=='a':self.links.append(a.get('href',''))
        self.sections+=tag=='section'; self.figures+=tag=='figure'; self.rows+=tag=='tr'
        if tag not in ('meta','input','br','hr','img','link','path','rect'):
            self.stack.append(tag)
    def handle_endtag(self,tag):
        if tag in ('path','rect'):return
        if not self.stack or self.stack[-1]!=tag:self.errors.append((tag,self.stack[-3:]))
        else:self.stack.pop()
parser=ReportParser();parser.feed(raw)
duplicates=[k for k,v in Counter(parser.ids).items() if v>1]
missing_anchors=[x for x in parser.links if x.startswith('#') and x[1:] not in parser.ids]
missing_files=[x for x in parser.links if x and not x.startswith(('#','http','mailto:')) and not (root/x).exists()]
sources=re.findall(r'<pre class="mermaid-source">(.*?)</pre>',raw,re.S)
from html import unescape
for s in sources:
    s=unescape(s)
    assert s.startswith('flowchart LR\n')
    nodes=set(re.findall(r'^  (N\d+)\["[^"\n]+"\]$',s,re.M))
    edges=re.findall(r'^  (N\d+) --> (N\d+)$',s,re.M)
    assert nodes and edges and all(a in nodes and b in nodes for a,b in edges)
for svg in re.findall(r'<svg\b.*?</svg>',raw,re.S):ET.fromstring(svg)
js=subprocess.run(['rtk','proxy','node','--check',str(folder/'report.js')],capture_output=True,text=True)
secret_patterns=[r'sk-or-v1-[A-Za-z0-9]{24,}',r'sk-[A-Za-z0-9]{40,}',r'-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----',r'ghp_[A-Za-z0-9]{30,}']
secrets=[pattern for pattern in secret_patterns if re.search(pattern,raw)]
assert parser.sections==32 and parser.figures==6 and len(sources)==6
assert not duplicates and not missing_anchors and not missing_files, (duplicates,missing_anchors,missing_files)
assert not parser.errors and not parser.stack,(parser.errors,parser.stack)
assert js.returncode==0 and not secrets
assert raw.endswith('</body></html>')
validation={'structural_validation':'PASS','sections':parser.sections,'figures':parser.figures,'mermaid_sources':len(sources),'mermaid_validation':'Simple flowchart subset syntax/node-edge references checked; Mermaid engine not executed','svg_xml_validation':'PASS','duplicate_ids':duplicates,'missing_anchors':missing_anchors,'missing_linked_files':missing_files,'javascript_syntax':'PASS node --check','offline_dependencies':'Embedded CSS, JS, SVG and Mermaid source; no external runtime assets','secret_pattern_scan':'PASS scoped known credential/private-key patterns; not universal certification','content_complete':'PASS footer and document close present','browser_visual_validation':'NOT_VERIFIED','browser_blocker':'Browser security URL policy rejected file:///D:/code_ca_nhan/WindAgent/project_analysis.html. No workaround or alternate browser attempted.','responsive_validation':'Media-query breakpoints inspected; actual viewport visual verification NOT_VERIFIED','observed_tests':'2788 passed / 62 failed / 17 ignored / 2867 observed; incomplete suite; earlier execution snapshot'}
(folder/'report_validation.json').write_text(json.dumps(validation,ensure_ascii=False,indent=2),encoding='utf-8')
print(json.dumps(validation,ensure_ascii=False,indent=2))

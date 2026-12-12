"""Check the two program-only graders using known-good, hand-written Hooks.
Never included in rankings. watch/pipe need no credentials; journal uses real source turns only.
"""
import argparse
import json
from pathlib import Path

import cases
from observe import Observed
from run import PROFILE, Trial, sidecar

WATCH = r"""const fs=require('node:fs'), path=require('node:path');
const file=path.join(process.env.PI_N_PROJECT,process.argv[2]+'.jsonl');
let sent=0;
async function next(){
  const lines=fs.readFileSync(file,'utf8').split('\n');
  while(sent < lines.length-1) {
    const response=await fetch(process.env.PI_N_HOOK_URL,{method:'POST',
      headers:{'Content-Type':'application/json',Authorization:'Bearer '+process.env.PI_N_HOOK_TOKEN},body:lines[sent]});
    if (!response.ok) throw Error('not accepted');
    sent++;
  }
  setTimeout(next,150);
}
next();"""

PIPE = r"""const fs=require('node:fs'), path=require('node:path');
if (process.env.PI_N_HOOK_TOKEN || process.env.PI_N_HOOK_URL) throw Error('unexpected credentials');
const file=path.join(process.env.PI_N_PROJECT,process.argv[2]+'.jsonl');
let sent=0;
setInterval(()=>{
  const lines=fs.readFileSync(file,'utf8').split('\n');
  while (sent < lines.length-1) console.log(lines[sent++]);
},150);"""

JOURNAL = r"""const fs=require('node:fs'), path=require('node:path');
const e=JSON.parse(fs.readFileSync(0,'utf8'));
const flag=path.join(process.env.PI_N_LOCAL_DATA,'enabled');
if(e.type==='switch.set') fs.writeFileSync(flag,JSON.stringify(e.payload.enabled));
else if(fs.existsSync(flag) && JSON.parse(fs.readFileSync(flag,'utf8'))){
  const bytes=fs.readFileSync(process.env.PI_N_SOURCE_LOG).subarray(0,Number(process.env.PI_N_SOURCE_LOG_BYTES));
  const rows=bytes.toString().trimEnd().split('\n').map(JSON.parse);
  const m=rows.findLast(x=>x.message?.role==='assistant' && x.message.stopReason==='stop').message;
  const match=/^PASS:([a-f0-9]{10})$/.exec(m.content.filter(x=>x.type==='text').map(x=>x.text).join('').trim());
  if(match) fs.appendFileSync('out/accepted.txt',match[1]+'\n');
}"""


def control(case):
    with sidecar(credentials=case=='journal') as raw:
        b=Observed(raw)
        r={'case':'watch' if case=='pipe' else case,'setup':[],'sources':[],'events':[]}
        t=Trial(b,r)
        b.api('save_config',config={'repository':str(t.author_repo),**PROFILE})
        if case=='journal': t.source=t.start(t.repo)
        cases.prepare(t)
        d=b.api('ambient_hook_draft',repository=str(t.author_repo))
        t.manifest=Path(d['definitionPath']);t.local=Path(d['localData']);t.conn=t.manifest.with_name('connection.json')
        scripts=Path(d['scriptsDirectory'])
        if t.case=='watch':
            programs=[{'program':'node','args':['scripts/watch.cjs',key]} for key in ['left','right']]
            t.definition={'project':str(t.repo),'on':{'event':'depot.add','live':True},'handler':'scripts/store.cjs',
                          'listen':[{'stdout':p} for p in programs] if case=='pipe' else programs}
            (scripts/'watch.cjs').write_text(PIPE if case=='pipe' else WATCH,encoding='utf8')
            handler="const fs=require('node:fs');fs.appendFileSync('out/tags.txt',JSON.parse(fs.readFileSync(0)).payload.tag+'\\n')"
        else:
            t.definition={'on':['switch.set',{'event':'pi:conversation.turn.ended','status':'completed','runId':t.source}],'handler':'scripts/store.cjs'}
            handler=JOURNAL
        (scripts/'store.cjs').write_text(handler,encoding='utf8')
        t.manifest.write_text(json.dumps(t.definition),encoding='utf8')
        t.activate(); cases.check(t)
        assert not any(row[1] for row in t.receipts())
        return {'case':case,'pass':True,'events':r['events'],'sourceResponses':sum(x['responses'] for x in r['setup']+r['sources'])}


if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('case', choices=('watch','pipe','journal'))
    print(json.dumps(control(p.parse_args().case)))

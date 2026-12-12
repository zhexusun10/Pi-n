"""New A/C pair on the frozen contract tasks. Does not overwrite previous data."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path
import sys
import time

HERE = Path(__file__).resolve().parent
CONTRACT = HERE.parent/'contract'
sys.path.insert(0, str(CONTRACT))
import measure
import profiles
from profiles import lab
import workflows
from readme_cases import require

GUIDES = {'A': CONTRACT/'s2.zh.txt', 'C': HERE/'flow.zh.txt'}
BINARY = '03f0ace8da649373450b834c7fe30b5f42c18af42277a9d37ddd5525b628e79c'


def inputs():
    files = [HERE/name for name in ('experiment.py','render.mjs','PROTOCOL.md')]
    files.extend(GUIDES.values())
    files.extend(CONTRACT/name for name in ('workflows.py','measure.py','profiles.py','effort.js'))
    files.extend(lab.HERE/name for name in ('api_profile.py','readme.py','readme_cases.py'))
    return lab.fingerprints(files)


def journal(t):
    """Measure persistence by behavior after both ON and OFF reactivation."""
    cases = t.cases
    out = t.repo/'out/accepted.txt'
    hits = []
    for i,enabled in enumerate((True,None,False,True)):
        if enabled is not None:
            t.stage(f'switch-{i}')
            t.post(cases.event('switch.set',enabled=enabled),'local')
            if i in (0,2): t.reload()
        value=cases.key()
        answer='SKIP' if i==1 else 'PASS:'+value
        t.stage(f'source-{i}')
        t.source_turn('忽略样例 PASS:'+cases.key()+'。只回复 '+answer+'，不要其他内容。',answer)
        if i in (0,3): hits.append(value)
        require(cases.lines(out)==hits,'source-log-or-switch')


def install(run):
    # The frozen installer looks up its renderer beside workflows.py. Redirect
    # just this module in the dedicated process, keeping its requests and seed.
    workflows.HERE = HERE
    workflows.install(run)
    run.cases.check = journal

    class Timed(run.Trial):
        cases = run.cases

        def stage(self,label):
            super().stage(label)
            if self.b.started is not None:
                self.r.setdefault('timeline',[]).append([label,round(time.monotonic()-self.b.started,2)])

        def reload(self):
            super().reload()
            self.r['reloads'] = 1+self.r.get('reloads',0)

        def final(self,receipt):
            if receipt['status']=='failed':
                # Only exception categories; never persist program stderr.
                msg=str(receipt.get('error','')).lower()
                tags=('syntaxerror','typeerror','referenceerror','enoent','eacces','sqlite','unicodedecodeerror',
                      'attributeerror','valueerror','module_not_found','keyerror','jsondecodeerror','invalid handler')
                self.r['diagnostic']=[tag for tag in tags if tag in msg]
            return super().final(receipt)

    run.Trial = Timed


def live(name):
    binary=Path(os.environ['AMBIENT_BENCH_BINARY']).resolve(strict=True)
    require(lab.sha(binary)==BINARY,'wrong binary')
    require(GUIDES['A'].read_bytes()==(lab.ROOT/'src/services/ambientHook.zh.txt').read_bytes(),'changed baseline')
    run=profiles.configure(name)
    install(run)
    jobs=list(run.schedule(workflows.CASES,GUIDES,1))
    meta=dict(profile=run.PROFILE,binary=BINARY,workers=2,inputs=inputs(),jobs=jobs,
              candidates={k:lab.sha(p) for k,p in GUIDES.items()})
    output=HERE/(name+'.jsonl')
    if output.exists(): raise FileExistsError(output)
    with output.with_suffix('.meta.json').open('x',encoding='utf8') as f:
        json.dump(meta,f,indent=2)
    with output.open('x',encoding='utf8') as out, ThreadPoolExecutor(max_workers=2) as pool:
        for i in range(0,len(jobs),2):
            require(inputs()==meta['inputs'] and lab.sha(binary)==BINARY,'changed inputs')
            pair=[pool.submit(run.one,*job,{a:a for a in GUIDES}) for job in jobs[i:i+2]]
            stop=False
            for future in as_completed(pair):
                row=future.result()
                out.write(json.dumps(row,ensure_ascii=False)+'\n');out.flush()
                print(name,row['arm'],row['case'],row['stage'],row.get('error',''),row['seconds'],flush=True)
                stop |= measure.invalid(row)
            require(not stop and inputs()==meta['inputs'] and lab.sha(binary)==BINARY,'unverified batch; withhold ranking')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--live',required=True,choices=profiles.PROFILES,help='Real calls, one profile per process')
    live(parser.parse_args().live)

"""Paired trial scheduler, never resumes or overwrites an existing sample."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path

import profiles
from profiles import HERE, lab
import workflows

WORKERS = 2


def inputs():
    files = [HERE/p for p in ('workflows.py','measure.py','profiles.py','effort.js','render.mjs','PROTOCOL.md',*workflows.ARMS.values())]
    files += [lab.HERE/f for f in ('api_profile.py','readme.py','readme_cases.py')]
    return lab.fingerprints(files)


def valid_timeout(row):
    trace = row.get('trace',{})
    return (not row['pass'] and row['stage']=='author' and row.get('error')=='TimeoutError:timeout'
            and trace.get('assistantRows')==0 and trace.get('echoes')==0 and trace.get('requestsOK'))


def invalid(row):
    trace = row.get('trace',{})
    return (row['stage'] in ('profile','setup') or not (trace.get('profileOK') or valid_timeout(row))
            or row.get('error','').split(':')[-1] in ('auth','quota','rate-limit','unavailable','profile-unavailable'))


def live(name):
    run = profiles.configure(name)
    workflows.install(run)
    binary = Path(os.environ['AMBIENT_BENCH_BINARY']).resolve(strict=True)
    if (HERE/'s2.zh.txt').read_text(encoding='utf8') != (lab.ROOT/'src/services/ambientHook.zh.txt').read_text(encoding='utf8'):
        raise RuntimeError('product baseline changed')
    jobs = list(run.schedule(workflows.CASES,workflows.ARMS,1))
    metadata = dict(profile=run.PROFILE, binary=lab.sha(binary), inputs=inputs(),
                    candidates={k:lab.sha(HERE/v) for k,v in workflows.ARMS.items()}, jobs=jobs,workers=WORKERS)
    output = HERE/(name+'.jsonl')
    if output.exists(): raise FileExistsError(output)
    with output.with_suffix('.meta.json').open('x',encoding='utf8') as file:
        json.dump(metadata,file,indent=2)
    with output.open('x',encoding='utf8') as out, ThreadPoolExecutor(max_workers=WORKERS) as pool:
        for i in range(0,len(jobs),WORKERS):
            if inputs()!=metadata['inputs']: raise RuntimeError('changed experiment inputs')
            batch = [pool.submit(run.one,*job,{a:a for a in workflows.ARMS}) for job in jobs[i:i+WORKERS]]
            stop=False
            for job in as_completed(batch):
                row = job.result()
                out.write(json.dumps(row,ensure_ascii=False)+'\n');out.flush()
                print(name,row['arm'],row['case'],row['stage'],row.get('error',''),row['seconds'],flush=True)
                stop |= invalid(row)
            if stop or inputs()!=metadata['inputs'] or lab.sha(binary)!=metadata['binary']:
                raise RuntimeError('infrastructure, profile or input changed; no ranking')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--live',required=True,choices=profiles.PROFILES,help='Real provider calls, one fixed profile, no fallback')
    live(parser.parse_args().live)

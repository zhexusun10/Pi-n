"""Offline, separate per-profile decisions. No sidecar, provider or credentials."""
import argparse
from collections import Counter
import json
from statistics import median

import measure
import profiles
from profiles import HERE,lab
import workflows
import run

BINARY = '03f0ace8da649373450b834c7fe30b5f42c18af42277a9d37ddd5525b628e79c'


def load(name):
    rows = [json.loads(line) for line in (HERE/(name+'.jsonl')).read_text(encoding='utf8').splitlines()]
    return rows, json.loads((HERE/(name+'.meta.json')).read_text(encoding='utf8'))


def verify(name, rows, meta, check_inputs=False):
    if meta['profile'] != profiles.PROFILES[name] or meta['workers'] != measure.WORKERS or meta['binary'] != BINARY:
        raise ValueError('unexpected experiment profile')
    if meta['candidates'] != {arm:lab.sha(HERE/file) for arm,file in workflows.ARMS.items()}:
        raise ValueError('changed candidates')
    if check_inputs and meta['inputs'] != measure.inputs(): raise ValueError('different harness or renderer snapshot')
    jobs = list(run.schedule(workflows.CASES,workflows.ARMS,1))
    if meta['jobs'] != [list(j) for j in jobs] or sorted((r['arm'],r['case'],r['rep']) for r in rows)!=sorted(jobs):
        raise ValueError('incomplete or duplicate schedule')
    for r in rows:
        t = r['trace']
        if (measure.invalid(r) or not t['requestsOK'] or not t['requests'] or
                not (t['requests'] >= t['assistantRows'] == t['verified'] == t['echoes']) or
                (not t['verified'] and not measure.valid_timeout(r))):
            raise ValueError('unverified profile or infrastructure failure')
        if 'author' in r and t['authorUsage']!=r['author']: raise ValueError('author accounting mismatch')
        if not r['pass']: continue
        destinations={'mail':['continue'],'journal':[],'streak':['continue','continue']}.get(r['case'],['new'])
        if (r['stage']!='done' or t['credentialShown'] or not t['profileOK'] or
                [m['destination'] for m in r['wake']]!=destinations or
                sum(s=='submitted' for _,s in r['events'])!=len(destinations)):
            raise ValueError('inconsistent score or target')
        if r['case'] in ('mail','streak','journal','issue') and not r.get('reactivated'):
            raise ValueError('missing reactivation')
        if len(r['sources']) != (4 if r['case']=='journal' else 0): raise ValueError('wrong source count')
        measured=[r['author'],*r['wake'],*r['setup'],*r['sources']]
        if (sum(m['totalTokens'] for m in measured)!=t['visibleTokens'] or
                sum(m['responses'] for m in measured)!=t['verified'] or
                any(m['totalTokens']!=sum(m[k] for k in ('input','output','cacheRead','cacheWrite')) for m in measured)):
            raise ValueError('unattributed provider usage')


def cost(row):
    return row['author']['totalTokens']+sum(w['totalTokens'] for w in row['wake'])


def summarize(rows, *, exclude_journal=False):
    # Sensitivity only: the original journal checker requires a file even
    # when switched off. Never turn an untested continuation into a pass.
    cases = [c for c in workflows.CASES if not (exclude_journal and c=='journal')]
    arms = {a:{r['case']:r for r in rows if r['arm']==a and r['case'] in cases} for a in workflows.ARMS}
    shared = [c for c in cases if all(g[c]['pass'] for g in arms.values())]
    out = {}
    for arm,grid in arms.items():
        ok=[r for r in grid.values() if r['pass']]
        paired=[grid[c] for c in shared]
        traces=[r['trace'] for r in grid.values()]
        out[arm]=dict(passed=len(ok), attempts=len(grid),
            observedActive=sum('shape' in r or any(f[2]=='active' for f in r['trace']['files']) for r in grid.values()),
            completedAndActivated=sum('shape' in r for r in grid.values()),
            authorTimeouts=sum(r['stage']=='author' and r.get('error')=='TimeoutError:timeout' for r in grid.values()),
            pairedAuthor=sum(r['author']['totalTokens'] for r in paired),
            pairedWake=sum(w['totalTokens'] for r in paired for w in r['wake']),
            pairedTotal=sum(map(cost,paired)),
            pairedUncached=sum(m['input']+m['output'] for r in paired for m in [r['author'],*r['wake']]),
            pairedAuthorTools=sum(sum(r['trace']['authorTools'].values()) for r in paired),
            medianPairedAuthorSec=median(r['authorSec'] for r in paired) if paired else None,
            references=sum(n for t in traces for k,n in t['authorTools'].items() if k.endswith('.md')),
            discovery=sum(n for t in traces for k,n in t['authorTools'].items() if k.endswith(':discovery')),
            verified=sum(t['verified'] for t in traces), secrets=sum(t['credentialShown'] for t in traces),
            recoveries=dict(sum((Counter(t['recoveries']) for t in traces),Counter())),
            destinations=dict(Counter(w['destination'] for r in grid.values() for w in r['wake'])),
            requests=sum(t['requests'] for t in traces),
            submitted=sum(status=='submitted' for r in grid.values() for _,status in r['events']),
            authorLowerBound=sum(t['authorUsage']['totalTokens'] for t in traces),
            measuredWake=sum(w['totalTokens'] for r in grid.values() for w in r['wake']),
            visibleLowerBound=sum(t['visibleTokens'] for t in traces),
            setupAndSource=sum(m['totalTokens'] for r in grid.values() for m in r['setup']+r['sources']),
            byCase={c:cost(grid[c]) if grid[c]['pass'] else grid[c]['stage']+':'+grid[c].get('error','') for c in cases})
    a,b=out['A'],out['B']
    if a['passed']!=b['passed']:
        best,reason=('A' if a['passed']>b['passed'] else 'B'),'coverage'
    elif len(shared)>=3 and a['pairedTotal']!=b['pairedTotal']:
        best,reason=('A' if a['pairedTotal']<b['pairedTotal'] else 'B'),'pairedTotal'
    else: best,reason='A','keep-baseline'
    return dict(winner=best,criterion=reason,common=shared,arms=out)


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--check-inputs',action='store_true')
    args=parser.parse_args()
    report={};snapshots=[]
    for name in profiles.PROFILES:
        rows,meta=load(name)
        verify(name,rows,meta,args.check_inputs)
        snapshots.append({k:v for k,v in meta.items() if k!='profile'})
        report[name]=summarize(rows)
        sensitivity=summarize(rows,exclude_journal=True)
        report[name]['withoutJournal']=dict(winner=sensitivity['winner'],criterion=sensitivity['criterion'],
            passes={arm:group['passed'] for arm,group in sensitivity['arms'].items()})
    if snapshots[0]!=snapshots[1]: raise ValueError('different experiment conditions')
    print(json.dumps(report,indent=2))

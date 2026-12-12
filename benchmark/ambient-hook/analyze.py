"""Recompute the predeclared decision from sanitized measurements, without a model."""
from collections import Counter
import argparse
import json
from pathlib import Path
from statistics import median

from sidecar import PROFILE


def cost(row):
    return row['author']['totalTokens']+sum(turn['totalTokens'] for turn in row['wake'])


def tools(row): return row['trace']['authorTools']


def summarize(arm_rows, common):
    passed = [r for r in arm_rows if r['pass']]
    shared = [r for r in passed if (r['case'],r['rep']) in common]
    charged = [r.get('author',r['trace']['authorUsage']) for r in arm_rows]
    activated = [timeline[0] for r in arm_rows for timeline in [next((item for item in r['trace']['files'] if item[2]=='active'),None)] if timeline]
    def has(r, suffix): return any(k.endswith(suffix) for k in tools(r))
    return {
        'passed':len(passed),'trials':len(arm_rows),'coverage':len({r['case'] for r in passed}),
        'byCase':{case:sum(r['case']==case for r in passed) for case in sorted(set(r['case'] for r in arm_rows))},
        'pairedAuthor':sum(r['author']['totalTokens'] for r in shared),
        'pairedWakes':sum(w['totalTokens'] for r in shared for w in r['wake']),
        'pairedTotal':sum(map(cost,shared)),
        'pairedUncached':sum(m['input']+m['output'] for r in shared for m in [r['author'],*r['wake']]),
        'authorLowerBound':sum(x['totalTokens'] for x in charged),
        'activationCount':len(activated),'medianActivationSec':median(activated) if activated else None,
        'medianAuthorCalls':median(sum(tools(r).values()) for r in arm_rows),
        'directManifestWrites':sum(has(r,':manifest-exact') for r in arm_rows),
        'discoveryTrials':sum(has(r,':discovery') for r in arm_rows),
        'statusChecks':sum(has(r,':status') for r in arm_rows),
        'toolErrorTrials':sum(bool(r['trace']['errors']) for r in arm_rows),
        'secretExposureTrials':sum(r['trace']['credentialShown'] for r in arm_rows),
        'failureReasons':dict(Counter(r['stage']+':'+r.get('error','') for r in arm_rows if not r['pass'])),
    }


def compare(rows, meta, subset=None):
    if meta['profile']!=PROFILE or len(meta['candidates'])!=2: raise ValueError('expected two arms on the exact profile')
    jobs=[tuple(j) for j in meta['jobs']]
    observed=[(r['arm'],r['case'],r['rep']) for r in rows]
    if len(set(jobs))!=len(jobs) or sorted(observed)!=sorted(jobs): raise ValueError('incomplete or duplicate matrix')
    if any(not r.get('trace',{}).get('profileOK') or r['stage'] in ('profile','setup') for r in rows):
        raise ValueError('unverified model, setup or infrastructure failure; withhold decision')
    if subset: rows=[r for r in rows if r['case'] in subset]
    arms=list(meta['candidates'])
    grid={a:{(r['case'],r['rep']):r for r in rows if r['arm']==a} for a in arms}
    if not grid[arms[0]] or grid[arms[0]].keys()!=grid[arms[1]].keys(): raise ValueError('unpaired arms')
    common={k for k in grid[arms[0]] if all(grid[a][k]['pass'] for a in arms)}
    summary={a:summarize(list(grid[a].values()),common) for a in arms}
    best=arms[0]; reason='keep-control'
    for metric in ['coverage','passed','pairedTotal']:
        if metric=='pairedTotal' and len(common)<3: break
        if len({v[metric] for v in summary.values()})>1:
            reason=metric
            best=(min if metric=='pairedTotal' else max)(arms,key=lambda a:summary[a][metric])
            break
    delta=[cost(grid[arms[1]][k])-cost(grid[arms[0]][k]) for k in sorted(common)]
    return dict(winner=best,criterion=reason,common=len(common),secondMinusFirst=delta,arms=summary)


def load(path):
    return ([json.loads(line) for line in path.read_text(encoding='utf8').splitlines()],
            json.loads(path.with_suffix('.meta.json').read_text(encoding='utf8')))


if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('path',type=Path);p.add_argument('--cases',nargs='+');args=p.parse_args()
    print(json.dumps(compare(*load(args.path),subset=args.cases),indent=2))

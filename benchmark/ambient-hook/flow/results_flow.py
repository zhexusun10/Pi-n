"""Recompute each profile separately. No provider, files outside the checkout, or network."""
import argparse
from collections import Counter
import json
from statistics import median

from experiment import BINARY, GUIDES, HERE, inputs, lab, measure, profiles, workflows
import run


def load(name):
    path=HERE/(name+'.jsonl')
    rows=[json.loads(line) for line in path.read_text(encoding='utf8').splitlines()]
    return rows,json.loads(path.with_suffix('.meta.json').read_text(encoding='utf8'))


def check(name, rows, meta, *, strict=False):
    if meta['profile']!=profiles.PROFILES[name] or meta['binary']!=BINARY or meta['workers']!=2:
        raise ValueError('wrong profile or environment')
    if meta['candidates']!={a:lab.sha(p) for a,p in GUIDES.items()}:
        raise ValueError('wrong guide')
    if strict and meta['inputs']!=inputs(): raise ValueError('different inputs')
    jobs=list(run.schedule(workflows.CASES,GUIDES,1))
    if meta['jobs']!=[list(j) for j in jobs] or sorted(jobs)!=sorted((r['arm'],r['case'],r['rep']) for r in rows):
        raise ValueError('mixed, incomplete or duplicated schedule')
    for row in rows:
        trace=row['trace']
        if (measure.invalid(row) or not trace['requestsOK'] or not trace['requests'] or
                not trace['requests']>=trace['verified']==trace['assistantRows']==trace['echoes'] or
                (not trace['verified'] and not measure.valid_timeout(row))):
            raise ValueError('unverified request, response or provider')
        if 'author' in row and row['author']!=trace['authorUsage']: raise ValueError('wrong author usage')
        if not row['pass']: continue
        case=row['case']
        destinations={'mail':['continue'],'streak':['continue']*2,'journal':[]}.get(case,['new'])
        reloads={'journal':2,'issue':1,'streak':1,'mail':1}.get(case,0)
        if (row['stage']!='done' or trace['credentialShown'] or row['timeline'][-1][0]!='done' or
                row.get('reloads',0)!=reloads or len(row['sources'])!=(4 if case=='journal' else 0) or
                [m['destination'] for m in row['wake']]!=destinations or
                [dest for dest,status in row['events'] if status=='submitted']!=destinations):
            raise ValueError('inconsistent success or destination')
        all_turns=[*row['setup'],*row['sources'],row['author'],*row['wake']]
        if (sum(t['totalTokens'] for t in all_turns)!=trace['visibleTokens'] or
                sum(t['responses'] for t in all_turns)!=trace['verified'] or
                any(t['totalTokens']!=sum(t[k] for k in ('input','output','cacheRead','cacheWrite')) for t in all_turns)):
            raise ValueError('incorrect accounting')


def active_time(row):
    return next((v[0] for v in row['trace']['files'] if v[2]=='active'),None)


def cost(row):
    return row['author']['totalTokens']+sum(m['totalTokens'] for m in row['wake'])


def early_reads(trace):
    # observe.tool_tag combines status and connection files into :status.
    # This is recorded call order, not proof of the specific file or intent.
    tags=Counter()
    for tag in trace['authorOrder']:
        if tag.startswith(('write:manifest-', 'bash:manifest')): break
        if tag.startswith('read:manifest-'): tags['manifest']+=1
        if tag=='read:status': tags['statusGroup']+=1
    return tags


def summarize(rows):
    grids={a:{r['case']:r for r in rows if r['arm']==a} for a in GUIDES}
    shared=[c for c in workflows.CASES if all(g[c]['pass'] for g in grids.values())]
    arms={}
    for arm,grid in grids.items():
        paired=[grid[c] for c in shared]
        traces=[r['trace'] for r in grid.values()]
        tools=sum((Counter(t['authorTools']) for t in traces),Counter())
        before=[early_reads(t) for t in traces]
        setup=sum(t['totalTokens'] for r in grid.values() for t in r['sources']+r['setup'])
        arms[arm]=dict(passed=sum(r['pass'] for r in grid.values()),
            observedActive=sum(active_time(r) is not None for r in grid.values()),
            authorAndActivation=sum('shape' in r for r in grid.values()),
            authorTimeouts=sum(r['stage']=='author' and r.get('error')=='TimeoutError:timeout' for r in grid.values()),
            destinations=dict(Counter(w['destination'] for r in grid.values() for w in r['wake'])),
            submitted=sum(status=='submitted' for r in grid.values() for _,status in r['events']),
            requests=sum(t['requests'] for t in traces),verified=sum(t['verified'] for t in traces),
            credentialShown=sum(t['credentialShown'] for t in traces),
            authorTools=sum(tools.values()),referenceTools=sum(n for k,n in tools.items() if k.endswith('.md')),
            catalogReads=tools['read:catalog'],earlyStatusCases=sum(bool(t['statusGroup']) for t in before),
            earlyReads=dict(sum(before,Counter())),missingErrors=sum(t['errors'].get('missing',0) for t in traces),
            setupAndSource=setup,visibleExcludingSetupAndSource=sum(t['visibleTokens'] for t in traces)-setup,
            pairedAuthor=sum(r['author']['totalTokens'] for r in paired),
            pairedWake=sum(w['totalTokens'] for r in paired for w in r['wake']),
            pairedTotal=sum(map(cost,paired)),
            pairedUncached=sum(m['input']+m['output'] for r in paired for m in [r['author'],*r['wake']]),
            medianPairedAuthorSec=median(r['authorSec'] for r in paired) if paired else None,
            byCase={c:cost(r) if r['pass'] else r['stage']+':'+r.get('error','') for c,r in grid.items()})
    a,c=arms['A'],arms['C']
    if a['passed']!=c['passed']:
        choice,reason=('A' if a['passed']>c['passed'] else 'C'),'coverage'
    elif len(shared)>=3 and a['pairedTotal']!=c['pairedTotal']:
        choice,reason=('A' if a['pairedTotal']<c['pairedTotal'] else 'C'),'pairedTotal'
    else: choice,reason='A','keep-baseline'
    return dict(choice=choice,reason=reason,common=shared,arms=arms)


def report(strict=False):
    snapshots=[]; result={}
    for name in profiles.PROFILES:
        rows,meta=load(name)
        check(name,rows,meta,strict=strict)
        snapshots.append({k:v for k,v in meta.items() if k!='profile'})
        result[name]=summarize(rows)
    if snapshots[0]!=snapshots[1]: raise ValueError('inconsistent inputs across profiles')
    return result


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--check-inputs',action='store_true')
    print(json.dumps(report(parser.parse_args().check_inputs),indent=2))

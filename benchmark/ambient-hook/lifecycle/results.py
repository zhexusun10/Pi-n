"""Offline only. Refuse to rank incomplete pairs or mixed profiles."""
import argparse
from collections import Counter
import json
from statistics import median

import experiment as exp
import run


def load(directory=exp.HERE):
    rows=[json.loads(line) for line in (directory/'luna.jsonl').read_text(encoding='utf8').splitlines()]
    meta=json.loads((directory/'luna.meta.json').read_text(encoding='utf8'))
    return rows,meta


def verify(rows,meta,strict=False):
    if (meta['profile']!=exp.PROFILE or meta['workers']!=2 or meta['binary']!=exp.BINARY or
            meta['candidates']!=exp.candidates()):
        raise ValueError('wrong model, environment or candidates')
    if strict and meta['inputs']!=exp.inputs(): raise ValueError('changed source inputs')
    jobs=list(run.schedule(tuple(exp.REQUESTS),exp.ARMS,1))
    if meta['jobs']!=[list(j) for j in jobs] or sorted((r['arm'],r['case'],r['rep']) for r in rows)!=sorted(jobs):
        raise ValueError('incomplete or duplicated schedule')
    for row in rows:
        t=row['trace']
        if (exp.measure.invalid(row) or not t['requestsOK'] or not t['requests'] or
            not t['requests']>=t['verified']==t['assistantRows']==t['echoes'] or
            (not t['verified'] and not exp.measure.valid_timeout(row))):
            raise ValueError('missing provider evidence')
        if 'author' in row and row['author']!=t['authorUsage']: raise ValueError('author accounting mismatch')
        if t['authorUsage']['responses'] and 'earlyReads' not in t: raise ValueError('missing author trace')
        if Counter(t.get('earlyMissing',{}))-Counter(t.get('earlyReads',{})): raise ValueError('missing without a read')
        if not row['pass']: continue
        case=row['case']
        expected=exp.DESTINATIONS[case]
        if (row['stage']!='done' or not t['profileOK'] or t['credentialShown'] or
            row['timeline'][-1][0]!='done' or row.get('reloads',0)!=(2 if case=='reconcile' else 0) or
            len(row['sources'])!=(3 if case=='handover' else 0) or
            [w['destination'] for w in row['wake']]!=expected or
            [d for d,status in row['events'] if status=='submitted']!=expected):
            raise ValueError('inconsistent success or destination')
        turns=[row['author'],*row['setup'],*row['sources'],*row['wake']]
        if (sum(m['responses'] for m in turns)!=t['verified'] or
            sum(m['totalTokens'] for m in turns)!=t['visibleTokens'] or
            any(sum(m[k] for k in ('input','output','cacheRead','cacheWrite'))!=m['totalTokens'] for m in turns)):
            raise ValueError('unattributed model usage')


def cost(row):
    return row['author']['totalTokens']+sum(w['totalTokens'] for w in row['wake'])


def compare(rows):
    grids={a:{r['case']:r for r in rows if r['arm']==a} for a in exp.ARMS}
    common=[name for name in exp.REQUESTS if all(grid[name]['pass'] for grid in grids.values())]
    arms={}
    for arm,grid in grids.items():
        matched=[grid[k] for k in common]
        traces=[r['trace'] for r in grid.values()]
        setup=sum(m['totalTokens'] for r in grid.values() for m in r['setup']+r['sources'])
        tags=sum((Counter(t['authorTools']) for t in traces),Counter())
        arms[arm]=dict(passed=sum(r['pass'] for r in grid.values()),
            observedActive=sum(any(f[2]=='active' for f in t['files']) for t in traces),
            authorTimeouts=sum(r['stage']=='author' and r.get('error')=='TimeoutError:timeout' for r in grid.values()),
            submitted=sum(s=='submitted' for r in grid.values() for _,s in r['events']),
            measuredWakes=dict(Counter(w['destination'] for r in grid.values() for w in r['wake'])),
            verified=sum(t['verified'] for t in traces),requests=sum(t['requests'] for t in traces),
            credentialShown=sum(t['credentialShown'] for t in traces),
            tools=sum(tags.values()),referenceCalls=sum(n for k,n in tags.items() if k.endswith('.md')),
            readTraces=sum('earlyReads' in t for t in traces),
            earlyReadCases=sum(bool(t.get('earlyReads')) for t in traces),
            earlyReads=dict(sum((Counter(t.get('earlyReads',{})) for t in traces),Counter())),
            earlyMissing=dict(sum((Counter(t.get('earlyMissing',{})) for t in traces),Counter())),
            visibleExcludingSetupAndSource=sum(t['visibleTokens'] for t in traces)-setup,setupAndSource=setup,
            pairedAuthor=sum(r['author']['totalTokens'] for r in matched),
            pairedWake=sum(w['totalTokens'] for r in matched for w in r['wake']),
            pairedTotal=sum(map(cost,matched)),
            pairedUncached=sum(m['input']+m['output'] for r in matched for m in [r['author'],*r['wake']]),
            pairedTools=sum(sum(r['trace']['authorTools'].values()) for r in matched),
            medianPairedAuthorSec=median(r['authorSec'] for r in matched) if matched else None,
            byCase={case:cost(r) if r['pass'] else r['stage']+':'+r.get('error','') for case,r in grid.items()})
    c,plus=arms['C'],arms['C+']
    if c['passed']!=plus['passed']:
        choice,reason=('C' if c['passed']>plus['passed'] else 'C+'),'coverage'
    elif len(common)>=3 and c['pairedTotal']!=plus['pairedTotal']:
        choice,reason=('C' if c['pairedTotal']<plus['pairedTotal'] else 'C+'),'pairedTotal'
    else: choice,reason='C','keep-baseline'
    return dict(choice=choice,reason=reason,common=common,arms=arms)


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--check-inputs',action='store_true')
    rows,meta=load()
    verify(rows,meta,parser.parse_args().check_inputs)
    print(json.dumps(compare(rows),indent=2))

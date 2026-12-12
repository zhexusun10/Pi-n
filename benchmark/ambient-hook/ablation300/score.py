"""Offline verification and six C vs one-change comparisons. Never pool across arms."""
import argparse
from collections import Counter
import json
from statistics import median

from factors import ARMS, HERE, LIMIT, SEED, WORKERS, life, metadata


def load(arm):
    if arm not in ARMS: raise ValueError('unknown arm')
    return [json.loads(line) for line in (HERE/(arm+'.jsonl')).read_text(encoding='utf8').splitlines()]


def plan(strict=False):
    frozen=json.loads((HERE/'luna.meta.json').read_text(encoding='utf8'))
    if (frozen['profile']!=life.PROFILE or frozen['binary']!=life.BINARY or
            frozen['workers']!=WORKERS or frozen['directSeconds']!=LIMIT or frozen['seed']!=SEED or
            frozen['arms']!=list(ARMS) or sorted(frozen['order'])!=sorted(life.REQUESTS) or
            len(set(frozen['candidates'].values()))!=len(ARMS)):
        raise ValueError('wrong model, environment, candidates or cases')
    if strict and frozen!=metadata(): raise ValueError('changed source snapshot')
    return frozen


def verify(arm,rows,frozen):
    if sorted((r['arm'],r['case'],r['rep']) for r in rows)!=sorted((arm,k,1) for k in frozen['order']):
        raise ValueError('mixed, missing or duplicate samples')
    for start in range(0,len(rows),WORKERS):
        if sorted(r['case'] for r in rows[start:start+WORKERS])!=sorted(frozen['order'][start:start+WORKERS]):
            raise ValueError('wrong batch')
    for row in rows:
        t=row['trace']
        if (life.measure.invalid(row) or not t['requestsOK'] or not t['requests'] or
            not t['requests']>=t['verified']==t['assistantRows']==t['echoes'] or
            (not t['verified'] and not life.measure.valid_timeout(row))):
            raise ValueError('unverified provider response or infrastructure failure')
        if 'author' in row and t['authorUsage']!=row['author']: raise ValueError('wrong author usage')
        if Counter(t.get('earlyMissing',{}))-Counter(t.get('earlyReads',{})): raise ValueError('missing without read')
        if any(state=='timeout' and sec<LIMIT-.01 for state,sec in t['directTurns']):
            raise ValueError('premature Direct timeout')
        if not row['pass']: continue
        case=row['case']; expected=life.DESTINATIONS[case]
        if (row['stage']!='done' or t['credentialShown'] or row['timeline'][-1][0]!='done' or
            row.get('reloads',0)!=(2 if case=='reconcile' else 0) or
            len(row['sources'])!=(3 if case=='handover' else 0) or
            [w['destination'] for w in row['wake']]!=expected or
            [d for d,s in row['events'] if s=='submitted']!=expected):
            raise ValueError('wrong destination or incomplete success')
        turns=[row['author'],*row['setup'],*row['sources'],*row['wake']]
        if (len(t['directTurns'])!=len(turns) or any(s!='completed' for s,_ in t['directTurns']) or
            sum(m['responses'] for m in turns)!=t['verified'] or sum(m['totalTokens'] for m in turns)!=t['visibleTokens'] or
            any(m['totalTokens']!=sum(m[k] for k in ('input','output','cacheRead','cacheWrite')) for m in turns)):
            raise ValueError('unattributed usage')


def cost(rows):
    authors=[r['author'] for r in rows]
    wakes=[w for r in rows for w in r['wake']]
    return dict(author=sum(m['totalTokens'] for m in authors),wake=sum(m['totalTokens'] for m in wakes),
                total=sum(m['totalTokens'] for m in authors+wakes),
                uncached=sum(m['input']+m['output'] for m in authors+wakes),
                authorTools=sum(sum(r['trace']['authorTools'].values()) for r in rows))


def summarize(rows):
    traces=[r['trace'] for r in rows]
    tags=sum((Counter(t['authorTools']) for t in traces),Counter())
    setup=sum(m['totalTokens'] for r in rows for m in r['setup']+r['sources'])
    late=[r for r in rows if 'authorSec' in r and r['trace']['directTurns'][len(r['setup'])][1]>240]
    elapsed=[r['authorSec'] for r in rows if 'authorSec' in r]
    recognized=[t for t in traces if t.get('activeReads')]
    return dict(passed=sum(r['pass'] for r in rows),
        cases={r['case']:cost([r])['total'] if r['pass'] else r['stage']+':'+r.get('error','') for r in rows},
        active=sum(any(f[2]=='active' for f in t['files']) for t in traces),
        authorTimeouts=sum(r['stage']=='author' and r.get('error')=='TimeoutError:timeout' for r in rows),
        medianCompletedAuthorSec=round(median(elapsed),2) if elapsed else None,
        completedAfter240=[r['case'] for r in late],passedAfter240=[r['case'] for r in late if r['pass']],
        tools=sum(tags.values()),referenceCalls=sum(v for k,v in tags.items() if k.endswith('.md')),
        eventsPageCalls=sum(v for k,v in tags.items() if k.endswith(':events.md')),
        catalogReads=tags['read:catalog'],missingErrors=sum(t['errors'].get('missing',0) for t in traces),
        earlyReadCases=sum(bool(t.get('earlyReads')) for t in traces),
        earlyReads=dict(sum((Counter(t.get('earlyReads',{})) for t in traces),Counter())),
        earlyMissing=dict(sum((Counter(t.get('earlyMissing',{})) for t in traces),Counter())),
        receiptReads=sum(t.get('receiptReads',0) for t in traces),
        receiptMissing=sum(t.get('receiptMissing',0) for t in traces),activeReadCases=len(recognized),
        continuedAfterActive=sum(t['toolsAfterActive']>0 for t in recognized),
        toolsAfterActive=sum(t['toolsAfterActive'] for t in recognized),
        submitted=sum(s=='submitted' for r in rows for _,s in r['events']),
        measuredWakes=dict(Counter(m['destination'] for r in rows for m in r['wake'])),
        requests=sum(t['requests'] for t in traces),verified=sum(t['verified'] for t in traces),
        credentialShown=sum(t['credentialShown'] for t in traces),
        visibleExcludingSetupAndSource=sum(t['visibleTokens'] for t in traces)-setup,setupAndSource=setup)


def contrast(base,other):
    grids=[{r['case']:r for r in rows if r['pass']} for rows in (base,other)]
    common=sorted(grids[0].keys()&grids[1].keys())
    a,b=[cost([g[k] for k in common]) for g in grids]
    baseline,variant=map(len,grids)
    name=other[0]['arm']
    if baseline!=variant:
        choice,reason=('C' if baseline>variant else name),'coverage'
    elif len(common)>=3 and a['total']!=b['total']:
        choice,reason=('C' if a['total']<b['total'] else name),'pairedTotal'
    else: choice,reason='C','keep-baseline'
    return dict(choice=choice,reason=reason,common=common,baseline=a,variant=b)


def report(strict=False,only=None):
    frozen=plan(strict)
    arms=ARMS if only is None else tuple(dict.fromkeys(('C',only)))
    groups={arm:load(arm) for arm in arms}
    for arm,rows in groups.items(): verify(arm,rows,frozen)
    return dict(groups={k:summarize(v) for k,v in groups.items()},
                vsC={arm:contrast(groups['C'],groups[arm]) for arm in arms if arm!='C'})


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--check-inputs',action='store_true')
    parser.add_argument('--only',choices=ARMS,help='One complete contrast with the registered baseline')
    args=parser.parse_args()
    print(json.dumps(report(args.check_inputs,args.only),indent=2))

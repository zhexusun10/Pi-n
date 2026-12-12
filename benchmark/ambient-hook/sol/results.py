"""Recompute the OpenAI comparison and check all measured messages, offline."""
import argparse
from collections import Counter
import json

import lab
import readme
import readme_cases


def verify(rows, meta, jobs):
    if meta['profile']!=lab.PROFILE or meta['binary']!=lab.BINARY or meta['workers']!=2:
        raise ValueError('wrong environment')
    if meta['jobs']!=[list(job) for job in jobs] or sorted(jobs)!=sorted((r['arm'],r['case'],r['rep']) for r in rows):
        raise ValueError('incomplete or duplicate schedule')
    for row in rows:
        trace=row['trace']
        if not (trace['profileOK'] and trace['assistantRows']>0 and
                trace['assistantRows']==trace['verifiedRequests']==trace['echoedHigh']):
            raise ValueError('missing request/response evidence')
        if 'author' in row and row['author']!=trace['authorUsage']:
            raise ValueError('author accounting mismatch')
        if row['pass']:
            expect=[] if row['case']=='watch' else ['continue' if row['case']=='mail' else 'new']
            if (row['stage']!='done' or trace['credentialShown'] or
                    [m['destination'] for m in row['wake']]!=expect or
                    sum(s=='submitted' for _,s in row['events'])!=len(expect)):
                raise ValueError('wrong wake or unsafe outcome')


def summarize(rows):
    messages=[w for r in rows for w in r['wake']]
    submitted=sum(status=='submitted' for r in rows for _,status in r['events'])
    return dict(passed=sum(r['pass'] for r in rows), attempted=len(rows),
        submittedWakes=submitted, measuredWakes=len(messages),
        authorLowerBound=sum(r['trace']['authorUsage']['totalTokens'] for r in rows),
        wakeLowerBound=sum(w['totalTokens'] for w in messages),
        setupTokens=sum(m['totalTokens'] for r in rows for m in r['setup']+r['sources']),
        destinations=dict(Counter(w['destination'] for w in messages)),
        verified=sum(r['trace']['verifiedRequests'] for r in rows),
        credentialShown=sum(r['trace']['credentialShown'] for r in rows))


def main(check_inputs):
    # Bind the profile before importing the frozen, provider-agnostic scorer.
    run=lab.configure()
    import analyze
    result={}
    for name,cases,arms,reps in [('api-watch',('watch',),('S2',),2),
                                 ('workflows',readme_cases.NAMES,readme.ARMS,1)]:
        rows,meta=analyze.load(lab.HERE/(name+'.jsonl'))
        verify(rows,meta,list(run.schedule(cases,arms,reps)))
        if check_inputs:
            changed=[path for path,digest in meta['inputs'].items() if lab.sha(lab.ROOT/path)!=digest]
            if changed: raise ValueError('different source snapshot: '+', '.join(changed))
        result[name]=summarize(rows)
        if name=='workflows':
            result['entryComparison']=analyze.compare(rows,dict(meta,candidates=list(arms)))
    print(json.dumps(result,indent=2))


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--check-inputs',action='store_true',help='Require the measured renderer and harness versions in this checkout')
    main(parser.parse_args().check_inputs)

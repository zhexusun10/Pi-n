"""Post-registration analysis only. Compare eligible outputs when the baseline is absent.
Does not alter the baseline contrasts, their denominators or any recommendation.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from itertools import combinations
import random

import judge
from sample import ARMS, HERE, SCRATCH, RAW, load, save, digest, require
from challenges import OPEN

OUT=SCRATCH/"cross"
PLAN=SCRATCH/"cross.meta.json"
SEED=817313


def contrasts(case,rows):
    valid={r["arm"]:r for r in rows if r["pass"]}
    if "base" in valid:return
    rng=random.Random(str(SEED)+case)
    for a,b in combinations([k for k in ARMS[1:] if k in valid],2):
        order=[a,b]
        rng.shuffle(order)
        for n in range(2):
            x,y=(valid[i]["artifact"] for i in order)
            yield dict(case=case,arm=a+"-"+b,position=n,order=order,
                       data=dict(**judge.rationale(case),A=x,B=y))
            order=order[::-1]


def run(cases):
    judge.freeze()
    plan=dict(script=digest(HERE/"cross.py"),judge=digest(judge.LOCK),seed=SEED,
              scope="all eligible pairs in open cases with no passing base, separate from selection")
    if not PLAN.exists():save(PLAN,plan)
    require(plan==load(PLAN),"cross check changed")
    jobs=[j for c in cases for j in contrasts(c,load(RAW/(c+".json")))]
    OUT.mkdir(exist_ok=True)
    judge.JOBS=OUT
    random.Random(SEED).shuffle(jobs)
    with ThreadPoolExecutor(2) as pool:
        for n in (0,1):
            work=[j for j in jobs if j["position"]==n]
            for i,_ in enumerate(pool.map(judge.judge,work)):
                print("verified",n,i+1,len(work),flush=True)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--live",action="store_true",required=True)
    cli.add_argument("--cases",nargs="+",choices=OPEN,default=OPEN)
    run(cli.parse_args().cases)

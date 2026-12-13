"""Continuation only for exhausted *invalid* ballots. No valid vote can be rejudged.
The frozen judge, presented text, order, rubric and provider checks are unmodified.
"""
import argparse
import judge
import cross
from sample import load, save, require, META, RAW, digest, HERE, SCRATCH
from challenges import OPEN


def recover(job,folder):
    label="-".join(map(str,[job["case"],job["arm"],job["position"]]))
    out=folder/(label+".json")
    if out.exists():return
    attempts=[]
    for i in range(6):
        path=folder/(label+"."+str(i)+".attempt")
        if not path.exists():
            if i<3:return
            save(path,judge.call(job))
        v=load(path)
        attempts.append(v)
        if v["status"]=="ok":
            require(i>=3,"regular judge can finish this ballot")
            save(out,{k:v for k,v in job.items() if k!="data"} |
                 dict(attempts=attempts,input=judge.key(judge.payload(job))))
            print("Recovered",label,len(attempts),flush=True)
            return
        require(v["status"] in ("format","transport"),"not retryable")
    raise ValueError("no comparable vote for "+label)


if __name__=="__main__":
    cli=argparse.ArgumentParser()
    cli.add_argument("--live",action="store_true",required=True)
    cli.add_argument("--cases",nargs="+",choices=OPEN,required=True)
    opt=cli.parse_args()
    meta=judge.freeze()
    record=SCRATCH/"format-retry.json"
    value=dict(limit=6,unchanged=digest(judge.LOCK),script=digest(HERE/"retry_format.py"))
    if not record.exists():save(record,value)
    require(load(record)==value,"changed retry settings")
    for c in opt.cases:
        rows=load(RAW/(c+".json"))
        for item in judge.pairs(c,rows,meta):
            recover(item,judge.JOBS)
        for item in cross.contrasts(c,rows):
            recover(item,cross.OUT)

"""Registration and live driver. Run --live only for a deliberate paid measurement."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
import json
import os
from pathlib import Path
import random
import time

import trial
from trial import HERE, BENCH, ROOT, ARMS, PROFILE, life, render, require
from challenges import CASES
from test_controls import calibrate

SCRATCH = ROOT/".tmp/ambient-flex"
META = HERE/"luna.meta.json"
RAW = SCRATCH/"raw"
SEED = 46291


def digest(p):
    return sha256(p.read_bytes()).hexdigest()


def save(path, data):
    with path.open("x",encoding="utf8",newline="\n") as f:
        json.dump(data,f,ensure_ascii=False,indent=2)
        f.write("\n")


def load(path):
    return json.loads(path.read_bytes())


def files():
    paths = [ROOT/p for p in life.inputs() if not p.endswith(("ambientHook.zh.txt","ambientHook.ts"))]
    paths += [BENCH/k for k in ("ablation300/factors.py","ablation300/trials.py","final/listeners.py",
                               "final/final_run.py","history/experiment_history.py")]
    paths += [HERE/k for k in ("render.mjs","renderer.ts.txt","baseline.zh.txt","challenges.py","test_controls.py",
                               "trial.py","sample.py","judge.txt","PROTOCOL.md")]
    return {p.relative_to(ROOT).as_posix():digest(p) for p in sorted(set(paths))}


def schedule():
    rng=random.Random(SEED)
    names=list(CASES)
    rng.shuffle(names)
    waves={}
    for name in names:
        arms=list(ARMS)
        rng.shuffle(arms)
        waves[name]=arms
    orders={a:rng.sample(list(CASES),len(CASES)//2) for a in ARMS[1:]}
    return waves,orders


def register(binary):
    checks=calibrate()
    waves,orders=schedule()
    r=trial.install()
    with r.sidecar(credentials=False) as raw:
        repo=raw.base/"project"
        repo.mkdir()
        draft=raw.api("ambient_hook_draft",repository=str(repo))
        request="@@CURRENT@@ $1 中文原文"
        require(render(draft,"base",request,product=True)==render(draft,"base",request),"baseline-drift")
        variants={}
        for name in ARMS:
            fake=dict(definitionPath="/demo/hook.json",scriptsDirectory="/demo/scripts",localData="/demo/local",
                      referenceDirectory="/demo/ref",statusPath="/demo/hook-status.json",checkCommand="pi-n --check-hook DEMO")
            s=render(fake,name,request)
            require(s.count(fake["checkCommand"])==1,"missing command")
            variants[name]=sha256(s.encode()).hexdigest()
    require(len(set(variants.values()))==len(ARMS),"duplicate-arm")
    save(META,dict(profile=PROFILE,seconds=300,binary=digest(binary),seed=SEED,
                   inputs=files(),jobs=waves,firstBase=orders,variants=variants,controls=checks))
    print("Frozen",len(waves)*len(ARMS),"slots with 80 control traces",flush=True)


def infrastructure(row):
    t=row.get("trace",{})
    if row["stage"] in ("setup","profile") or row.get("error","").split(":")[-1] in (
            "quota","auth","rate-limit","unavailable","source-did-not-emit-fixture"):
        return True
    if life.measure.valid_timeout(row):
        return False
    return not(t.get("profileOK") and t.get("requestsOK") and t.get("verified",0)>0
               and t["requests"]>=t["assistantRows"]==t["verified"]+t.get("transportStubs",0)
               and t["echoes"]==t["verified"])


def live(binary,parallel,allowed):
    meta=load(META)
    require(meta["jobs"]==schedule()[0] and meta["profile"]==PROFILE,"changed schedule")
    def guard():
        require(digest(binary)==meta["binary"] and files()==meta["inputs"],"changed inputs")
    guard()
    RAW.mkdir(exist_ok=True)
    run=trial.install()
    def wave(job):
        name,arms=job
        archive=RAW/(name+".json")
        if archive.exists():
            return
        guard()
        if allowed and name not in allowed:
            return
        for attempt in range(1,4):
            attempt_dir=RAW/(name+"-"+str(attempt))
            if attempt_dir.exists():
                continue
            attempt_dir.mkdir()
            print("START",name,attempt,time.strftime("%H:%M:%S"),flush=True)
            rows=[]
            with ThreadPoolExecutor(len(arms)) as pool:
                jobs=[pool.submit(run.one,a,name,1,{a:a}) for a in arms]
                for result in as_completed(jobs):
                    r=result.result()
                    if not r["pass"]:
                        r.pop("artifact",None)
                    save(attempt_dir/(r["arm"]+".json"),r)
                    rows.append(r)
                    print("REC",name,len(rows),r["stage"],int(r["seconds"]),
                          "audit-failed" if infrastructure(r) else "verified",flush=True)
            guard()
            if not any(infrastructure(r) for r in rows):
                save(archive,rows)
                print("LOCK",name,attempt,time.strftime("%H:%M:%S"),flush=True)
                return
            print("HOLD",name,[(r["stage"],r.get("error","")) for r in rows if infrastructure(r)],flush=True)
            return "blocked"
        return "blocked"
    waiting=iter([p for p in meta["jobs"].items() if not (RAW/(p[0]+".json")).exists() and (not allowed or p[0] in allowed)])
    with ThreadPoolExecutor(parallel) as p:
        active={p.submit(wave,j) for j in [next(waiting,None) for _ in range(parallel)] if j}
        blocked=False
        while active:
            job=next(as_completed(active))
            active.remove(job)
            if job.result()=="blocked":
                blocked=True
            if not blocked:
                j=next(waiting,None)
                if j:active.add(p.submit(wave,j))
        if blocked:
            raise SystemExit("Technical hold. Saved partial observations without mixing them.")


if __name__=="__main__":
    parser=argparse.ArgumentParser()
    op=parser.add_mutually_exclusive_group(required=True)
    op.add_argument("--register",action="store_true")
    op.add_argument("--live",action="store_true",help="Use paid OpenAI Luna Max in real isolated Direct runs")
    parser.add_argument("--parallel",type=int,choices=(1,2),default=1)
    parser.add_argument("--cases",nargs="+",choices=CASES)
    opt=parser.parse_args()
    binary=Path(os.environ["AMBIENT_BENCH_BINARY"]).resolve(strict=True)
    if opt.register:register(binary)
    else:live(binary,opt.parallel,opt.cases)

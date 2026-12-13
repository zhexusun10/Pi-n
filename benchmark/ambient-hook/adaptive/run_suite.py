"""Explicit live entry point. Default invocation only checks the current baseline and fixtures."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import random
import re
import subprocess

import suite
from suite import HERE, ROOT, CASES, OPEN, PROFILE, BASELINE, require, trace_trial, sample
import judge_astra
import judge

CANDIDATE = "candidate"


def guides(path=None):
    active = suite.baseline()
    result = {BASELINE: active}
    if path:
        alt = path.read_text(encoding="utf8")
        normalize = lambda s: "".join(s.split())
        retired = {normalize(p.read_text(encoding="utf8")) for p in suite.RETIRED}
        require(normalize(alt) not in retired | {normalize(active)}, "retired or duplicate guide")
        slots = lambda s: Counter(re.findall(r"@@[A-Z]+@@",s))
        require(slots(active)==slots(alt), "candidate changed draft fields")
        result[CANDIDATE] = alt
    return result


def render(templates):
    def request(draft, arm, description, selected=False):
        if arm == BASELINE:
            return trace_trial.render(draft,arm,description,selected)
        require(arm == CANDIDATE and arm in templates, "unregistered arm")
        form = dict(description=description)
        if selected:
            form.update(target="续接当前 Direct",continueCurrent=True)
        input_data = dict(destination=draft,form=form,guide=templates[arm])
        r = subprocess.run(["node",str(trace_trial.RENDERER)], input=json.dumps(input_data),
                           encoding="utf8", capture_output=True, check=True, timeout=40)
        require(r.stdout.count(draft["checkCommand"])==1 and draft["definitionPath"] in r.stdout, "wrong draft")
        return r.stdout
    return request


def inputs():
    files = [p for p in HERE.glob("*.py") if not p.name.startswith("test_")]
    files += [suite.REGISTER, *suite.RETIRED]
    return {**trace_trial.inputs(), **judge_astra.inputs(),
            **{p.relative_to(ROOT).as_posix(): sample.digest(p) for p in files}}


def schedule(cases, arms, seed):
    require(cases and len(cases)==len(set(cases)) and set(cases)<=set(CASES),"unknown or duplicate task")
    rng = random.Random(seed)
    names = rng.sample(cases,len(cases))
    jobs = {case:rng.sample(list(arms),len(arms)) for case in names}
    eligible = [c for c in names if c in OPEN]
    first = rng.sample(eligible,len(eligible)//2)
    return jobs, first


def blind_jobs(rows, first):
    if len(rows)!=2 or not all(r["pass"] and not r.get("excluded") for r in rows):
        return
    case = rows[0]["case"]
    if case not in OPEN:
        return
    pair = {r["arm"]:r for r in rows}
    require(set(pair)=={BASELINE,CANDIDATE} and all(
        r["case"]==case and r["stage"]=="done" and r.get("artifact") and not r.get("privacy")
        and r["trace"]["profileOK"] and not r["trace"]["credentialShown"]
        for r in rows), "unsafe ballot")
    order = [BASELINE,CANDIDATE] if case in first else [CANDIDATE,BASELINE]
    for pos in (0,1):
        a,b = [pair[k]["artifact"] for k in order]
        yield dict(case=case, arm=CANDIDATE, position=pos, order=order,
                   data=dict(**suite.rationale(case),A=a,B=b))
        order = order[::-1]


def vote_label(v):
    if v.get("identical"): return "tie"
    if v.get("unscored"): return None
    return judge.choose(v["attempts"][-1]["answer"]["overall"],v["order"])


def summary(groups, votes):
    """Keep both directions distinct. One preference plus a tie is not a win."""
    passes = Counter()
    for group in groups:
        for row in group:
            passes[row["arm"]] += int(row["pass"])
    by_case = {}
    for v in votes:
        pair = by_case.setdefault(v["case"], {})
        require(v["position"] not in pair,"duplicate direction")
        pair[v["position"]] = v
    verdicts = {}
    for name, pair in by_case.items():
        require(set(pair)=={0,1} and pair[0]["order"]==pair[1]["order"][::-1],"unpaired votes")
        first,second = map(vote_label,(pair[0],pair[1]))
        verdicts[name] = judge.verdict(first,second) if first and second else "unscored"
    return dict(cases=len(groups),passed=dict(passes),overall=verdicts)


def clean(data):
    line = json.dumps(data,ensure_ascii=False,separators=(",",":"))
    require(not re.search(r"(?i)bearer\s+\S+|sk-[a-z0-9_-]{20}|[a-z]:[\\/]|pin-hook-bench-|BEGIN .*PRIVATE KEY|SYNTHETIC-OTHER-",line),"possible local data")
    return line


def live(args, controls):
    output = args.out
    require(output.suffix==".jsonl","use a new .jsonl file")
    meta_file = output.with_suffix(".meta.json")
    vote_file = output.with_suffix(".votes.jsonl")
    cache = output.with_suffix(".attempts")
    require(not any(p.exists() for p in (output,meta_file,vote_file,cache)), "new archive required")
    binary = Path(os.environ["AMBIENT_BENCH_BINARY"]).resolve(strict=True)
    templates = guides(args.candidate)
    jobs, first = schedule(args.cases, templates, args.seed)
    meta = dict(inputs=inputs(), binary=sample.digest(binary), seed=args.seed, jobs=jobs,
                variants={k:suite.fingerprint(s) for k,s in templates.items()}, baseline=BASELINE,
                profile=PROFILE, seconds=300, observeSeconds=420, controls=controls, firstBaseline=first)
    output.parent.mkdir(exist_ok=True, parents=True)
    run = suite.install(render(templates))
    sample.save(meta_file,meta)

    def check():
        require(inputs()==meta["inputs"] and sample.digest(binary)==meta["binary"],"inputs changed")

    pairs, groups, votes = [], [], []
    with output.open("x",encoding="utf8",newline="\n") as out:
        for case, arms in jobs.items():
            group = []
            for arm in arms:
                check()
                row = trace_trial.finish(run.one(arm,case,1,{arm:arm}))
                out.write(clean(row)+"\n")
                out.flush()
                print(case,arm,row["stage"],row.get("error",""),flush=True)
                require(not row.get("excluded"), "technical error, retain this run separately")
                group.append(row)
            groups.append(group)
            pairs.extend(blind_jobs(group, first))
    check()
    if args.candidate:
        cache.mkdir()
        with vote_file.open("x",encoding="utf8",newline="\n") as stream:
            for job in pairs:
                check()
                vote = judge_astra.score(job, cache)
                votes.append(vote)
                stream.write(clean(vote)+"\n")
                stream.flush()
        check()
    print(clean(summary(groups,votes)))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--live",action="store_true",help="Run real paid Astra Low sessions")
    cli.add_argument("--out",type=Path)
    cli.add_argument("--candidate",type=Path,help="One new Chinese guide to compare with the current product")
    cli.add_argument("--seed",type=int,default=77731)
    group = cli.add_mutually_exclusive_group()
    group.add_argument("--cases",nargs="+",choices=CASES)
    group.add_argument("--all",action="store_true",help="All active tasks")
    args = cli.parse_args()
    if args.live and (not args.out or not (args.cases or args.all)):
        cli.error("Specify --out and either --cases or --all")
    if args.all or not args.cases: args.cases = CASES
    arms = guides(args.candidate)
    schedule(args.cases,arms,args.seed)
    checks = suite.calibrate()
    print("Checked",len(checks),"tasks,",sum(c["good"]+len(c["bad"]) for c in checks.values()),"controls")
    if args.live:
        live(args,checks)
    else:
        print("Offline only:",list(arms),list(args.cases))


if __name__=="__main__":
    main()

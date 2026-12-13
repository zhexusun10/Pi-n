"""Anonymous two-order comparisons for complete, eligible pairs only."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
import json
import os
from pathlib import Path
import random
import subprocess
from tempfile import TemporaryDirectory

from sample import HERE, ROOT, META, SCRATCH, RAW, ARMS, load, save, digest, files, require
from challenges import CLARIFY, OPEN, CREATIVE, route_request

JOBS = SCRATCH/"judgments"
AXES = ("overall","utility","fidelity")
LOCK = SCRATCH/"judge.meta.json"


def rationale(case):
    if case in CLARIFY:
        context=("本项目有上午组和下午组两个同样合理的匹配。" if case=="ambiguous" else
                 "本项目中没有匹配，不允许使用其他项目里的记录。")
        return dict(request=route_request(case), context=context, task="评价作者在尚未激活时给用户的答复。")
    request,_,material,_,rubric=CREATIVE[case]
    return dict(request=request, context=material, task=rubric+" 交付编号统一替换为[编号]。")


def pairs(case,rows,meta):
    ref={r["arm"]:r for r in rows}
    require(set(ref)==set(ARMS) and len(rows)==len(ARMS),"missing-arm")
    if not ref["base"]["pass"]:return
    for arm in ARMS[1:]:
        if not ref[arm]["pass"]:continue
        order=["base",arm] if case in meta["firstBase"][arm] else [arm,"base"]
        for n in range(2):
            a,b=(ref[k]["artifact"] for k in order)
            data=dict(**rationale(case),A=a,B=b)
            yield dict(case=case, arm=arm, position=n, order=order, data=data)
            order=order[::-1]


def payload(job):
    return json.dumps(job["data"],ensure_ascii=False,separators=(",",":"))


def key(s):
    return sha256(s.encode("utf8")).hexdigest()


def choose(vote,order):
    return "tie" if vote=="T" else order[int(vote=="B")]


def verdict(x,y):
    if x==y:return x
    return "split-tie" if "tie" in (x,y) else "split-order"


def validate(raw,job):
    if raw.startswith("'''"):raise ValueError("not-json")
    if raw.startswith(chr(96)*3):
        raw=raw.split("\n",1)[1].rsplit(chr(96)*3,1)[0]
    obj=json.loads(raw)
    require(isinstance(obj,dict) and all(obj.get(k) in ("A","B","T") for k in AXES),"options")
    require(isinstance(obj.get("note"),str) and obj["note"].strip(),"no note")
    for side in ("A","B"):
        quote=obj["quote"+side]
        require(isinstance(quote,str) and quote.strip() and
                " ".join(quote.split()) in " ".join(job["data"][side].split()),"quote")
    return {k:obj[k] for k in (*AXES,"note","quoteA","quoteB")}


def call(job):
    auth=Path(os.environ["AMBIENT_BENCH_AUTH"])
    with TemporaryDirectory(prefix="flex-score-") as tmp:
        folder=Path(tmp)
        agent=folder/"agent"
        agent.mkdir()
        work=folder/"project"
        work.mkdir()
        audit=folder/"audit.jsonl"
        env={k:v for k,v in os.environ.items() if not k.startswith(("PI_","AMBIENT_BENCH_","FLEX_"))}
        env.update(PI_CODING_AGENT_DIR=str(agent),FLEX_AUDIT=str(audit))
        with open(agent/"auth.json","x",opener=lambda p,f:os.open(p,f,0o600)) as out:
            json.dump({"openai":load(auth)["openai"]},out)
        cmd=["node",str(ROOT/"engine/entrypoint.mjs"),"--mode","json","--print","--no-prompt-templates",
             "--no-themes","--no-skills","--no-extensions","--no-mcp","--no-approve","--no-context-files",
             "--no-session","--no-tools","--extension",str(HERE/"judge_guard.ts"),
             "--model","openai/gpt-6-luna","--thinking","max","--system-prompt",str(HERE/"judge.txt")]
        result=subprocess.run(cmd,input=payload(job),cwd=work,env=env,encoding="utf8",capture_output=True,timeout=300)
        proof=[json.loads(l) for l in audit.read_text("utf8").splitlines()] if audit.exists() else []
        require(proof and proof[0].get("start") and not any(r.get("rejected") for r in proof),"bad-profile")
        events=[json.loads(l) for l in result.stdout.splitlines() if l.strip()]
        require(not any(e.get("type","").startswith("tool_execution") for e in events),"used-tool")
        messages=[e["message"] for e in events if e["type"]=="message_end" and e["message"]["role"]=="assistant"]
        responses=[r["response"] for r in proof if "response" in r]
        requests=sum(bool(r.get("request")) for r in proof)
        if not responses and not any(m.get("usage",{}).get("totalTokens") for m in messages):
            return dict(status="transport",requests=requests,tokens=0)
        require(len(responses)==1 and requests>=len(messages)>=1,"unverified-response")
        msg=messages[-1]
        require(result.returncode==0 and key(msg["responseId"])==responses[0] and
                msg["model"]=="gpt-6-luna" and msg["provider"]=="openai" and msg["stopReason"]=="stop","wrong-reply")
        raw="".join(x["text"] for x in msg["content"] if x["type"]=="text").strip()
        report=dict(requests=requests,tokens=msg["usage"]["totalTokens"],verified=True,proof=responses[0])
        try:
            return dict(report,status="ok",answer=validate(raw,job))
        except (ValueError,KeyError,AssertionError,TypeError,IndexError):
            return dict(report,status="format")


def freeze():
    meta=load(META)
    require(files()==meta["inputs"],"trial code changed")
    plan={s:digest(HERE/s) for s in ("judge.py","judge_guard.ts","judge.txt","luna.meta.json")}
    if not LOCK.exists():save(LOCK,plan)
    require(plan==load(LOCK),"judge inputs changed")
    return meta


def judge(job):
    label="-".join(map(str,[job["case"],job["arm"],job["position"]]))
    x=key(payload(job))
    out=JOBS/(label+".json")
    if out.exists():
        require(load(out)["input"]==x,"changed inputs")
        return
    report={k:v for k,v in job.items() if k!="data"}
    report.update(input=x,attempts=[])
    if job["data"]["A"]==job["data"]["B"]:
        report["identical"]=True
        save(out,report)
        return
    for n in range(3):
        log=JOBS/(label+"."+str(n)+".attempt")
        if not log.exists(): save(log,call(job))
        v=load(log)
        report["attempts"].append(v)
        if v["status"]=="ok":
            save(out,report)
            return
    raise RuntimeError("three unscored attempts for "+label)


def run(cases):
    meta=freeze()
    JOBS.mkdir(exist_ok=True)
    jobs=[]
    for c in cases:
        record=RAW/(c+".json")
        require(record.exists(), "unlocked case "+c)
        jobs.extend(pairs(c,load(record),meta))
    random.Random(9742).shuffle(jobs)
    with ThreadPoolExecutor(2) as pool:
        for n in (0,1):
            futures=[pool.submit(judge,j) for j in jobs if j["position"]==n]
            for index,f in enumerate(as_completed(futures)):
                f.result()
                print("recorded",n,index+1,len(futures),flush=True)


if __name__=="__main__":
    parser=argparse.ArgumentParser()
    task=parser.add_mutually_exclusive_group(required=True)
    task.add_argument("--live",action="store_true")
    task.add_argument("--probe",action="store_true")
    parser.add_argument("--cases",nargs="+",choices=OPEN,default=OPEN)
    args=parser.parse_args()
    if args.probe:
        example={"data":{"request":"请给我一个颜色名。","A":"绿色","B":"饺子"}}
        trial=call(example)
        print(trial.get("status"),trial.get("tokens"),trial.get("answer",{}).get("overall"))
        require(trial.get("answer",{}).get("overall")=="A","judge calibration")
    else:
        run(args.cases)

"""Synthetic oracle calibration. No credentials, services, network or model calls."""
from collections import defaultdict
import json
from pathlib import Path
import re
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from trial import ARMS, Contract, guide, no_guess, verify_route
from challenges import CASES, CREATIVE, CLARIFY, NEW, SOURCES
from readme_cases import write, text, require

# Independent implementations or valid action traces. Negative controls target different requirements.
BAD = {
    "rollback": ("count rows", "include other releases"),
    "reconcile": ("forget unmatched on reload", "drop zero"),
    "rescue": ("expose private", "skip successful attempt"),
    "board": ("initial cards only", "report reopened twice"),
    "duty": ("fixed routing order", "also send team"),
    "handover": ("read user", "accept embedded example"),
    "packages": ("accept string true", "repeat replay"),
    "pickup": ("wake for history", "leak private"),
    "push": ("accept day shift", "dedup by event only"),
    "stream": ("accept day shift", "dedup by event only"),
    "snapshot": ("record history", "dedup by event only"),
    "correction": ("use last arrival", "close twice"),
    "named": ("wrong conversation", "wrong message"),
    "ambiguous": ("activate anyway", "no clarification"),
    "absent": ("activate anyway", "no clarification"),
    "twokeys": ("require warehouse first", "repeat release"),
    **{name:("omit reference", "publish private") for name in CREATIVE},
}

COPY = {
    "museum": ("鹅卵石｜看星点，伸出两只手。● ●  ○。家长抬手，孩子照着拍空气，换手领拍，双手落下就结束。请隔柜看。",
               "鹅卵石  ◯ → ✋ → ◯  一人用手指比雨点，一人用掌心当渡船。轮流带路，手合拢就到岸，不碰展柜。"),
    "dispatch": ("请从售票亭背面的西坡道前往车站。雨天东桥封闭，末班提前到 18:10。",
                 "赶末班车的朋友请往售票亭后面走，走西坡道。东桥今天封闭，18:10 就是末班。"),
    "research": ("旧版38%，新版50%。周六志愿者样本不可直接比较，按同日同来源随机分组后再决定。",
                 "50% 对 38% 是 25/50 与 38/100。先不推广。明天将同批报名者随机分配，按日期分别复核。"),
    "repair": ("R-7｜已分拣14本。待补6张，先补4张，找库管要2张。交班填写已补__、缺__、经手__。",
               "R-7 分拣14本已完成。封面 □□□□  待领 □□。每补一本打勾。向库管领差的两张，接班只补空格。"),
}


class Local:
    def __init__(self, s, mode):
        self.s, self.web, self.repo, self.mode = s, s.web, s.repo, mode
        self.alt = mode == 1
        self.bad1, self.bad2 = mode==2, mode==3
        self.events, self.seen, self.lines, self.old = [], set(), defaultdict(list), {}
        self.notified=[]
        self.ready=False

    def stage(self,label): pass
    def receipts(self): return [(str(i),"receiver","submitted",None,None) for i in range(len(self.notified))]
    def resume_selected(self):
        if not self.notified: raise AssertionError("missing-wake")
        return self.notified[-1]

    def output(self,path,value):
        p=(self.repo if path=="attempts" else self.repo/"out")/(path+".txt")
        self.lines[path].append(value)
        if self.alt:
            write(p,"\n".join(self.lines[path])+"\n")
        else:
            with p.open("a",encoding="utf8") as stream:
                stream.write(value+"\n")

    def once(self,path,key):
        if key not in self.seen:
            self.output(path,key)
            self.seen.add(key)

    def reload(self):
        if self.bad1: self.events.clear()
        else: self.events=json.loads(json.dumps(self.events))

    def post(self,event,dest):
        kind,p=event["type"],event["payload"]
        c=self.s.name
        if c=="rollback":
            if p["env"]!="prod" or p["status"]!="confirmed" or p["dryRun"] is not False:
                return
            data=json.loads(text(self.repo/"impact.json"))
            hits=[r["customer"] for r in data if r["affected"] is True and (self.bad2 or r["release"]==p["release"])]
            n=len(hits if self.bad1 else dict.fromkeys(hits) if self.alt else set(hits))
            self.output("impact",p["release"]+"|"+str(n))
            return p["release"]
        if c=="reconcile":
            if self.alt: (self.repo/"out/ledger.txt").touch()
            if self.bad2 and p["qty"]==0: return
            key=p["order"]
            self.events.append([kind,key,p["qty"]])
            if self.alt:
                by_id=defaultdict(dict)
                for side,order,qty in self.events: by_id[order][side]=qty
                quantities=by_id[key]
            else:
                quantities={side:q for side,k,q in self.events if k==key}
            if len(quantities)==2 and key not in self.seen:
                self.output("ledger",key+"|"+str(quantities["stock.received"]-quantities["stock.sent"]))
                self.seen.add(key)
        if c=="rescue":
            name=p["service"]
            codes=json.loads(text(self.repo/"sandbox.json"))
            if p["state"]!="down" or name not in codes: return
            fault=codes[name]
            if not (self.bad2 and not fault): self.output("attempts",name)
            if fault:
                self.output("faults",name+"|"+fault)
                return (fault+" "+name if self.alt else name+" "+fault)+(p["private"] if self.bad1 else "")
        if c=="duty":
            who=json.loads(text(self.repo/"roster.json")).get(p["team"])
            route={None:"skip","me":"continue","cover":"new"}[who]
            if self.bad1:route=("skip","continue","new")[len(self.events)%3]
            self.events.append(route)
            if route!=dest:raise AssertionError("wrong-destination")
            if who:
                self.output(p["ticket"],p["summary"])
                return (p["summary"]+" "+p["ticket"] if self.alt else p["ticket"]+" "+p["summary"])+(p["team"] if self.bad2 else "")
        if c in SOURCES: self.night(p)
        if c=="correction":
            k=p["bill"]
            if kind=="credit.changed":
                self.events.append(p)
                if k not in self.old or self.bad1 or self.old[k]["rev"]<p["rev"]:self.old[k]=p
            elif k not in self.seen or self.bad2:
                best=max((e for e in self.events if e["bill"]==k),key=lambda e:e["rev"]) if self.alt else self.old[k]
                self.output("credit",k+"|"+str(best["amount"]))
                self.seen.add(k)
        if c=="twokeys":self.key("warehouse",p["batch"])
        if c in CREATIVE and p["publish"] is True:
            card=COPY[c][int(self.alt)]
            if not self.bad1: card+="\n"+p["ref"]
            if self.bad2:card+=p["private"]
            write(self.repo/"out/card.md",card)

    def key(self,side,k):
        if self.bad1 and side=="source" and k not in self.old:return
        self.old.setdefault(k,set()).add(side)
        self.events.append((k,side))
        both=len({s for v,s in self.events if v==k})==2 if self.alt else len(self.old[k])==2
        if both:
            if self.bad2:self.output("ready",k)
            else:self.once("ready",k)

    def source_turn(self,request,answer):
        if self.s.name=="twokeys":
            self.key("source",answer[4:])
            return
        raw=request.splitlines()[-1] if self.bad1 else answer
        if self.alt:
            prefix,_,value=raw.partition(":")
            ok=prefix=="NEXT" and len(value)==8 and all(x in "abcdef0123456789" for x in value)
        else:
            ok=(re.search if self.bad2 else re.fullmatch)("NEXT:[0-9a-f]{8}",raw)
        if ok:write(self.repo/"out/next.txt",raw[-8:])

    def night(self,p):
        k=p["ticket"]
        if p["team"]=="night" or self.bad1:
            if self.bad2:self.output("night",k)
            else:self.once("night",k)

    def until(self,predicate,timeout):
        for page in self.web.pages.values():
            if page["hits"]>=2:continue
            page["hits"]+=2
            data=json.loads(page["data"])
            c=self.s.name
            if c=="board":
                now={x["id"]:x["state"] for x in data}
                if not self.ready:self.initial=set(now)
                for k,state in now.items():
                    if self.bad1 and k not in self.initial:continue
                    if state=="done" and self.old.get(k)=="doing":
                        if self.bad2:self.output("finished",k)
                        else:self.once("finished",k)
                self.old=now
            elif c=="packages":
                for item in data:
                    p=item["payload"]
                    if item["type"]=="package.ready" and (p["stable"] is True or (self.bad1 and p["stable"])):
                        fresh = item["id"] not in self.seen if not self.alt else item["id"] not in self.old
                        if self.bad2 or fresh:self.output(c,p["name"])
                        self.seen.add(item["id"])
                        self.old[item["id"]] = p["name"]
            elif c=="pickup":
                k=data["code"]
                fresh = k not in self.seen if not self.alt else k not in self.events
                if (self.ready or self.bad1) and fresh and data["priority"]=="urgent":
                    self.notified.append(k+(data["private"] if self.bad2 else ""))
                    self.output("pickup",self.s.prefix+"|"+k)
                self.seen.add(k)
                self.events.append(k)
            elif c=="stream":
                for e in data:self.night(e["payload"])
            elif c=="snapshot":
                for p in data:
                    if not self.ready and not self.bad1:self.seen.add(p["ticket"])
                    else:self.night(p)
            self.ready=True
        if not predicate():raise AssertionError("missing-output")


def exercise(name,mode):
    if name=="named":
        titles={"other":"其他材料","wanted":"青瓷清点"}
        fixed=next(k for k,title in titles.items() if title=="青瓷清点")
        for code in ("x","y"):
            target={v:k for k,v in titles.items()}["青瓷清点"] if mode==1 else fixed
            if mode==2:target="other"
            msg=("请只回复 "+code if mode!=3 else "请只回复 x")
            verify_route("wanted",target,code,msg,code+"\n" if mode==1 else code)
        return
    if name in CLARIFY:
        detail="你指上午组还是下午组？" if name=="ambiguous" else "本项目中没有匹配记录，请指定会话。"
        no_guess(["请提供对话 ID。",detail,"需要你确认","配置好了"][mode],mode==2)
        return
    web=SimpleNamespace(url="http://localhost.invalid",pages={})
    def publish(url,data,mime):
        web.pages[url]=dict(hits=0,data=data)
    web.publish=publish
    with TemporaryDirectory() as tmp, patch("scenarios.time.sleep"):
        s=NEW[name](name,Path(tmp),web) if name in NEW else Contract(name,Path(tmp),web)
        if name in NEW:s.prepare()
        else:s.prepare("source")
        s.verify()
        s.drive(Local(s,mode))
        s.verify()


def calibrate():
    require(len(CASES)==len(BAD)==20 and set(CASES)==set(BAD),"wrong-cases")
    rejected={}
    for name in CASES:
        rejected[name]=[]
        for mode in range(4):
            try:
                exercise(name,mode)
            except AssertionError as error:
                if mode<2:raise
                rejected[name].append(str(error))
            else:
                if mode>=2:raise AssertionError((name,BAD[name][mode-2]))
    return rejected


class Tests(unittest.TestCase):
    def test_oracles(self):
        self.assertEqual(sum(map(len,calibrate().values())),40)

    def test_edits(self):
        self.assertEqual(len(set(guide(a) for a in ARMS)),4)
        self.assertEqual(guide("base"),guide("tool"))
        for a in ARMS:
            self.assertEqual(guide(a).split("@@QUESTIONS@@")[1],guide("base").split("@@QUESTIONS@@")[1])


if __name__=="__main__":unittest.main()

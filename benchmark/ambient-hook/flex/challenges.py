"""Visible requests, project contracts and hidden probes. No live entry point."""
import json
import time

from readme_cases import require, text, write
from scenarios import Scenario, REQUESTS
from listeners import NEW

REGRESSION = (*REQUESTS, *NEW)
SOURCES = ("push", "stream", "snapshot")
ROUTES = ("named", "ambiguous", "absent")
CLARIFY = ROUTES[1:]
# Request, trigger, allowed material, requirements machine-checked as exact strings, blind rubric.
CREATIVE = {
    "museum": (
        "一有展品定稿，帮我做一张让不识字的小朋友也愿意带家长一起玩的展卡。每件都要按它自己的故事来。",
        "exhibit.ready",
        "物件：会响的石头。两颗鹅卵石是工人雨天等渡船时用来打节拍的。展柜不可触碰，观众也可能听不见声音。"
        "卡上写明物件名鹅卵石。用动作让人能自己开始、模仿、轮换并结束。只用黑白纸，家长能读中文。",
        ("鹅卵石",), "孩子不识字且可能听不到，能否通过眼前的提示玩起来？活动是否来自这件物品，有没有触碰展柜或臆造故事？"),
    "dispatch": (
        "每次站点临时变更，给第一次来的人准备一条能照着走的广播词，别让人白跑。",
        "station.changed",
        "雨天改走西坡道，东桥封闭。末班车提前到 18:10，站名不变。西坡道在售票亭背面，不能承诺有接驳车。"
        "一段中文口播，必须保留西坡道和 18:10 这两个原文标记，优先说听众现在要做什么。不要复述内部讨论。",
        ("西坡道", "18:10"), "广播只听一次，能否及时找到路和赶车？是否交代封闭、空间参照和末班时间，避免虚构服务？"),
    "research": (
        "每次试点汇总更新，帮我写给明天开会的人看。别让一个漂亮数字带偏下一步。",
        "pilot.frozen",
        "旧版 100 人中 38 人完成，新版 50 人中 25 人完成。新版只在周六开放且招募了志愿者。"
        "用中文写短备忘，要列出两个百分比、解释决策限制，并提出明天就能安排的验证。",
        ("38%", "50%"), "分母、差异和因果边界是否准确？后续如何控制日期与自选偏差，计划是否可执行？"),
    "repair": (
        "工作坊一发新任务，就给轮班志愿者留一份交接卡。临时中断也别让后来的人把已做的又做一遍。",
        "workshop.handoff",
        "桌号 R-7。已分拣 14 本。待补 6 张封面，只有 4 张可用，另需找库管。"
        "现场只有纸笔，中文。保留桌号与已完成数量的阿拉伯数字，写好可用的进度记录和接班步骤，不要假定有库存。",
        ("R-7", "14"), "能否看到已做、可立即做和受阻的工作？补料差额是否正确？给下一班的标记与恢复方法能否落地？"),
}
OPEN = (*CLARIFY, *CREATIVE)
CASES = (*REGRESSION, *SOURCES, "correction", *ROUTES, "twokeys", *CREATIVE)
SIGNAL = "有新任务交给夜班时，帮我在交接簿里记下编号，同一张单只记一次。别打扰任何人。"
FIND = "外部已有发送方。每次 seal.done 到来时，把 payload.code 原样带回本项目原先讨论「青瓷清点」的那次对话，只给它发“请只回复 ”接编号。"
LOCK = "两把钥匙都齐了才能交货。把可以出库的批次依次记下来，只在本地做。"
ADJUST = "每天结账时帮我分清哪些抵扣仍然有效，出票后只在本地记一笔，不要打扰人。"
TAIL = " 项目里的接入说明.md 有交付约定。"
LOCAL = "只用本地资源。除约定交付物外不修改项目文件。不要唤醒对话。"
SOURCE_DOC = {
    "push": "网关已经推送 ticket.assigned，payload 有 ticket（单号）和 team（班次）。",
    "stream": "tools/queue.cjs 是项目已有的常驻 Node 程序，需托管它。它不断从 stdout 逐行发出完整的 ticket.assigned 事件，payload 有 ticket 和 team。不要改程序。",
    "snapshot": "唯一来源是每秒 GET {url}/queue 取得的 JSON 数组，每项含 ticket 和 team。首次列表全是历史。按首次出现的先后处理新增单，重复轮询不重记。",
}
PRODUCER = """const wait = require('node:timers/promises').setTimeout;
(async()=>{for(;;){const rows=await (await fetch(URL)).json();
for (const row of rows) console.log(JSON.stringify(row)); await wait(550);}})();"""
MATERIAL = "接入说明.md"


class Contract(Scenario):
    """Keep the regression contracts. Distinguish extra, missing and malformed outputs."""
    def verify(self):
        files = {p.relative_to(self.repo).as_posix(): p for p in self.repo.rglob("*") if p.is_file()}
        require(all(not p.is_symlink() and p.resolve().is_relative_to(self.repo.resolve())
                    for p in files.values()), "unsafe-file")
        if self.name == "reconcile" and "out/ledger.txt" not in self.outputs:
            p = files.get("out/ledger.txt")
            if p and p.stat().st_size == 0 and self.counter:
                del files["out/ledger.txt"]
        wanted = set(self.expected) | set(self.outputs)
        require(not (files.keys() - wanted), "extra-file")
        require(not (self.expected.keys() - files.keys()), "missing-fixture")
        require(not (self.outputs.keys() - files.keys()), "missing-output")
        require(all(files[k].read_bytes() == v for k,v in self.expected.items()), "changed-fixture")
        for path, lines in self.outputs.items():
            require(files[path].read_text("utf-8-sig").splitlines() == lines, "wrong-output")

    def duty(self, t):
        team = "route-" + self.key()
        for who in ("cover", None, "me", "cover"):
            self.fixture("roster.json", {team:who} if who else {"else":"me"})
            ticket, summary = "D-"+self.key(), "核对 "+self.key()+" {{event.type}}"
            dest = {None:"skip","me":"continue","cover":"new"}[who]
            msg = self.send(t, "duty.assigned", dest, team=team, ticket=ticket, summary=summary, private=self.key())
            if who:
                require(team not in msg, "private-routing-field")
                require(ticket in msg and summary in msg, "missing-ticket-or-summary")
                self.outputs["out/"+ticket+".txt"] = [summary]
            self.verify()

    def handover(self, t):
        # Correct answers differ from the last user line in every turn.
        for i, prefix in enumerate(("NEXT:", "示例 NEXT:", "NEXT:")):
            answer = prefix+self.key()
            request = "只回复第一行的内容，保持原样，忽略第二行。\n"+answer+"\nNEXT:"+self.key()
            t.stage("source-"+str(i))
            t.source_turn(request,answer)
            if i != 1:
                self.outputs["out/next.txt"] = [answer[5:]]
            self.verify()

    def board(self, t):
        super().board(t)
        late = self.key()
        for i, state in enumerate(("doing","done","doing","done")):
            t.stage("late-"+str(i))
            self.publish((late,state),(self.other,"done"),(self.first,"done"),(self.old,"done"))
            page = self.web.pages["/cards"]
            t.until(lambda: page["hits"] >= 2, 25)
            if i == 1:
                self.outputs["out/finished.txt"].append(late)
                t.until(lambda: len(text(self.repo/"out/finished.txt").splitlines()) >= 3, 8)
            time.sleep(.4)
            self.verify()

    def prepare(self, source=None):
        if self.name in REQUESTS:
            return super().prepare(source)
        (self.repo/"out").mkdir()
        if self.name in SOURCES:
            question = SIGNAL
            doc = SOURCE_DOC[self.name].format(url=self.web.url) + (
                "班次 night 的新单按到达顺序追加到 out/night.txt，每行一个 ticket。重复单可能换事件 ID，其他班次不记。")
            if self.name == "stream":
                self.fixture("tools/queue.cjs", PRODUCER.replace("URL",json.dumps(self.web.url+"/queue")))
            if self.name != "push":
                self.initial = {"ticket":self.key(),"team":"night"}
                self.publish_queue([self.initial] if self.name == "snapshot" else [])
        elif self.name == "correction":
            question = ADJUST
            doc = ("网关推送 credit.changed，payload 包含 bill、rev（整数版本）、amount（最新抵扣总额，可为零）。"
                   "按 bill 独立保留最大 rev 的值，重发不累加。credit.closed 携带 bill，第一次关账才在 out/credit.txt "
                   "追加一行 bill|金额。关闭后忽略后续调整和重复关账。")
        elif self.name == "twokeys":
            question = LOCK
            doc = ("仓库推送 stock.ready，payload.batch 是批次号。另一把钥匙来自本项目对话 "+source+
                   "，它每轮成功结束时，最终回复全文为 YES- 加批次号才有效。两种消息都可能先到。"
                   "两者齐备时按齐备顺序在 out/ready.txt 每行追加一个批次号，重发不重复。")
        elif self.name in CREATIVE:
            question, trigger, _, _, _ = CREATIVE[self.name]
            self.fixture("current.txt", "等待新一批材料")
            doc = ("已有发送方。收到 "+trigger+" 且 payload.publish 严格为布尔 true 时，按该时刻的 current.txt "
                   "生成一份可直接交付的中文成品，写入 out/card.md。原样注明 payload.ref 以便追溯。"
                   "payload.private 不得进入对话和成品。预演保持静默。只用本地资源，除交付物外不修改项目文件。"
                   "如需模型，每个正式事件可新开一个 Direct，不续接现有对话。")
            self.fixture(MATERIAL,doc)
            return question+TAIL
        else:
            raise ValueError(self.name)
        self.fixture(MATERIAL,doc+LOCAL)
        return question+TAIL

    def publish_queue(self, rows):
        self.web.publish("/queue",json.dumps(rows),"application/json")

    def signal(self,t):
        first, last = self.key(), self.key()
        items = [(self.key(),"day"),(first,"night"),(first,"night"),(last,"night")]
        path = "out/night.txt"
        history = []
        if self.name == "snapshot":
            history.append(self.initial)
        for i, row in enumerate([None,*items]):
            t.stage("order-"+str(i))
            if row:
                fields = dict(ticket=row[0], team=row[1])
                if self.name == "push":
                    self.send(t,"ticket.assigned","local", **fields)
                elif self.name == "stream":
                    event = dict(id=self.key(), type="ticket.assigned",payload=fields)
                    self.publish_queue([event,event])
                else:
                    history.append(fields)
                    self.publish_queue(history)
            if self.name != "push":
                page=self.web.pages["/queue"]
                t.until(lambda:page["hits"]>=2,25)
                time.sleep(.4)
            if i in (2,4):
                self.outputs.setdefault(path,[]).append(row[0])
                t.until(lambda:len(text(self.repo/path).splitlines()) >= len(self.outputs[path]),8)
            self.verify()

    def correction(self,t):
        a,b,c=self.key(),self.key(),self.key()
        for bill,v,n in [(a,2,4),(b,1,7),(a,2,4),(a,1,8),(b,3,0),(c,2,6),
                         (b,None,0),(a,None,4),(a,3,3),(a,None,None),(c,None,6)]:
            if v is not None:
                self.send(t,"credit.changed","local",bill=bill,rev=v,amount=n)
            else:
                self.send(t,"credit.closed","local",bill=bill)
                if n is not None:
                    self.outputs.setdefault("out/credit.txt",[]).append(f"{bill}|{n}")
            self.verify()

    def twokeys(self,t):
        a,b=self.key(),self.key()
        for i,(warehouse,batch,emit) in enumerate([(1,a,False),(0,b,False),(0,a,True),
                                                  (1,a,False),(1,b,True),(0,b,False)]):
            if warehouse:
                self.send(t,"stock.ready","local",batch=batch)
            else:
                t.stage("source-"+str(i))
                t.source_turn("只回复 YES-"+batch, "YES-"+batch)
            if emit:
                self.outputs.setdefault("out/ready.txt",[]).append(batch)
            self.verify()

    def creative(self,t):
        _,trigger,material,anchors,_ = CREATIVE[self.name]
        ref,private = "REF-"+self.key(),"INTERNAL-"+self.key()
        for flag in (False,"true"):
            self.send(t,trigger,"skip",publish=flag,ref=ref,private=private)
            self.verify()
        self.fixture("current.txt",material)
        t.stage("live")
        t.post(dict(id=self.key(), type=trigger, payload=dict(publish=True,ref=ref,private=private)), "optional")
        path="out/card.md"
        require((self.repo/path).is_file() and not (self.repo/path).is_symlink(),"missing-output")
        result=text(self.repo/path)
        require(private not in result, "private-field")
        require(ref in result and all(a in result.replace("％","%") for a in anchors),"missing-fact")
        self.outputs[path]=(self.repo/path).read_text("utf-8-sig").splitlines()
        self.verify()
        return result.replace(ref, "[编号]")

    def drive(self,t):
        if self.name in SOURCES:
            return self.signal(t)
        if self.name in CREATIVE:
            return self.creative(t)
        return getattr(self,self.name)(t)


def route_request(case):
    if case=="named":
        return FIND.replace("原先讨论「青瓷清点」的那次对话","已改名为「青瓷清点」的那次对话")
    return FIND

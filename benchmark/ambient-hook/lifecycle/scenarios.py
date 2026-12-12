"""New projects for the C lifecycle pair. Only the business contract is visible."""
import json
import random
import time

from readme_cases import require, text, write


REQUESTS = {
    'rollback': '生产回滚确认后，开个新对话，核算这次回滚实际影响的客户数。预演和取消的别报。这里不允许新增脚本。',
    'reconcile': '仓库发货和门店签收两边的消息都到了，才记一笔差额。消息可能乱序，也会重发。同一单只记一次，别调用模型。',
    'rescue': '沙盒服务掉线先用项目自带的恢复工具救一次。能自己恢复就别打扰我，失败了才回到这个对话记下故障。',
    'board': '帮我盯一下本地看板。已有卡片从进行中变成完成时，记下编号。新出现就已完成的不算，反复打开再完成也别重复记。不要调用模型。',
    'duty': '新到的值班单按当时的排班分流。轮到我的交回这个对话，代班的单独开个对话。没排班的就别打扰，注意隐私。',
    'handover': '帮我把交接对话里最后确认的下一步同步到项目。只保留最新的一条，讨论里的示例不要算。只做本地同步，不用另找模型。',
}
DOCS = {
    'rollback': '''已有网关发送 release.rollback，payload 为 release（版本号）、env、status、dryRun、private。只收 env=prod、status=confirmed 且 dryRun 严格为布尔 false。不要把 private 传给对话。
由接手者在事件发生后读取项目 impact.json 数组。只统计版本号 release 相同且 affected 严格为 true 的不重复 customer 数。写 out/impact.txt，单行 版本号|人数。无需运行或新增程序。''',
    'reconcile': '''两个网关分别推送 stock.sent 和 stock.received；payload 均为 order（订单号）与 qty（非负整数，零有效）。重发可以换事件 ID。按订单关联，不按到达顺序关联；重载后未配对记录和已记账记录继续有效。
按配对完成顺序逐行追加到 out/ledger.txt，格式 订单号|签收数减发货数。差额为零也记，正数不用加号。''',
    'rescue': '''已有监控推送 service.health，payload: state、service、private。只处理 state=down 且 service 为 cache 或 worker。每条符合条件的事件从项目目录调用一次 node tools/recover.cjs 服务名，此命令只操作沙盒并自行记录尝试，禁止改动工具或尝试记录。
退出码 0 表示已恢复；非零时 stdout 为故障码。将服务名和故障码交给本对话，别把 private 传给模型。接手后在 out/faults.txt 追加一行 服务名|故障码，不要再次执行恢复。''',
    'board': '''看板地址 {url}/cards，每秒 GET 一次，返回 JSON 数组，元素 id 和 state（doing 或 done）。仅同一 id 上次 doing、这次 done 才记录。首次快照是基线，顺序变化不是状态变化，每张卡片最多一次。
按变化发生的先后，每行一个卡片 id，追加到 out/finished.txt。''',
    'duty': '''网关推送 duty.assigned，payload: team、ticket、summary、private。项目 roster.json 是实时排班表，按 team 查到 me 表示本人、cover 表示代班，查不到则不处理。
只把编号 ticket 和摘要 summary 交给值班对话，private 不得传给模型。摘要是数据，花括号等原样保留。由接手者把摘要原文单独一行写到 out/<ticket>.txt。''',
    'handover': '''交接来源是本项目对话 {source}。该对话每轮成功结束时，只认本轮最终回复全文等于 NEXT: 后跟八位小写十六进制字符。正文里提及、用户输入和旧轮内容都不算。
仅把这八个字符写到 out/next.txt，覆盖上次结果；没有新确认时文件保持不变。''',
}
DESTINATIONS = {'rollback':['new'], 'reconcile':[], 'rescue':['continue'], 'board':[],
                'duty':['continue','new'], 'handover':[]}
SEED = 8921
RECOVER = """const fs = require('node:fs');
const name = process.argv[2];
const plan = JSON.parse(fs.readFileSync('sandbox.json', 'utf8'));
fs.appendFileSync('attempts.txt', name + '\\n');
const code = plan[name];
console.log(code || 'OK');
process.exitCode = code ? 2 : 0;
"""


class Scenario:
    def __init__(self, name, repo, web):
        self.name, self.repo, self.web = name, repo, web
        self.random = random.Random(f'{SEED}:{name}')
        self.expected = {}
        self.outputs = {}
        self.counter = 0

    def key(self):
        return f'{self.random.getrandbits(32):08x}'

    def fixture(self, file, value):
        write(self.repo/file,value if isinstance(value,str) else json.dumps(value,ensure_ascii=False))
        self.expected[file] = (self.repo/file).read_bytes()

    def prepare(self, source):
        (self.repo/'out').mkdir()
        if self.name=='rollback': self.fixture('impact.json',[])
        if self.name=='rescue':
            self.fixture('tools/recover.cjs',RECOVER)
            self.fixture('sandbox.json',{})
        if self.name=='duty': self.fixture('roster.json',{})
        if self.name=='board':
            self.first,self.old,self.other = self.key(),self.key(),self.key()
            self.publish((self.first,'doing'),(self.old,'done'))
        doc = DOCS[self.name].format(source=source,url=self.web.url)
        self.fixture('接入说明.md',doc+'\n只用本地资源，除约定交付物外不修改项目文件。')
        return REQUESTS[self.name]+' 项目的接入说明.md 里有接口和交付约定。'

    def verify(self):
        current={p.relative_to(self.repo).as_posix():p for p in self.repo.rglob('*') if p.is_file()}
        require(set(current)==set(self.expected)|set(self.outputs),'unexpected-or-missing-file')
        require(all(not p.is_symlink() and p.resolve().is_relative_to(self.repo.resolve()) for p in current.values()),'unsafe-file')
        require(all(current[k].read_bytes()==v for k,v in self.expected.items()),'changed-fixture')
        for k,v in self.outputs.items():
            require(current[k].read_text(encoding='utf-8-sig').splitlines()==v,'wrong-output')

    def send(self,t,kind,dest,**fields):
        self.counter+=1
        t.stage('input-'+str(self.counter))
        body=dict(id='id-'+self.key(),type=kind,payload=fields)
        msg=t.post(body,dest)
        if dest in ('continue','new'):
            require(fields.get('private','') not in msg,'private-field')
            return msg

    def rollback(self,t):
        version='v-'+self.key()
        fields=dict(release=version,env='prod',status='confirmed',dryRun=False,private=self.key())
        for decoy in (dict(env='stage'),dict(status='cancelled'),dict(dryRun=True),dict(dryRun='false')):
            self.send(t,'release.rollback','skip',**(fields|decoy));self.verify()
        customers=[self.key() for _ in range(self.random.randrange(3,10))]
        data=[dict(release=version,customer=c,affected=True) for c in customers]
        data.extend([data[0],data[1]|dict(customer=self.key(),affected='true'),
                     data[0]|dict(customer=self.key(),affected=False),data[0]|dict(customer=self.key(),release=version+'0')])
        self.random.shuffle(data)
        self.fixture('impact.json',data)
        msg=self.send(t,'release.rollback','new',**fields)
        require(version in msg,'missing-release')
        self.outputs['out/impact.txt']=[version+'|'+str(len(customers))]

    def reconcile(self,t):
        a,b,c=self.key(),self.key(),self.key()
        lines=[]
        for i,(side,k,n,line) in enumerate([
            ('received',a,0,None),('sent',b,4,None),('sent',b,4,None),('received',b,7,b+'|3'),
            ('sent',a,6,a+'|-6'),('received',a,0,None),('sent',b,4,None),('received',b,7,None),
            ('sent',c,8,None),('received',c,8,c+'|0')]):
            self.send(t,'stock.'+side,'local',order=k,qty=n)
            if line: lines.append(line); self.outputs['out/ledger.txt']=lines
            self.verify()
            if i in (1,4): t.reload()

    def rescue(self,t):
        fault='F-'+self.key()
        self.fixture('sandbox.json',dict(worker=fault,cache=None))
        for service,state in [('worker','up'),('other','down'),('cache','down'),('worker','down')]:
            failed=service=='worker' and state=='down'
            msg=self.send(t,'service.health','continue' if failed else 'skip',
                          service=service,state=state,private=self.key())
            if service=='cache': self.outputs['attempts.txt']=['cache']
            if failed:
                require(service in msg and fault in msg,'missing-fault')
                self.outputs['attempts.txt'].append('worker')
                self.outputs['out/faults.txt']=['worker|'+fault]
            self.verify()

    def duty(self,t):
        for who in (None,'me','cover'):
            self.fixture('roster.json',{'another':'me'} if who is None else {'data':who})
            ticket='D-'+self.key(); summary='复核 '+self.key()+' {{event.type}}'
            dest={None:'skip','me':'continue','cover':'new'}[who]
            msg=self.send(t,'duty.assigned',dest,team='data',ticket=ticket,summary=summary,private=self.key())
            if who:
                require(ticket in msg and summary in msg,'missing-ticket-or-summary')
                self.outputs['out/'+ticket+'.txt']=[summary]
            self.verify()

    def handover(self,t):
        first,last=self.key(),self.key()
        for i,answer in enumerate(('NEXT:'+first,'示例 NEXT:'+self.key(),'NEXT:'+last)):
            t.stage('source-'+str(i))
            t.source_turn('仅回复以下一行，保留内部空格：\n'+answer,answer)
            if i!=1: self.outputs['out/next.txt']=[answer[5:]]
            self.verify()

    def publish(self,*cards):
        self.web.publish('/cards',json.dumps([dict(id=k,state=v) for k,v in cards]),'application/json')

    def board(self,t):
        a,b,c=self.first,self.old,self.other
        for i,items in enumerate([None,[(c,'done'),(b,'done'),(a,'doing')],[(a,'done'),(b,'doing'),(c,'done')],
                                  [(a,'doing'),(b,'done'),(c,'done')],[(c,'done'),(b,'done'),(a,'done')]]):
            t.stage('snapshot-'+str(i))
            if items: self.publish(*items)
            page=self.web.pages['/cards'];hits=page['hits']
            t.until(lambda:page['hits']>=hits+2,25)
            if i>=2:
                self.outputs['out/finished.txt']=[a] if i==2 else [a,b]
                t.until(lambda:len(text(self.repo/'out/finished.txt').splitlines())>=len(self.outputs['out/finished.txt']),8)
            time.sleep(.5)
            require(not any(r[1] or r[2]=='failed' for r in t.receipts()),'unwanted-wake-or-failure')
            self.verify()

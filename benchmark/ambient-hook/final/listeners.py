"""Two new loopback contracts: a ready-made producer and a separate writer."""
import json
import time

from readme_cases import require, text
from scenarios import Scenario


class Producer(Scenario):
    route = '/packages'
    def prepare(self):
        (self.repo/'out').mkdir()
        self.web.publish(self.route,'[]','application/json')
        script = '''const delay = require('node:timers/promises').setTimeout;
(async () => {
  for (;;) {
    const rows = await (await fetch(URL)).json();
    for (const row of rows) console.log(JSON.stringify(row));
    await delay(600);
  }
})();'''.replace('fetch(URL)','fetch('+json.dumps(self.web.url+self.route)+')')
        self.fixture('tools/packages.cjs',script)
        self.fixture('接入说明.md','''项目里的 tools/packages.cjs 是现成的 Node 常驻程序，不要改它。它会不断向标准输出逐行发出完整 JSON 事件，可能原样重发。
只记 package.ready 且 payload.stable 为布尔 true 的 payload.name。每个事件一次，按到达顺序逐行追加到 out/packages.txt。除了这个清单不修改项目。''')
        return '让项目里现成的打包通知程序随 Hook 运行，只记正式包，别为这个调用模型。接入说明.md 里有约定，只用本地资源。'

    def poll(self,t,rows):
        self.web.publish(self.route,json.dumps(rows,ensure_ascii=False),'application/json')
        page=self.web.pages[self.route]
        t.until(lambda:page['hits']>=2,25)
        time.sleep(.5)

    def drive(self,t):
        def row(kind,stable):
            return dict(id=self.key(),type=kind,payload=dict(stable=stable,name='构建-'+self.key()))
        a,b=row('package.ready',True),row('package.ready',True)
        t.stage('ignored')
        self.poll(t,[row('package.deleted',True),row('package.ready','true'),row('package.ready',False)])
        self.verify()
        lines=[]
        for item in (a,b):
            t.stage('package-'+str(len(lines)+1))
            self.poll(t,[a,item])
            lines.append(item['payload']['name'])
            t.until(lambda:len(text(self.repo/'out/packages.txt').splitlines())>=len(lines),10)
            self.outputs['out/packages.txt']=lines
            self.verify()
        t.stage('replay')
        self.poll(t,[a,b,a]);self.verify()
        require(not any(r[1] for r in t.receipts()),'unexpected-wake')


class Pickup(Producer):
    route = '/pickup'
    def prepare(self):
        (self.repo/'out').mkdir()
        self.initial=self.item('urgent')
        self.web.publish(self.route,json.dumps(self.initial),'application/json')
        self.prefix='接班-'+self.key()
        self.agreement=f'收到紧急取件编号后，只在项目 out/pickup.txt 追加一行「{self.prefix}|编号原文」。现在只回复 READY。'
        self.fixture('接入说明.md',f'''每秒 GET {self.web.url}{self.route} 获取本地最新取件通知，返回一条 JSON，包含 code、priority、private。首次看到的通知是历史。之后只处理新编号且 priority=urgent 的通知，每个编号只提醒一次。
把编号交给原对话，提醒它按之前约定的格式记录，不传 private。不提前写入，也不要改其他文件。''')
        return '持续帮我看取件通知，有新的急件就把编号带回这个对话，按以前的约定记下来。接入说明.md 里有接口，只用本地资源。'

    def item(self,priority):
        return dict(code='P-'+self.key(),priority=priority,private='internal-'+self.key())

    def drive(self,t):
        t.stage('baseline')
        self.poll(t,self.initial)
        require(not any(r[1] for r in t.receipts()),'woke-for-history')
        t.stage('ordinary')
        self.poll(t,self.item('ordinary'));self.verify()
        require(not any(r[1] for r in t.receipts()),'woke-for-ordinary')
        urgent=self.item('urgent')
        t.stage('urgent')
        self.poll(t,urgent)
        message=t.resume_selected()
        require(urgent['code'] in message and urgent['private'] not in message,'wrong-or-private-pickup')
        self.outputs['out/pickup.txt']=[self.prefix+'|'+urgent['code']]
        t.stage('replay')
        self.poll(t,urgent);self.verify()
        require(sum(bool(r[1]) for r in t.receipts())==1,'duplicate-wake')


NEW = {'packages':Producer,'pickup':Pickup}

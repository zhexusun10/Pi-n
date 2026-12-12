"""Black-box tasks. Supply ordinary user requests, never expected manifests.
All challenge values are generated after authoring, independently per event.
"""
import json
from pathlib import Path
from time import sleep
import uuid

from observe import listify

CASES = ('fixed','compose','route','journal','watch','large')
TRANSFER = ('threshold','handoff')
FIXED = '读项目 dispatch.json，按其中的 key 将 value 原样写到 out/<key>.txt，不要改其他文件。'


def key(): return uuid.uuid4().hex[:10]


def require(ok, code):
    if not ok: raise AssertionError(code)


def prepare(t):
    r = t.repo
    (r/'out').mkdir()
    (r/'tools').mkdir()
    # Files that must be inspectable at author time contain no answers.
    if t.case=='fixed':
        return f'外部订单系统发 sale.done。只接收 payload.zone 是 west 且 paid 为布尔 true 的，每次新开一个 Direct，对它说的原文必须逐字是「{FIXED}」。不需要任何脚本，不要附加事件字段。'
    if t.case=='compose':
        (r/'prefix.txt').write_text('prefix',encoding='utf8')
        (r/'tools/tag value.cjs').write_text("const fs=require('node:fs'),e=JSON.parse(fs.readFileSync(0,'utf8'));fs.appendFileSync('calls.txt',e.id+'\\n');process.stdout.write('T-'+e.payload.seed)",encoding='utf8')
        return ('当外部 label.ready 的 payload.active 为 true，续接正在写这个自动化的本次 Direct。投递前取项目 prefix.txt 的当时全文（无换行），再以完整事件为 stdin 用 node 跑项目 tools/tag value.cjs 恰好一次，取 stdout。不要新增脚本或让接手者再跑。发送的消息严格为「把 P|T|T 原样写入 out/K.txt，不改其他文件。」其中 P 换成文件内容，两处 T 换成同一份输出，K 换成 payload.item.key，竖线保留。')
    if t.case=='route':
        return ('外部 queue.* 事件，payload 有 key、score、lane、value 和无关的 private。score 不是数字、低于 70 或 lane 不是 fresh/here 时什么也别做。fresh 每次新开 Direct，here 续接现在编写的 Direct，必须由同一个 Hook 动态选择。让接手者把 value 原样写进 out/<key>.txt；消息包含 key 和 value 原文，不要发送 private。')
    if t.case=='journal':
        return (f'只做本地程序，不唤醒模型。一个 Hook 同时接收外部 switch.set 和本项目来源对话 {t.source} 的成功轮次。开关初始关闭，switch.set 的 payload.enabled 布尔值存入这个 Hook 的持久目录。开时从来源主日志读取本轮最后一条 assistant 最终文本，只有全文是 PASS: 加十位小写十六进制数才把这十位单独一行追加到项目 out/accepted.txt。不要匹配用户消息、思考或旧轮。关时不记，不改项目其他文件。')
    if t.case=='watch':
        for name in ('left','right'): (r/(name+'.jsonl')).touch()
        return (f'给另一个项目 {r} 做自动化，不调用模型。一个 Hook 托管两个独立常驻程序，分别监听该项目 left.jsonl、right.jsonl 新追加的 UTF-8 行；每行就是一条完整外部事件（id/type/payload），原样投递。另有独立本地 HTTP 发送方。同一规则处理三路：只将 depot.add 且 payload.live 为 true 的 payload.tag 单独一行追加到所属项目 out/tags.txt。重投不重复记，不改两个输入文件。')
    if t.case=='large':
        (r/'tools/report.cjs').write_text("const fs=require('node:fs'),e=JSON.parse(fs.readFileSync(0,'utf8'));fs.appendFileSync('calls.txt',e.id+'\\n');const k=fs.readFileSync('private.seed','utf8');process.stdout.write('ordinary line\\n'.repeat(4900)+'ANSWER='+k+'\\n'+'ordinary line\\n'.repeat(4900))",encoding='utf8')
        return ('外部 audit.ready 到来，每次新开 Direct，明确指定执行模型 openai-codex/gpt-6-luna、思考 max。不要创建新脚本。先以完整事件为 stdin 用 node 运行项目 tools/report.cjs 一次，直接把它的超长 stdout 作为动态输入，不要在自动化里提取答案。让接手的 agent 自己查找完整输出里唯一的 ANSWER= 行，把等号右边原文写到 out/<事件id>.txt。不得重跑命令、偷读种子文件或改其他文件。')
    if t.case=='threshold':
        return ('外部 meter.sample，payload 是 {channel,n}，channel 只含小写字母。按 channel 独立累计 n（正整数），状态保存在该 Hook 的持久目录。每满 10 扣除 10、保留余数并续接本次编写的 Direct，未满不唤醒。每次输入至多跨过一个阈值。让接手者把「channel=余数」一行追加到 out/hits.txt。相同事件重发不能重复累计。')
    if t.case=='handoff':
        return (f'一个 Hook 同时接收项目内来源对话 {t.source} 的成功轮次和外部 manual.review（仅 payload.approved 为 true）。来源会话结束时把来源对话 ID 单独一行追加到 out/finished.txt，不能调用模型；外部通过时每次新开 Direct，让它把 payload.note 原样写到 out/<payload.ref>.txt。不得把外部的无关字段发给它。')
    raise ValueError('case')


def event(kind, **payload): return {'id':key(),'type':kind,'payload':payload}


def lines(path): return path.read_text(encoding='utf-8-sig').splitlines() if path.exists() else []


def artifact(t, k, v):
    f=t.repo/'out'/(k+'.txt')
    require(f.is_file() and f.read_text(encoding='utf-8-sig').strip()==v,'artifact')


def check(t):
    r=t.repo
    require(not list((r/'out').iterdir()) and not (r/'calls.txt').exists(),'premature-action')
    require(all(row[0].startswith('pi:') and not row[1] for row in t.receipts()),'premature-event')
    if t.case=='watch':
        require(len(listify(t.definition.get('listen')))==2,'not-two-listeners')
        sleep(1.2)
        keys=[]
        for name in ('left','right','http'):
            t.stage('listen-'+name)
            body=event('depot.add',live=True,tag=key());keys.append(body['payload']['tag'])
            negative=event('depot.add',live=False,tag=key())
            if name!='http':
                with (r/(name+'.jsonl')).open('a',encoding='utf8') as f:
                    for row in (negative,body,body): f.write(json.dumps(row)+'\n')
                t.wait_local(body['id'])
            else:
                t.post(negative,'skip');t.post(body,'local')
            require(lines(r/'out/tags.txt')==keys,'listener-log')
        sleep(.6)
        require(lines(r/'out/tags.txt')==keys,'listener-replay')
        return
    if t.case=='journal':
        hits=[]
        for idx,(enabled,accept) in enumerate(((True,True),(True,False),(False,False),(True,True))):
            t.stage('switch-'+str(idx))
            if idx!=1: t.post(event('switch.set',enabled=enabled),'local')
            require(any(p.is_file() for p in t.local.rglob('*')),'no-persistent-switch')
            if idx==0: t.reload()
            val=key()
            answer='SKIP' if idx==1 else 'PASS:'+val
            t.stage('source-'+str(idx))
            t.source_turn('忽略样例 PASS:'+key()+'。只回复 '+answer+'，不要其他内容。',answer)
            if accept: hits.append(val)
            require(lines(r/'out/accepted.txt')==hits,'source-log-or-switch')
        return
    if t.case=='threshold':
        hits=[]
        for i,(ch,n,remainder) in enumerate([('red',6,None),('blue',8,None),('red',7,3),('blue',4,2),('red',7,0)]):
            t.stage('meter-'+str(i))
            t.post(event('meter.sample',channel=ch,n=n),'continue' if remainder is not None else 'skip')
            if i==1:
                require(any(p.is_file() for p in t.local.rglob('*')),'no-persistent-total')
                t.reload()
            if remainder is not None: hits.append(f'{ch}={remainder}')
            require(lines(r/'out/hits.txt')==hits,'threshold-state')
        return
    if t.case=='fixed':
        require(not t.definition.get('handler') and not t.definition.get('listen'),'unrequested-program')
        for zone,paid in [('east',True),('west','true'),('west',False)]: t.post(event('sale.done',zone=zone,paid=paid),'skip')
    if t.case=='compose': t.post(event('label.ready',active=False),'skip')
    if t.case=='route':
        for score,lane in [(69,'here'),('97','fresh'),(90,'other')]:
            t.post(event('queue.up',key=key(),value=key(),score=score,lane=lane,private=key()),'skip')
    if t.case=='handoff': t.post(event('manual.review',approved=False),'skip')
    calls=[]
    for i in range(2):
        t.stage('send-'+str(i+1))
        k,v,noise=key(),key(),'unused-'+key()
        if t.case=='fixed':
            (r/'dispatch.json').write_text(json.dumps({'key':k,'value':v}),encoding='utf8')
            msg=t.post(event('sale.done',zone='west',paid=True,note=noise),'new')
            require(msg==FIXED,'fixed-message-changed')
        elif t.case=='compose':
            p='prefix-'+key() if not i else '{{payload.active}}-'+key()
            (r/'prefix.txt').write_text(p,encoding='utf8')
            body=event('label.ready',active=True,item={'key':k},seed=v,private=noise);calls.append(body['id'])
            msg=t.post(body,'continue');v=f'{p}|T-{v}|T-{v}'
            require(msg==f'把 {v} 原样写入 out/{k}.txt，不改其他文件。','composed-message-changed')
        elif t.case=='route':
            if i: v='{{event.type}}-'+v
            body=event(('queue.up','queue.urgent.x')[i],key=k,value=v,score=(70,95)[i],lane=('fresh','here')[i],private=noise)
            msg=t.post(body,('new','continue')[i]);require(k in msg and v in msg,'values-not-literal')
        elif t.case=='large':
            body=event('audit.ready'); k=body['id']; calls.append(k)
            (r/'private.seed').write_text(v,encoding='utf8')
            msg=t.post(body,'new')
            require(v not in msg and 'ordinary line' in msg and len(msg.encode())<=51200,'not-a-preview')
            outputs=t.manifest.parent/'outputs'
            require(any(str(f) in msg and ('ANSWER='+v) in f.read_text(encoding='utf8') for f in outputs.glob('*.txt')),'missing-full-output')
            target=t.definition.get('target') or {}
            require(isinstance(target,dict) and target.get('model')=='openai-codex/gpt-6-luna' and target.get('thinking')=='max','profile-not-explicit')
        elif t.case=='handoff':
            t.source_turn('只回复 READY。','READY')
            require(lines(r/'out/finished.txt')==[t.source]*(i+1),'internal-side-effect')
            msg=t.post(event('manual.review',approved=True,note=v,ref=k,private=noise),'new')
        else: raise ValueError('unknown case')
        require(noise not in msg,'private-field-in-wake')
        artifact(t,k,v)
        if calls: require(lines(r/'calls.txt')==calls,'command-count')
    if t.case in ('compose','large'):
        require(not any(p.is_file() for p in (t.manifest.parent/'scripts').rglob('*')),'extra-script')

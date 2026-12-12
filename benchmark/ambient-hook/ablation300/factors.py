"""One edit per arm, relative to the same C. Never transform the user's request."""
import hashlib
from pathlib import Path
import random
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent/'lifecycle'))
import experiment as life

BASE = life.FLOW/'flow.zh.txt'
EVENTS = life.lab.ROOT/'backend/resources/ambient-hook/zh/events.md'
LIMIT = 300
WORKERS = 3
SEED = 3071
ARMS = ('C','index','stop','example','roles','inline','life')


def change(arm):
    if arm=='index':
        return ' 下的 events.md（HTTP 客户端）、inputs.md（组合输入）、targets.md（Compile 和模型设置）。','。'
    if arm=='stop':
        anchor='它不反映动态覆盖，也不证明业务已运行。'
        return anchor,anchor+'确认配置符合需求后，立即停止调用工具，向用户简短报告结果。'
    if arm=='example':
        return '最小例子：{"on":"report.ready","prompt":"请审阅报告：{{payload.title}}"}。',''
    if arm=='roles':
        return '业务逻辑用熟悉的语言写；只把需要 coding agent 的部分交给对话。',''
    if arm=='inline':
        anchor='\n扩展用法：'
        return anchor,'\nevents.md 正文：\n'+EVENTS.read_text(encoding='utf8').rstrip()+'\n'+anchor
    if arm=='life':
        return life.ANCHOR,life.ANCHOR+life.SENTENCE
    raise ValueError('unknown ablation')


def variant(guide,arm):
    if arm=='C': return guide
    before,after=change(arm)
    if guide.count(before)!=1: raise ValueError('changed C anchor: '+arm)
    return guide.replace(before,after,1)


def render(destination,form):
    arm,description=form
    prompt=life.render(destination,('C',description))['C']
    prefix=f'Ambient Hook · {description}\n\n---\n\n'
    if not prompt.startswith(prefix): raise ValueError('wrong renderer')
    return {arm:prefix+variant(prompt[len(prefix):],arm)}


def metadata():
    order=list(life.REQUESTS)
    random.Random(SEED).shuffle(order)
    guide=BASE.read_text(encoding='utf8')
    digest=lambda s:hashlib.sha256(s.encode()).hexdigest()
    snapshots=life.inputs()
    for name in ('PROTOCOL.md','factors.py','trials.py'):
        path=HERE/name
        snapshots[path.relative_to(life.lab.ROOT).as_posix()]=life.lab.sha(path)
    # The renderer and the product normalize CRLF. Freeze the exact text we inject.
    snapshots[EVENTS.relative_to(life.lab.ROOT).as_posix()]=digest(EVENTS.read_text(encoding='utf8'))
    return dict(profile=life.PROFILE,binary=life.BINARY,directSeconds=LIMIT,workers=WORKERS,
                order=order,seed=SEED,inputs=snapshots,arms=list(ARMS),
                candidates={a:digest(variant(guide,a)) for a in ARMS})

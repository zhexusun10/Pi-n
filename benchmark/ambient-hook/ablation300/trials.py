"""Registered, sequential one-factor runs. One process per arm. No changes to legacy trials."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path, PureWindowsPath
import re
import time

from factors import ARMS, HERE, LIMIT, WORKERS, life, metadata, render

PLAN=HERE/'luna.meta.json'


def timed_wait(wait):
    # Only the sidecar Backend.settled() default is used for Direct. Calls
    # with explicit limits, and aliases already imported by run, stay intact.
    def until(fn,seconds=LIMIT):
        return wait(fn,seconds)
    return until


def after_receipt(messages,manifest):
    """Count subsequent calls after an observed active read, not after a guessed delay."""
    reads={}; successful=0; missing=0; after=0; writing=False
    for msg in messages:
        role=msg.get('role')
        if role=='user':
            writing=manifest.parent.name in str(msg.get('content','')) and 'hook.json' in str(msg.get('content',''))
        if not writing: continue
        if role=='assistant':
            for call in msg.get('content',[]):
                if not isinstance(call,dict) or call.get('type')!='toolCall': continue
                if successful: after+=1
                args=call.get('arguments') or {}
                if call.get('name')!='read' or not isinstance(args,dict) or not call.get('id'): continue
                path=PureWindowsPath(str(args.get('path','')))
                if path.name.lower()=='hook-status.json':
                    reads[call['id']]=path==PureWindowsPath(manifest.with_name('hook-status.json'))
        if role=='toolResult' and msg.get('toolCallId') in reads:
            raw=' '.join(p.get('text','') for p in msg.get('content',[]) if isinstance(p,dict))
            if msg.get('isError'):
                missing+=int(bool(re.search('enoent|not found|no such file|cannot find',raw,re.I)))
            elif re.search(r'"status"\s*:\s*"active"',raw): successful+=1
    return dict(receiptReads=len(reads),literalReceiptReads=sum(reads.values()),receiptMissing=missing,
                activeReads=successful,toolsAfterActive=after if successful else None)


def install(run):
    import sidecar
    life.install(run)
    life.readme.render=render
    sidecar.until=timed_wait(sidecar.until)

    class Observed(run.Observed):
        def __init__(self,raw):
            super().__init__(raw)
            self.turns=[]
            self.first_receipt=None

        def settled(self,rid):
            start=time.monotonic(); outcome='error'
            try:
                result=super().settled(rid)
                outcome='completed'
                return result
            except TimeoutError:
                outcome='timeout'
                raise
            finally:
                self.turns.append([outcome,round(time.monotonic()-start,2)])

        def tick(self):
            super().tick()
            if self.started and self.first_receipt is None and self.manifest.with_name('hook-status.json').is_file():
                self.first_receipt=round(time.monotonic()-self.started,2)

        def audit(self):
            trace=super().audit()
            trace.update(directTurns=self.turns,firstReceiptSec=self.first_receipt)
            if self.started:
                def messages():
                    for f in (self.base/'data/sessions').glob('*/*.jsonl'):
                        if not any(s in f.name for s in self.sessions): continue
                        for line in f.read_text(encoding='utf8').splitlines():
                            try: yield json.loads(line).get('message',{})
                            except ValueError: continue
                trace.update(after_receipt(messages(),self.manifest))
            return trace

    run.Observed=Observed


def live(arm):
    plan=json.loads(PLAN.read_text(encoding='utf8'))
    binary=Path(os.environ['AMBIENT_BENCH_BINARY']).resolve(strict=True)
    def guard():
        if metadata()!=plan or life.lab.sha(binary)!=plan['binary']: raise ValueError('frozen inputs changed')
    guard()
    if life.profiles.PROFILES['luna']!=plan['profile']: raise ValueError('unexpected profile')
    run=life.profiles.configure('luna')
    install(run)
    if run.PROFILE!=plan['profile']: raise ValueError('wrong provider')
    with (HERE/(arm+'.jsonl')).open('x',encoding='utf8') as out, ThreadPoolExecutor(max_workers=WORKERS) as pool:
        for i in range(0,len(plan['order']),WORKERS):
            guard()
            group=[pool.submit(run.one,arm,case,1,{arm:arm}) for case in plan['order'][i:i+WORKERS]]
            stop=False
            for future in as_completed(group):
                row=future.result()
                out.write(json.dumps(row,ensure_ascii=False)+'\n');out.flush()
                print(arm,row['case'],row['stage'],row.get('error',''),row.get('authorSec'),row['seconds'],flush=True)
                stop |= life.measure.invalid(row)
            guard()
            if stop: raise RuntimeError('infrastructure or profile failure; no score for this arm')


if __name__=='__main__':
    parser=argparse.ArgumentParser()
    mode=parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--register',action='store_true',help='freeze inputs, no provider calls')
    mode.add_argument('--live',choices=ARMS,help='Use real OpenAI Luna Max for the entire named arm')
    args=parser.parse_args()
    if args.register:
        with PLAN.open('x',encoding='utf8') as out: json.dump(metadata(),out,indent=2)
    else: live(args.live)

"""Verify OpenAI Responses request and response effort for every session message."""
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import tempfile
import threading
from types import SimpleNamespace

import lab

FILES = [lab.HERE/'api_profile.py',lab.HERE/'effort.js']


def evidence(base):
    path = base/'effort.jsonl'
    if not path.exists(): return {}
    rows = [json.loads(line) for line in path.read_text(encoding='utf8').splitlines()]
    return {r['key']:r for r in rows}


def matches(message, records):
    rid = message.get('responseId')
    if not rid: return False
    proof = records.get(hashlib.sha256(rid.encode()).hexdigest())
    return bool(proof and proof['correct'] and proof['echoed'] is True
                and message.get('provider')=='openai' and message.get('model')=='gpt-6.2-sol'
                and message.get('thinkingLevel')=='high' and message.get('providerThinkingLevel') in (None,'high'))


def configure():
    run = lab.configure()
    import sidecar
    import readme
    local = threading.local()

    # Use the original sidecar's isolated provider credentials and cleanup as-is.
    # Only its module-local temp factory is wrapped; never modify global tempfile.
    @contextmanager
    def directory(**kwargs):
        with tempfile.TemporaryDirectory(**kwargs) as name:
            if kwargs.get('prefix')=='pin-hook-bench-': local.base=Path(name)
            if kwargs.get('prefix')=='pin-provider-':
                ext=Path(name)/'extensions'/'verify-effort.ts'
                ext.parent.mkdir()
                body=(lab.HERE/'effort.js').read_text(encoding='utf8')
                ext.write_text(body.replace('__RESULT_FILE__',json.dumps(str(local.base/'effort.jsonl'))),encoding='utf8')
            yield name
    sidecar.tempfile = SimpleNamespace(TemporaryDirectory=directory)

    class Observed(run.Observed):
        def messages(self,state):
            ids={e['sessionId'] for e in state['executions']}
            records=evidence(self.base)
            usage={}
            for file in (self.base/'data/sessions').glob('*/*.jsonl'):
                if not any(s in file.name for s in ids): continue
                for line in file.read_text(encoding='utf8').splitlines():
                    msg=json.loads(line).get('message',{})
                    if msg.get('role')!='assistant': continue
                    if msg.get('stopReason') in ('error','aborted'):
                        raise RuntimeError('no provider response: '+run.classify_error(msg.get('errorMessage')))
                    if not matches(msg,records): raise RuntimeError('OpenAI effort or model differs from required profile')
                    usage[msg['responseId']]={k:msg['usage'][k] for k in ('input','output','cacheRead','cacheWrite','totalTokens')}
            if not usage: raise RuntimeError('missing provider usage')
            return usage

        def audit(self):
            result=super().audit()
            messages=list(readme.assistants(self.base))
            records=evidence(self.base)
            # Codex requires providerThinkingLevel. OpenAI Responses may omit
            # it, so instead require request-level evidence for EVERY response.
            result['verifiedRequests']=sum(matches(m,records) for m in messages)
            result['echoedHigh']=sum(r['echoed'] is True for r in records.values())
            result['profileOK']=bool(messages and result['assistantRows']==len(messages)==result['verifiedRequests']
                                     and all(r['correct'] and r['echoed'] is True for r in records.values()))
            return result
    run.Observed=Observed
    return run

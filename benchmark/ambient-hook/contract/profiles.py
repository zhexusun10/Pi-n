"""One isolated Python process per profile. Use the previous sidecar unchanged."""
from collections import Counter
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import threading
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent/'sol'))
import lab
import api_profile
import readme

PROFILES = {
    'luna': {'model':'openai/gpt-6-luna','thinkingLevel':'max'},
    'astra': {'model':'openai/gpt-6.3-astra','thinkingLevel':'medium'},
}


def matches(m, evidence, profile):
    provider, model = profile['model'].split('/')
    level = profile['thinkingLevel']
    rid = m.get('responseId')
    if not rid: return False
    proof = evidence.get(hashlib.sha256(rid.encode()).hexdigest())
    return bool(proof and proof['correct'] and proof['echoed'] and m.get('provider') == provider
                and m.get('model') == model and m.get('thinkingLevel') == level
                and m.get('providerThinkingLevel') in (None,level))


def configure(name):
    profile = PROFILES[name]
    lab.PROFILE = profile.copy()
    run = lab.configure()
    import sidecar
    local = threading.local()

    # Only the frozen sidecar module sees this temporary-directory factory.
    @contextmanager
    def directory(**kwargs):
        with tempfile.TemporaryDirectory(**kwargs) as name:
            if kwargs.get('prefix') == 'pin-hook-bench-': local.base = Path(name)
            if kwargs.get('prefix') == 'pin-provider-':
                path = Path(name)/'extensions'/'measure.ts'
                path.parent.mkdir()
                settings = dict(model=run.MODEL,level=run.LEVEL,path=str(local.base/'effort.jsonl'))
                script = (HERE/'effort.js').read_text(encoding='utf8')
                path.write_text(script.replace('__SETTINGS__',json.dumps(settings)),encoding='utf8')
            yield name
    sidecar.tempfile = SimpleNamespace(TemporaryDirectory=directory)
    readme.install(run)

    class Verified(run.Observed):
        def messages(self,state):
            evidence = api_profile.evidence(self.base)
            sessions = {e['sessionId'] for e in state['executions']}
            usage = {}
            for msg in readme.assistants(self.base,sessions):
                if not matches(msg,evidence,profile):
                    raise RuntimeError('OpenAI profile differs from required profile')
                if msg.get('stopReason') in ('error','aborted'):
                    raise RuntimeError('invalid response: '+run.classify_error(msg.get('errorMessage')))
                usage[msg['responseId']] = {k:msg['usage'][k] for k in ('input','output','cacheRead','cacheWrite','totalTokens')}
            if not usage: raise RuntimeError('no verified provider usage')
            return usage

        def audit(self):
            result = super().audit()
            evidence = api_profile.evidence(self.base)
            messages = list(readme.assistants(self.base))
            verified = sum(matches(m,evidence,profile) for m in messages)
            # A timed-out author may have no reply. Keep that observation, never
            # treat a missing reply as a measured success or a profile mismatch.
            request_log = self.base/'effort.jsonl.requests'
            requests = request_log.read_bytes() if request_log.exists() else b''
            requests_ok = bool(requests and set(requests)=={ord('1')})
            result.update(requests=len(requests), requestsOK=requests_ok,
                verified=verified,echoes=sum(r['echoed'] for r in evidence.values()),
                profileOK=bool(requests_ok and messages and verified==len(messages)==len(evidence)==result['assistantRows']),
                visibleTokens=sum({m['responseId']:m['usage']['totalTokens'] for m in messages
                                   if m.get('responseId') and m.get('usage')}.values()))
            recovery = Counter()
            for path in (self.base/'data/sessions').glob('*/*.jsonl'):
                for line in path.read_text(encoding='utf8').splitlines():
                    try: row = json.loads(line)
                    except ValueError: continue
                    if row.get('customType') == 'pi-continuity':
                        reason = row.get('data',{}).get('reason')
                        recovery[reason if reason in ('empty-response','tool-tail','usage-limit','stream-error') else 'other'] += 1
            result['recoveries'] = dict(recovery)
            return result
    run.Observed = Verified
    return run


def preflight(run):
    with run.sidecar() as raw:
        b = run.Observed(raw)
        models = b.api('provider_auth',version=1,operation='catalog')['models']
        if not any(m['provider']==run.PROVIDER and m['id']==run.MODEL and m['available']
                   and run.LEVEL in m['thinkingLevels'] for m in models):
            raise RuntimeError('required profile unavailable')
        repo = b.base/'probe'; repo.mkdir()
        try:
            usage = b.charge(b.settled(b.start(repo,'只回复 OK。')))
            trace = b.audit()
            if not trace['profileOK']: raise RuntimeError('unverified preflight')
            print(json.dumps(dict(profile=run.PROFILE,verified=trace['verified'],echoes=trace['echoes'],usage=usage)))
        except Exception as err:
            print('preflight failed', type(err).__name__, run.classify_error(err))
            print('session matches:',[(m.get('provider')==run.PROVIDER,m.get('model')==run.MODEL,
                m.get('thinkingLevel')==run.LEVEL,m.get('stopReason')) for m in readme.assistants(b.base)])
            print('request/response checks:',[(r['correct'],r['echoed']) for r in api_profile.evidence(b.base).values()])
            raise SystemExit(1)


if __name__ == '__main__':
    preflight(configure(sys.argv[1]))

"""Model-free checks of current rendering, profile proof and novel challenge."""
import hashlib
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest

import profiles
import workflows
from profiles import lab
from readme_cases import Scenario, feed, write


class Contract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.run_module = profiles.configure('astra')

    def test_evidence_cannot_cross_profiles(self):
        proof = {hashlib.sha256(b'id').hexdigest():dict(correct=True,echoed=True)}
        for name,profile in profiles.PROFILES.items():
            p,m = profile['model'].split('/')
            msg = dict(provider=p,model=m,thinkingLevel=profile['thinkingLevel'],responseId='id')
            self.assertTrue(profiles.matches(msg,proof,profile))
            for other in profiles.PROFILES.values():
                if other!=profile: self.assertFalse(profiles.matches(msg,proof,other))
            self.assertFalse(profiles.matches(msg,{},profile))
            self.assertFalse(profiles.matches(msg|dict(provider='openai-codex'),proof,profile))

    def test_guide_only_substitution(self):
        with self.run_module.sidecar(credentials=False) as b:
            repo = b.base/'项目 Alpha';repo.mkdir()
            d = b.api('ambient_hook_draft',repository=str(repo),language='zh-CN')
            # S2 was the baseline at sampling time, not the current product.
            meta=json.loads((profiles.HERE/'luna.meta.json').read_text(encoding='utf8'))
            self.assertEqual(lab.sha(profiles.HERE/'s2.zh.txt'),meta['candidates']['A'])
            for current in [None,'writer']:
                context = dict(d,currentRunId=current,currentMode='direct' if current else None)
                ask = '按约定处理。\n保留 $1 和 @@CURRENT@@。'
                a,b = [workflows.render(context,(arm,ask))[arm] for arm in workflows.ARMS]
                self.assertEqual(a.split('---')[0],b.split('---')[0]);self.assertNotEqual(a,b)
                for body in (a,b):
                    self.assertIn(ask,body);self.assertNotIn('目标对话：',body)
                    self.assertIn(context['statusPath'],body)
                    self.assertEqual('"target":"current"' in body,bool(current))

    def test_local_contracts(self):
        with feed() as server:
            for name in workflows.CASES:
                with tempfile.TemporaryDirectory() as root:
                    s=Scenario(name,Path(root),server)
                    if name in ('streak','journal'): (s.repo/'out').mkdir()
                    else: s.prepare()
                    ask=workflows.prepare(s,'real-source-id')
                    doc=(s.repo/'接入说明.md').read_text(encoding='utf8')
                    self.assertIn('接入说明.md',ask)
                    self.assertNotIn('hook.json',ask+doc)
                    if name=='journal': self.assertIn('real-source-id',doc)
                    if name=='deprecated': self.assertIn(server.url,doc)

    def test_journal_oracle_rejects_a_valid_off_marker_representation(self):
        # Sensitivity check, not a live arm or a change to the frozen scorer.
        # A persistent marker can represent false by absence. Exercise both
        # representations against the same callbacks and hidden source turns.
        for marker in [False,True]:
            with tempfile.TemporaryDirectory() as root:
                repo=Path(root); (repo/'out').mkdir()
                flag=repo/'localData'/'enabled'
                def post(event,_expect):
                    if marker and not event['payload']['enabled']: flag.unlink()
                    else: write(flag,json.dumps(event['payload']['enabled']))
                def source_turn(_prompt,answer):
                    if flag.exists() and json.loads(flag.read_text()) and answer.startswith('PASS:'):
                        with (repo/'out/accepted.txt').open('a') as f: f.write(answer[5:]+'\n')
                t=SimpleNamespace(case='journal',repo=repo,local=flag.parent,post=post,source_turn=source_turn,
                                  receipts=lambda:[],reload=lambda:None,stage=lambda _:None)
                if marker:
                    with self.assertRaisesRegex(AssertionError,'no-persistent-switch'):
                        self.run_module.cases.check(t)
                    self.assertFalse(flag.exists())
                    source_turn('', 'PASS:0123456789')
                    self.assertEqual(len((repo/'out/accepted.txt').read_text().splitlines()),1)
                else: self.run_module.cases.check(t)

    def test_streak_oracle_and_wrong_counter(self):
        for dedup in [True,False]:
            with tempfile.TemporaryDirectory() as root:
                state = Path(root)/'counters'
                def post(event,expected):
                    payload=event['payload']; job=payload['job']; build=payload['build']
                    data=json.loads(state.read_text()) if state.exists() else {'seen':[]}
                    if payload['status']=='queued' or (dedup and build in data['seen']):return
                    data['seen'].append(build)
                    data[job]=data.get(job,0)+1 if payload['status']=='failed' else 0
                    write(state,json.dumps(data))
                    if data[job]==3:
                        with (Path(root)/'out/alerts.txt').open('a') as f:f.write(job+'|'+build+'\n')
                        return job+' '+build
                (Path(root)/'out').mkdir()
                t=SimpleNamespace(repo=Path(root),local=Path(root),stage=lambda _:None,reload=lambda:None,post=post)
                if dedup: workflows.streak(t)
                else:
                    with self.assertRaisesRegex(AssertionError,'wrong-alerts'): workflows.streak(t)


if __name__=='__main__': unittest.main()

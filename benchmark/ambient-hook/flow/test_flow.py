"""No provider calls: check the candidate, the journal oracle and the archive."""
from copy import deepcopy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import experiment
import results_flow as results
from experiment import HERE, workflows


class Flow(unittest.TestCase):
    def test_only_the_guide_changes(self):
        folder='C:/项目 甲/$1/ambient-hooks/project/one'
        dest=dict(definitionPath=folder+'/hook.json',statusPath=folder+'/hook-status.json',
                  scriptsDirectory=folder+'/scripts',localData=folder+'/localData',
                  referenceDirectory=folder+'/reference',currentRunId='writer',currentMode='direct')
        request='在当前对话继续。\n保留 $1 和 @@CURRENT@@。'
        previous=workflows.render(dest,('A',request))['A']
        with patch.object(workflows,'HERE',HERE):
            a,c=[workflows.render(dest,(arm,request))[arm] for arm in experiment.GUIDES]
        self.assertEqual(a,previous)
        self.assertNotEqual(a,c)
        self.assertTrue(c.startswith(f'Ambient Hook · {request}\n\n---\n\n'))
        self.assertIn('hook.json：'+dest['definitionPath'],c)
        self.assertIn('"target":"current"',c)
        self.assertIn(dest['statusPath'],c)
        self.assertIn('PI_N_LOCAL_DATA',c)
        self.assertNotIn('目标对话：',c)

    def exercise_journal(self, mode):
        # No in-memory counter survives reactivation. A correct implementation
        # can persist either JSON true/false or just the presence of a marker.
        with TemporaryDirectory() as tmp:
            repo=Path(tmp);(repo/'out').mkdir()
            flag=repo/'flag';states=[]
            def post(event,expect):
                self.assertEqual(expect,'local')
                enabled=event['payload']['enabled']
                if enabled or mode=='boolean': flag.write_text(json.dumps(enabled))
                elif mode!='stuck-on': flag.unlink(missing_ok=True)
            def active(): return flag.exists() and json.loads(flag.read_text())
            def reload():
                if mode=='lost': flag.unlink(missing_ok=True)
                states.append(active())
            def emit(_,answer):
                if active() and answer.startswith('PASS:'):
                    with (repo/'out/accepted.txt').open('a') as out: out.write(answer[5:]+'\n')
            trial=SimpleNamespace(cases=results.run.cases,repo=repo,stage=lambda _:None,
                                  post=post,reload=reload,source_turn=emit)
            experiment.journal(trial)
            self.assertEqual(states,[True,False])

    def test_journal_accepts_both_representations(self):
        for mode in ('marker','boolean'):
            with self.subTest(mode=mode): self.exercise_journal(mode)

    def test_journal_rejects_lost_or_stuck_state(self):
        for mode in ('lost','stuck-on'):
            with self.subTest(mode=mode),self.assertRaisesRegex(AssertionError,'source-log-or-switch'):
                self.exercise_journal(mode)


class Archive(unittest.TestCase):
    def test_unverified_batches_never_count_as_replacement_pairs(self):
        rows,meta=results.load('astra')
        for directory in (HERE/'interrupted').iterdir():
            with self.subTest(directory=directory.name):
                old=[json.loads(line) for line in (directory/'astra.jsonl').read_text(encoding='utf8').splitlines()]
                self.assertEqual(meta,json.loads((directory/'astra.meta.json').read_text(encoding='utf8')))
                self.assertTrue(any(experiment.measure.invalid(r) for r in old))
                with self.assertRaises(ValueError): results.check('astra',old,meta)
                with self.assertRaises(ValueError): results.check('astra',rows+old,meta)

    def test_pairs_and_accounting(self):
        report=results.report()
        for name,score in report.items():
            rows,meta=results.load(name)
            good={a:{r['case'] for r in rows if r['arm']==a and r['pass']} for a in experiment.GUIDES}
            common=good['A']&good['C']
            self.assertEqual(set(score['common']),common)
            for a in good:
                total=sum(r['trace']['visibleTokens']-sum(m['totalTokens'] for m in r['sources']+r['setup'])
                          for r in rows if r['arm']==a and r['case'] in common)
                self.assertEqual(total,score['arms'][a]['pairedTotal'])
            with self.assertRaisesRegex(ValueError,'schedule'):
                results.check(name,rows[:-1]+rows[:1],meta)
            with self.assertRaisesRegex(ValueError,'profile'):
                results.check('luna' if name=='astra' else 'astra',rows,meta)
            missing=deepcopy(rows);missing[0]['trace']['echoes']-=1
            with self.assertRaisesRegex(ValueError,'unverified'): results.check(name,missing,meta)
            old=json.loads((experiment.CONTRACT/(name+'.meta.json')).read_text(encoding='utf8'))
            with self.assertRaisesRegex(ValueError,'guide'): results.check(name,rows,old)


if __name__=='__main__': unittest.main()

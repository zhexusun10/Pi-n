"""Offline checks on the completed pairs. Never launch Pi or use provider auth."""
from copy import deepcopy
import json
import unittest

import results
from results import HERE, profiles


class Results(unittest.TestCase):
    def test_frozen_pairs_are_complete_and_separate(self):
        snapshots=[]
        for name in profiles.PROFILES:
            rows,meta=results.load(name)
            results.verify(name,rows,meta)
            snapshots.append({k:v for k,v in meta.items() if k!='profile'})
            for other in profiles.PROFILES:
                if name!=other:
                    with self.assertRaisesRegex(ValueError,'profile'): results.verify(other,rows,meta)
            with self.assertRaisesRegex(ValueError,'schedule'):
                results.verify(name,rows[:-1]+rows[:1],meta)
            bad=deepcopy(rows)
            next(r for r in bad if r['pass'])['trace']['echoes']-=1
            with self.assertRaisesRegex(ValueError,'unverified'): results.verify(name,bad,meta)
        self.assertEqual(snapshots[0],snapshots[1])

    def test_interrupted_batch_cannot_enter_the_comparison(self):
        for name in profiles.PROFILES:
            path=HERE/'interrupted'/(name+'.jsonl')
            old=[json.loads(line) for line in path.read_text(encoding='utf8').splitlines()]
            meta=json.loads(path.with_suffix('.meta.json').read_text(encoding='utf8'))
            self.assertTrue(any(results.measure.invalid(r) for r in old))
            rows,live=results.load(name)
            self.assertEqual(meta['candidates'],live['candidates'])
            self.assertEqual(meta['binary'],live['binary'])
            self.assertEqual(meta['jobs'],live['jobs'])
            self.assertTrue(all(v==live['inputs'][k] for k,v in meta['inputs'].items()
                                if not k.endswith(('/PROTOCOL.md','/measure.py'))))
            with self.assertRaises(ValueError): results.verify(name,old,meta)
            with self.assertRaises(ValueError): results.verify(name,rows+old,live)

    def test_only_matched_successes_contribute_to_tiebreaker(self):
        for name in profiles.PROFILES:
            rows,_=results.load(name)
            report=results.summarize(rows)
            passed={arm:{r['case'] for r in rows if r['pass'] and r['arm']==arm} for arm in ['A','B']}
            shared=passed['A']&passed['B']
            self.assertEqual(set(report['common']),shared)
            for arm in ['A','B']:
                subset=[r for r in rows if r['arm']==arm and r['case'] in shared]
                total=sum(r['trace']['visibleTokens']-sum(v['totalTokens'] for v in r['setup']+r['sources']) for r in subset)
                self.assertEqual(report['arms'][arm]['pairedTotal'],total)
            if len(passed['A'])!=len(passed['B']):
                self.assertEqual(report['winner'],max(passed,key=lambda a:len(passed[a])))
            elif len(shared)<3: self.assertEqual(report['winner'],'A')
            else: self.assertEqual(report['winner'],min(('A','B'),key=lambda a:report['arms'][a]['pairedTotal']))


if __name__=='__main__': unittest.main()
